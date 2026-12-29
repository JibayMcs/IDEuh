//! Mises de côté (`git stash`) : créer, appliquer, réappliquer en retirant, supprimer.

use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::git::{StashInfo, git_stash_list};
use ideuh_core::git_cli::{git_stash_action, git_stash_push};
use ideuh_core::git_model::messages::GitOp;
use ideuh_core::git_model::stash::is_in_place;

use crate::ui::git::{GitProject, Question};
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t};
use crate::ui::icons::IconName;

pub struct StashView {
    git: Entity<GitProject>,
    pub(super) list: Vec<StashInfo>,
    error: Option<SharedString>,
    /// Dépôt et lecture de l'état auxquels correspond `list`.
    read: Option<(Option<String>, u64)>,
    pub(super) message: Entity<InputState>,
    untracked: bool,
    _subscriptions: [Subscription; 2],
}

/// Agit sur une mise de côté, si elle est toujours celle affichée.
async fn act(core: Core, dir: String, seen: StashInfo, action: &str) -> Result<String> {
    let list = git_stash_list(&core, &dir).await?;
    if !is_in_place(&list, &seen) {
        return Err(Error::msg(t("native.git.stashMoved").to_string()));
    }
    git_stash_action(&core, &dir, seen.index, action.to_string()).await?;
    Ok(String::new())
}

/// Description d'une mise de côté, sans le « On branche: » que Git met devant.
fn description(message: &str) -> &str {
    match message.strip_prefix("On ").and_then(|m| m.split_once(": ")) {
        Some((_, text)) => text,
        None => message,
    }
}

fn date(time: i64) -> String {
    let format = match lang() {
        ideuh_core::i18n::Lang::Fr => "%d/%m/%Y %H:%M",
        ideuh_core::i18n::Lang::En => "%Y-%m-%d %H:%M",
    };
    chrono::DateTime::from_timestamp(time, 0)
        .map(|at| at.with_timezone(&chrono::Local).format(format).to_string())
        .unwrap_or_default()
}

impl StashView {
    pub fn new(git: Entity<GitProject>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("git.stash.descriptionPlaceholder"))
        });
        let subscriptions = [
            cx.observe(&git, |this, _, cx| {
                this.reload(cx);
                cx.notify();
            }),
            cx.subscribe_in(&message, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.push(window, cx);
                }
            }),
        ];
        let mut this = Self {
            git,
            list: Vec::new(),
            error: None,
            read: None,
            message,
            untracked: true,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let wanted = (git.dir().map(String::from), git.revision());
        if self.read.as_ref() == Some(&wanted) {
            return;
        }
        if self.read.as_ref().is_some_and(|(dir, _)| *dir != wanted.0) {
            self.list.clear();
        }
        self.read = Some(wanted.clone());
        let Some(dir) = wanted.0.clone().filter(|_| git.status().is_repo) else {
            self.list.clear();
            return;
        };
        let core = git.core(cx);
        let reading = executor::spawn(async move { git_stash_list(&core, &dir).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie.
                if this.read.as_ref() != Some(&wanted) {
                    return;
                }
                match result {
                    Ok(list) => {
                        this.list = list;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn can_push(&self, cx: &Context<Self>) -> bool {
        let git = self.git.read(cx);
        !git.changes().is_empty() && git.busy().is_none()
    }

    pub fn push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_push(cx) {
            return;
        }
        let message = self.message.read(cx).value().to_string();
        let untracked = self.untracked;
        let field = self.message.downgrade();
        self.git.update(cx, |git, cx| {
            git.warned(window, cx, move |git, window, cx| {
                let message = message.clone();
                let work = move |core, dir: String| async move {
                    git_stash_push(&core, &dir, message, untracked).await?;
                    Ok(String::new())
                };
                git.perform(GitOp::StashPush, work, window, cx);
                let _ = field.update(cx, |field, cx| field.set_value("", window, cx));
            });
        });
    }

    /// Applique (`StashApply`), réapplique en retirant (`StashPop`) ou supprime (`StashDrop`, après
    /// confirmation) la mise de côté d'indice `index`.
    pub fn act(&mut self, index: usize, op: GitOp, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stash) = self.list.iter().find(|s| s.index == index) else {
            return;
        };
        let seen = stash.clone();
        let action = match op {
            GitOp::StashPop => "pop",
            GitOp::StashDrop => "drop",
            _ => "apply",
        };
        let (git, dropping) = (self.git.clone(), op == GitOp::StashDrop);
        let run = move |git: &mut GitProject, window: &mut Window, cx: &mut Context<GitProject>| {
            let seen = seen.clone();
            let work = move |core, dir| act(core, dir, seen, action);
            git.perform(op.clone(), work, window, cx);
        };
        if dropping {
            Question::new(
                t("git.stash.dropTitle"),
                t("git.stash.dropMessage"),
                t("common.actions.delete"),
            )
            .ask(window, cx, move |window, cx| {
                git.update(cx, |git, cx| run(git, window, cx));
            });
        } else {
            git.update(cx, |git, cx| git.warned(window, cx, run));
        }
    }

    fn row(
        &self,
        stash: &StashInfo,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let index = stash.index;
        let button = |id: &'static str, op: GitOp| {
            Button::new((id, index))
                .ghost()
                .xsmall()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.act(index, op.clone(), window, cx);
                }))
        };
        let pop = button("reappliquer", GitOp::StashPop)
            .label(t("git.stash.pop"))
            .tooltip(t("git.stash.popTitle"));
        let apply = button("appliquer", GitOp::StashApply)
            .label(t("git.stash.apply"))
            .tooltip(t("git.stash.applyTitle"));
        let drop = button("supprimer", GitOp::StashDrop)
            .icon(IconName::Trash)
            .tooltip(t("common.actions.delete"));
        let hint = SharedString::from(stash.message.clone());
        v_flex()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id(("mise-de-cote", index))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                            .child(description(&stash.message).to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(date(stash.time)),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_1()
                    .child(pop)
                    .child(apply)
                    .child(drop),
            )
    }
}

impl Render for StashView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.git.read(cx).busy().is_some();
        let rows: Vec<_> = self.list.iter().map(|s| self.row(s, busy, cx)).collect();
        let can_push = self.can_push(cx);
        let theme = cx.theme();
        let empty = (rows.is_empty() && self.error.is_none()).then(|| {
            div()
                .text_color(theme.muted_foreground)
                .child(t("git.stash.empty"))
        });
        v_flex()
            .gap_2()
            .p_2()
            .text_sm()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("git.stash.menuTitle")),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.message).small()),
                    )
                    .child(
                        Button::new("mettre-de-cote")
                            .small()
                            .primary()
                            .label(t("git.stash.stash"))
                            .disabled(!can_push)
                            .on_click(cx.listener(|this, _, window, cx| this.push(window, cx))),
                    ),
            )
            .child(
                Checkbox::new("nouveaux-fichiers")
                    .small()
                    .label(t("git.stash.includeUntracked"))
                    .checked(self.untracked)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.untracked = *on;
                        cx.notify();
                    })),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
            .children(empty)
            .child(
                v_flex()
                    .id("mises-de-cote")
                    .gap_1()
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::description;

    #[test]
    fn the_branch_is_not_part_of_the_description() {
        assert_eq!(description("On main: essai: suite"), "essai: suite");
        assert_eq!(
            description("WIP on main: abc123 titre"),
            "WIP on main: abc123 titre"
        );
    }
}

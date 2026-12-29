//! Rebase interactif, dans une boîte : les derniers commits de la branche, du plus ancien au plus
//! récent, à garder, reformuler, fusionner, supprimer ou déplacer. Git est mené par le cœur
//! (`git_rebase`) ; un conflit se résout ensuite depuis le bandeau de l'opération.

mod plan;
#[cfg(all(test, unix))]
mod tests;

use std::path::Path;

use chrono::DateTime;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::git::{CommitInfo, current_branch, git_log};
use ideuh_core::git_model::messages::GitOp;
use ideuh_core::git_rebase::{Action, Step, git_rebase_interactive};
use ideuh_core::i18n::dates::relative_time;

use self::plan::{ACTIONS, action_key, at_risk, chain, depth, is_valid};
use super::conflicts::announce;
use super::{GitProject, Question};
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;

/// Commits lus au plus : au-delà, un rebase interactif n'est plus lisible.
const LIMIT: usize = 100;

struct Row {
    commit: CommitInfo,
    action: Action,
    /// Nouveau message, une fois « Reformuler » choisi.
    message: Option<(Entity<TextareaState>, Subscription)>,
}

impl Row {
    fn new(commit: CommitInfo) -> Self {
        Self {
            commit,
            action: Action::Pick,
            message: None,
        }
    }

    fn text(&self, cx: &App) -> Option<SharedString> {
        let (state, _) = self.message.as_ref()?;
        (self.action == Action::Reword).then(|| state.read(cx).value())
    }
}

pub struct RebaseView {
    git: Entity<GitProject>,
    /// Dossier du dépôt dont viennent les commits.
    dir: String,
    /// Commits plus anciens que ceux de la liste, le plus récent d'abord.
    older: Vec<CommitInfo>,
    /// Du plus ancien au plus récent.
    rows: Vec<Row>,
    /// Parent du plus ancien commit de la liste ; `None` : c'est le premier du dépôt.
    base: Option<String>,
    /// Pourquoi il n'y a rien à réécrire.
    note: Option<SharedString>,
    loaded: bool,
    _subscription: Subscription,
}

/// Ouvre le rebase interactif du dépôt affiché : jusqu'au commit `upto` compris, ou les commits pas
/// encore poussés.
pub fn open(git: &Entity<GitProject>, upto: Option<String>, window: &mut Window, cx: &mut App) {
    let Some(dir) = git.read(cx).dir().map(String::from) else {
        return;
    };
    let view = cx.new(|cx| RebaseView::new(git.clone(), dir, upto, cx));
    let width = (window.viewport_size().width * 0.8).min(px(820.));
    window.open_dialog(cx, move |dialog, _, cx| {
        let count = view.read(cx).rows.len().to_string();
        let title = t_with("git.rebase.title", &[("count", &count)]);
        dialog.title(title).w(width).child(view.clone())
    });
}

/// Lance le rebase de la liste sur le dépôt, et annonce son résultat.
fn run(
    git: &Entity<GitProject>,
    base: Option<String>,
    steps: Vec<Step>,
    window: &mut Window,
    cx: &mut App,
) {
    let running = git.update(cx, |git, cx| {
        let work = |core, dir: String| async move {
            git_rebase_interactive(&core, &dir, base, steps).await
        };
        git.run(GitOp::Rebase, work, window, cx)
    });
    window
        .spawn(cx, async move |cx| {
            if let Some(outcome) = running.await {
                let _ = cx.update(|window, cx| announce(&GitOp::Rebase, &outcome, window, cx));
            }
        })
        .detach();
}

/// Texte de la confirmation : les commits supprimés ou fondus, ceux déjà poussés, puis les fichiers
/// non enregistrés.
fn confirmation(removed: &[String], pushed: &[String], unsaved: Option<String>) -> String {
    let section = |heading: &str, commits: &[String]| {
        let list: Vec<String> = commits.iter().map(|commit| format!("- {commit}")).collect();
        format!("{heading}\n{}", list.join("\n"))
    };
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(section(&t("native.git.rebase.confirm.removed"), removed));
    }
    if !pushed.is_empty() {
        parts.push(section(&t("native.git.rebase.confirm.pushed"), pushed));
    }
    parts.extend(unsaved);
    parts.join("\n\n")
}

impl RebaseView {
    pub fn new(
        git: Entity<GitProject>,
        dir: String,
        upto: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&git, |_, _, cx| cx.notify());
        let core = git.read(cx).core(cx);
        let tracked = git.read(cx).status().upstream.is_some();
        let root = dir.clone();
        let reading = executor::spawn(async move {
            let log = git_log(&core, &root, 0, LIMIT, None, None).await?;
            Ok(chain(log))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.loaded = true;
                match result {
                    Ok(commits) => match depth(&commits, upto.as_deref(), tracked) {
                        Some(count) => {
                            this.older = commits;
                            this.include(count);
                        }
                        None => this.note = Some(t("history.rebaseMerges")),
                    },
                    Err(error) => this.note = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            git,
            dir,
            older: Vec::new(),
            rows: Vec::new(),
            base: None,
            note: None,
            loaded: false,
            _subscription: subscription,
        }
    }

    /// Ajoute à la liste les `count` commits qui précèdent.
    fn include(&mut self, count: usize) {
        for commit in self.older.drain(..count.min(self.older.len())) {
            self.base = commit.parents.first().cloned();
            self.rows.insert(0, Row::new(commit));
        }
    }

    fn swap(&mut self, index: usize, other: usize, cx: &mut Context<Self>) {
        if index.max(other) < self.rows.len() {
            self.rows.swap(index, other);
            cx.notify();
        }
    }

    fn set_action(
        &mut self,
        id: &str,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.iter_mut().find(|row| row.commit.id == id) else {
            return;
        };
        row.action = action;
        if action == Action::Reword && row.message.is_none() {
            let text = row.commit.message.clone();
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
            let changed = cx.subscribe(&state, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            row.message = Some((state, changed));
        }
        cx.notify();
    }

    fn is_valid(&self, cx: &App) -> bool {
        let steps: Vec<_> = self.rows.iter().map(|r| (r.action, r.text(cx))).collect();
        is_valid(
            steps
                .iter()
                .map(|(action, text)| (*action, text.as_deref())),
        )
    }

    /// Certains commits de la liste sont sur la branche distante.
    fn rewrites_pushed(&self, cx: &App) -> bool {
        // Sans branche distante suivie, rien n'est « poussé ».
        self.git.read(cx).status().upstream.is_some()
            && self.rows.iter().any(|row| !row.commit.unpushed)
    }

    /// Le dépôt peut être réécrit maintenant.
    fn is_ready(&self, cx: &App) -> bool {
        let git = self.git.read(cx);
        git.busy().is_none()
            && git.status().operation.is_none()
            && git.dir() == Some(self.dir.as_str())
    }

    /// Commits que la liste supprime ou réécrit, en libellés : (supprimés, déjà poussés).
    fn risks(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        let tracked = self.git.read(cx).status().upstream.is_some();
        let labels: Vec<String> = self
            .rows
            .iter()
            .map(|row| format!("{} {}", row.commit.short, row.commit.summary))
            .collect();
        let rows = self
            .rows
            .iter()
            .zip(&labels)
            .map(|(row, label)| (row.action, row.commit.unpushed, label.as_str()));
        let (removed, pushed) = at_risk(rows, tracked);
        (
            removed.into_iter().map(String::from).collect(),
            pushed.into_iter().map(String::from).collect(),
        )
    }

    /// Ferme la boîte et lance le rebase. Si la liste supprime ou réécrit des commits, ou si des
    /// fichiers ne sont pas enregistrés, il faut d'abord le confirmer, par-dessus la boîte : un refus
    /// y ramène, avec la liste préparée.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_valid(cx) || !self.is_ready(cx) {
            return;
        }
        let step = |row: &Row| Step {
            action: row.action,
            id: row.commit.id.clone(),
            message: row.text(cx).map(|text| text.to_string()),
        };
        let steps: Vec<Step> = self.rows.iter().map(step).collect();
        let base = self.base.clone();
        let git = self.git.clone();
        let (removed, pushed) = self.risks(cx);
        let unsaved = git.read(cx).unsaved_warning(cx);
        // Appelé depuis la boîte : c'est elle qui est devant.
        let own = window.active_dialog(cx);
        if removed.is_empty() && pushed.is_empty() && unsaved.is_none() {
            window.close_dialog(cx);
            run(&git, base, steps, window, cx);
            return;
        }
        let (view, asked) = (cx.entity(), self.dir.clone());
        let branch = current_branch(Path::new(&asked));
        Question::new(
            t("native.git.rebase.confirm.title"),
            confirmation(&removed, &pushed, unsaved).into(),
            t("native.git.rebase.confirm.ok"),
        )
        .ask(window, cx, move |window, cx| {
            // Autre dossier : c'est dit, et la boîte reste, sans pouvoir lancer.
            if !git.update(cx, |git, cx| {
                git.is_still_in(&asked, branch.as_deref(), window, cx)
            }) {
                return;
            }
            if view.read(cx).is_ready(cx) {
                if let Some(own) = own {
                    window.close_dialog_by_id(own, cx);
                }
            } else if git.read(cx).busy().is_none() {
                // Opération commencée ailleurs : la boîte reste, sans pouvoir lancer.
                return;
            }
            // Occupé, `run` le dit et ne lance rien.
            run(&git, base.clone(), steps.clone(), window, cx);
        });
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let dropped = row.action == Action::Drop;
        let last = index + 1 == self.rows.len();
        let when = DateTime::from_timestamp(row.commit.time, 0);
        let when = when.map(|at| relative_time(at, lang()));
        let (view, id, action) = (cx.weak_entity(), row.commit.id.clone(), row.action);
        let choice = Button::new(("action", index))
            .xsmall()
            .outline()
            .label(t(action_key(action)))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                ACTIONS.into_iter().fold(menu, |menu, choice| {
                    let (view, id) = (view.clone(), id.clone());
                    let item = PopupMenuItem::new(t(action_key(choice))).checked(choice == action);
                    menu.item(item.on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.set_action(&id, choice, window, cx);
                        });
                    }))
                })
            });
        let message = row.message.as_ref().filter(|_| action == Action::Reword);
        v_flex()
            .gap_1()
            .py_1()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(("plus-tot", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowUp)
                            .tooltip(t("git.rebase.up"))
                            .disabled(index == 0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.swap(index, index.saturating_sub(1), cx);
                            })),
                    )
                    .child(
                        Button::new(("plus-tard", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowDown)
                            .tooltip(t("git.rebase.down"))
                            .disabled(last)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.swap(index, index + 1, cx);
                            })),
                    )
                    .child(div().flex_none().child(choice))
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(row.commit.short.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(dropped, |summary| summary.text_color(muted).line_through())
                            .child(row.commit.summary.clone()),
                    )
                    .children(
                        when.map(|when| div().flex_none().text_xs().text_color(muted).child(when)),
                    ),
            )
            .children(message.map(|(state, _)| Textarea::new(state).small().h(px(90.))))
            .into_any_element()
    }
}

impl Render for RebaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let body = v_flex().gap_2().text_sm();
        if let Some(note) = &self.note {
            return body.child(div().text_color(muted).child(note.clone()));
        }
        if !self.loaded {
            return body.child(Spinner::new().small());
        }
        let valid = self.is_valid(cx);
        let rows: Vec<AnyElement> = (0..self.rows.len())
            .map(|index| self.row(index, cx))
            .collect();
        let pushed = self.rewrites_pushed(cx).then(|| {
            div()
                .text_color(warning)
                .child(t("git.rebase.pushedWarning"))
        });
        let older = (!self.older.is_empty()).then(|| {
            Button::new("plus-ancien")
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .label(t("native.git.rebase.older"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.include(1);
                    cx.notify();
                }))
        });
        body.child(div().text_color(muted).child(t("git.rebase.hint")))
            .children(pushed)
            .child(h_flex().children(older))
            .child(
                v_flex()
                    .id("commits-du-rebase")
                    .max_h(window.viewport_size().height * 0.55)
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(muted)
                            .when(!valid, |footer| footer.child(t("git.rebase.invalid"))),
                    )
                    .child(
                        Button::new("annuler")
                            .small()
                            .label(t("common.actions.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("lancer")
                            .small()
                            .primary()
                            .label(t("git.rebase.start"))
                            .disabled(!valid || !self.is_ready(cx))
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }
}

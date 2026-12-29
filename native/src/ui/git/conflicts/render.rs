//! Dessin de la page des conflits.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::EditorState;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::git_model::conflicts::Choice;

use super::ops::{abort_button, continue_button, file_name};
use super::{ConflictsPage, Shown, Side};
use crate::theme::{self, color};
use crate::ui::commands::SaveFile;
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::style::{SPACE_LG, SPACE_SM, SPACE_XS};

/// Où en est le fichier affiché.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Conflits qui restent dans son texte.
    Conflicts(usize),
    /// Plus de conflit dans le texte, mais Git le voit toujours en conflit.
    ToConfirm,
    /// Git ne le voit plus en conflit, et l'opération est à finir.
    Settled,
    /// Texte pas lu, ou plus d'opération en cours.
    Unknown,
}

impl ConflictsPage {
    /// Fichiers encore en conflit.
    fn files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shown.as_ref().map(|shown| shown.path.clone());
        let theme = cx.theme();
        let (hover, active, muted) = (theme.list_hover, theme.list_active, theme.muted_foreground);
        let border = theme.border;
        let files: Vec<(String, String)> = self
            .git
            .read(cx)
            .conflicted()
            .map(|change| (change.path.clone(), change.rel_path.clone()))
            .collect();
        let title = t_count("native.git.conflicts.files", files.len() as i64, &[]);
        let rows = files.into_iter().enumerate().map(|(index, (path, rel))| {
            let selected = shown.as_ref() == Some(&path);
            let (dir, name) = rel.rsplit_once('/').unwrap_or(("", &rel));
            v_flex()
                .id(("fichier-en-conflit", index))
                .px_2()
                .py_1()
                .cursor_pointer()
                .hover(move |row| row.bg(hover))
                .when(selected, |row| row.bg(active))
                .child(div().truncate().child(name.to_string()))
                .when(!dir.is_empty(), |row| {
                    let dir = div().truncate().text_xs().text_color(muted);
                    row.child(dir.child(rel[..rel.len() - name.len() - 1].to_string()))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(path.clone(), window, cx);
                }))
        });
        v_flex()
            .id("fichiers-en-conflit")
            .flex_none()
            .w(px(200.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(border)
            .child(div().px_2().py_1().text_color(muted).child(title))
            .children(rows)
    }

    /// Ce que l'on sait du fichier. Seul Git dit s'il est encore en conflit : plus de marqueur ne
    /// veut pas dire résolu.
    pub(super) fn stage(&self, shown: &Shown, cx: &App) -> Stage {
        let git = self.git.read(cx);
        if self.is_conflicted(&shown.path, cx) {
            match shown.blocks.len() {
                0 if self.can_resolve(cx) => Stage::ToConfirm,
                0 => Stage::Unknown,
                count => Stage::Conflicts(count),
            }
        } else if git.is_read() && git.resumable().is_some() {
            Stage::Settled
        } else {
            Stage::Unknown
        }
    }

    /// Fichier, conflits qui restent, passage de l'un à l'autre, et versions entières.
    fn header(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let roles = theme::roles(cx);
        let stage = match self.stage(shown, cx) {
            Stage::Conflicts(count) => Some((
                t_count("native.git.conflicts.count", count as i64, &[]),
                roles.attention,
            )),
            Stage::ToConfirm => Some((t("native.git.conflicts.toConfirm"), roles.active)),
            Stage::Settled => Some((t("native.git.conflicts.settled"), roles.success)),
            Stage::Unknown => None,
        };
        let muted = cx.theme().muted_foreground;
        let relative = self.git.read(cx).dir().and_then(|dir| {
            let path = Path::new(&shown.path).strip_prefix(dir).ok()?;
            let parent = path.parent()?.display().to_string();
            (!parent.is_empty()).then_some(parent)
        });
        let count = shown.blocks.len();
        let step = |id: &'static str, icon: IconName, hint: &str, next: bool| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(t(hint))
                .on_click(cx.listener(move |this, _, _, cx| this.go(next, cx)))
        };
        let steps = (count > 1).then(|| {
            let (index, count) = ((shown.current + 1).to_string(), count.to_string());
            let values = [("index", index.as_str()), ("count", count.as_str())];
            h_flex()
                .gap(SPACE_XS)
                .child(step(
                    "precedent",
                    IconName::ArrowUp,
                    "native.git.conflicts.previous",
                    false,
                ))
                .child(step(
                    "suivant",
                    IconName::ArrowDown,
                    "native.git.conflicts.next",
                    true,
                ))
                .child(
                    div()
                        .text_color(muted)
                        .child(t_with("native.git.conflicts.position", &values)),
                )
        });
        let waiting = self.git.read(cx).busy().is_some() || shown.sides.is_none();
        let take = |side: Side| {
            let key = format!("conflicts.takeAll.{}", side.name());
            Button::new(("tout-prendre", side as usize))
                .ghost()
                .small()
                .label(t(&key))
                .disabled(waiting)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.take_all(side, window, cx);
                }))
        };
        let conflicted = self.is_conflicted(&shown.path, cx);
        let takes = conflicted.then(|| [take(Side::Ours), take(Side::Theirs)]);
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap(SPACE_SM)
            .px(SPACE_LG)
            .py(SPACE_XS)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Icon::new(IconName::GitMerge)
                    .small()
                    .flex_none()
                    .text_color(color(roles.attention)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(file_name(&shown.path).to_string()),
            )
            .children(relative.map(|dir| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(dir)
            }))
            .children(stage.map(|(text, tone)| {
                div()
                    .pl(SPACE_SM)
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .text_color(color(tone))
                    .child(text)
            }))
            .children(steps)
            .child(div().flex_1())
            .children(takes.into_iter().flatten())
    }

    /// Choix du conflit courant, et fin de la résolution.
    fn choices(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let none = shown.blocks.is_empty();
        let busy = self.git.read(cx).busy().is_some();
        let choices = Choice::ALL.map(|choice| {
            let key = choice.label_key();
            Button::new(key)
                .small()
                .outline()
                .label(t(key))
                .disabled(none)
                .on_click(cx.listener(move |this, _, window, cx| this.accept(choice, window, cx)))
        });
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap(SPACE_SM)
            .px(SPACE_LG)
            .py(SPACE_SM)
            .border_b_1()
            .border_color(cx.theme().border)
            .children(choices)
            .child(
                Button::new("editer")
                    .small()
                    .ghost()
                    .icon(IconName::Pencil)
                    .label(t("native.git.conflicts.edit"))
                    .disabled(self.result(cx).is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("resolu")
                    .small()
                    .primary()
                    .icon(IconName::Check)
                    .label(t("native.git.conflicts.markResolved"))
                    .loading(self.resolving.is_some())
                    .disabled(busy || !self.can_resolve(cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.mark_resolved(window, cx);
                    })),
            )
    }

    /// Aide sur la prochaine étape ; plus aucun fichier en conflit d'après Git, l'opération se
    /// continue ou s'abandonne d'ici aussi.
    fn hint(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let git = self.git.read(cx);
        let others = git.conflicted().next().is_some();
        let text = match self.stage(shown, cx) {
            Stage::Conflicts(_) => Some(t("native.git.conflicts.hint.choose")),
            Stage::ToConfirm => Some(t("native.git.conflicts.hint.confirm")),
            Stage::Settled if others => Some(t("native.git.conflicts.hint.others")),
            Stage::Settled => Some(t("native.git.conflicts.hint.continue")),
            // Résolu sans opération à finir, ou opération abandonnée : le fichier reste lisible.
            Stage::Unknown if git.is_read() && !self.is_conflicted(&shown.path, cx) => {
                Some(t("conflicts.noSides"))
            }
            Stage::Unknown => None,
        };
        let operation = git.resumable().filter(|_| !others);
        let actions = operation.map(|operation| {
            let abort = abort_button(&self.git, operation, cx).small().ghost();
            let resume = continue_button(&self.git, cx).small().primary();
            [abort, resume]
        });
        let soft = color(theme::roles(cx).text_soft);
        h_flex()
            .flex_none()
            .flex_wrap()
            .min_h(px(40.))
            .gap(SPACE_SM)
            .px(SPACE_LG)
            .py(SPACE_XS)
            .border_t_1()
            .border_color(cx.theme().border)
            .text_color(soft)
            .child(Icon::new(IconName::Info).small().flex_none())
            .child(div().flex_1().min_w_0().children(text))
            .children(actions.into_iter().flatten())
    }

    /// Un des trois textes, sous son titre ; `state` absent : `note` à la place.
    fn pane(
        &self,
        title: SharedString,
        state: Option<(&Entity<EditorState>, bool)>,
        note: SharedString,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let writable = matches!(state, Some((_, true)));
        let content: AnyElement = match state {
            Some((state, writable)) => {
                let surface = self.editor.read(cx).surface(state);
                surface.readonly(!writable).into_any_element()
            }
            None => div().p_3().text_color(muted).child(note).into_any_element(),
        };
        let icon = if writable {
            IconName::FileText
        } else {
            IconName::GitBranch
        };
        v_flex()
            .size_full()
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_none()
                    .gap(SPACE_SM)
                    .px(SPACE_LG)
                    .py(SPACE_SM)
                    .bg(theme.muted)
                    .when(writable, |title| title.text_color(theme.link))
                    .child(Icon::new(icon).small().flex_none())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(writable, |title| {
                        let editable = t("native.git.conflicts.editable");
                        title.child(div().text_xs().text_color(muted).child(editable))
                    }),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    fn panes(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let result = self.result(cx);
        let Some(sides) = &shown.sides else {
            return div().p_3().child(Spinner::new().small()).into_any_element();
        };
        let deleted = || t("native.git.conflicts.deletedSide");
        let incoming = match &shown.incoming {
            Some(name) => t_with("native.git.conflicts.theirsOf", &[("name", name)]),
            None => t("native.git.conflicts.theirs"),
        };
        let side = |title, state, text: &Option<String>| {
            let state = text.as_ref().map(|_| (state, false));
            self.pane(title, state, deleted(), cx)
        };
        let ours = side(
            t("native.git.conflicts.ours"),
            &shown.ours.state,
            &sides.ours,
        );
        let theirs = side(incoming, &shown.theirs.state, &sides.theirs);
        let middle = match (&result, shown.missing) {
            (Some(_), _) | (None, true) => {
                let state = result.as_ref().map(|state| (state, true));
                self.pane(t("native.git.conflicts.result"), state, deleted(), cx)
                    .into_any_element()
            }
            // Pas encore lu, onglet fermé, ou pas du texte.
            (None, false) => v_flex()
                .p_3()
                .gap_2()
                .items_start()
                .child(t("native.git.conflicts.notOpen"))
                .child(
                    Button::new("relire")
                        .small()
                        .label(t("git.changes.openFile"))
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                )
                .into_any_element(),
        };
        h_resizable("versions")
            .child(resizable_panel().child(ours))
            .child(resizable_panel().child(middle))
            .child(resizable_panel().child(theirs))
            .into_any_element()
    }
}

impl Render for ConflictsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal(window, cx);
        let muted = cx.theme().muted_foreground;
        let files = self.files(cx);
        let page = v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| this.save(window, cx)));
        // Le seul fichier en conflit est celui que l'on voit : sa liste n'apprendrait rien.
        let current = self.shown.as_ref().map(|shown| &shown.path);
        let conflicted = self.git.read(cx).conflicted();
        let others = conflicted.filter(|change| Some(&change.path) != current);
        let listed = others.count() > 0;
        let Some(shown) = &self.shown else {
            let note = t("native.git.conflicts.none");
            return page.child(div().p_3().text_color(muted).child(note));
        };
        let choices = self
            .is_conflicted(&shown.path, cx)
            .then(|| self.choices(shown, cx));
        let body = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.header(shown, cx))
            .children(choices)
            .child(div().flex_1().min_h_0().child(self.panes(shown, cx)))
            .child(self.hint(shown, cx));
        page.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .when(listed, |row| row.child(files))
                .child(body),
        )
    }
}

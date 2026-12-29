//! « Pourquoi ce blocage ? » : page du centre qui dit pourquoi le commit est indisponible, et mène à
//! la prochaine étape. Elle suit l'état Git : une fois l'opération finie, elle le dit.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use ideuh_core::git::FileChange;
use ideuh_core::git_model::messages::{Refusal, operation_label};

use super::ops::{abort_button, continue_button, file_name, operation_title};
use crate::editor::EditorView;
use crate::theme::{self, color};
use crate::ui::git::GitProject;
use crate::ui::graph::pages::{OpenPage, RenamePage};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::style::{SPACE_LG, SPACE_SM, SPACE_XL};

const KEY: &str = "commit-bloque";
/// Largeur de lecture.
const WIDTH: f32 = 480.;

/// Titre de la page, d'après l'état Git.
pub(super) fn title(git: &GitProject) -> SharedString {
    match git.status().operation.as_deref() {
        Some(operation) => operation_title(operation),
        None if git.conflicted().next().is_some() => t("conflicts.title"),
        None => t("native.git.operation.none"),
    }
}

/// Pourquoi le commit est bloqué, un paragraphe par texte.
pub(super) fn reasons(git: &GitProject) -> Vec<SharedString> {
    let conflicted: Vec<&FileChange> = git.conflicted().collect();
    let kept = t("native.git.operation.messageKept");
    let Some(operation) = git.resumable() else {
        return match conflicted.is_empty() {
            true => vec![t("native.git.operation.noneText")],
            false => vec![Refusal::Conflicted.message(lang()).into(), kept],
        };
    };
    let label = operation_label(operation, lang());
    let op = ("op", label.as_str());
    let cause = match conflicted[..] {
        [] => t_with("native.git.operation.toFinish", &[op]),
        [file] => {
            let name = ("name", file_name(&file.path));
            t_with("native.git.operation.blockedBy", &[name, op])
        }
        _ => {
            let count = conflicted.len() as i64;
            t_count("native.git.operation.blockedByFiles", count, &[op])
        }
    };
    vec![cause, t("native.git.operation.reason"), kept]
}

/// Ouvre la page qui explique le blocage.
pub fn explain(git: &Entity<GitProject>, editor: &Entity<EditorView>, cx: &mut App) {
    let title = title(git.read(cx));
    let workspace = git.read(cx).workspace().clone();
    let (git, editor) = (git.clone(), editor.clone());
    let page = OpenPage {
        key: KEY.into(),
        title,
        icon: IconName::GitMerge,
        build: Rc::new(move |_, cx| {
            let (git, editor) = (git.clone(), editor.clone());
            let view = cx.new(|cx| BlockedPage::new(git, editor, cx));
            let focus = view.focus_handle(cx);
            (view.into(), focus)
        }),
        again: Rc::new(|_, _, _| {}),
    };
    workspace.update(cx, |_, cx| cx.emit(page));
}

pub struct BlockedPage {
    git: Entity<GitProject>,
    editor: Entity<EditorView>,
    /// Titre de son onglet.
    title: SharedString,
    focus: FocusHandle,
    _changes: Subscription,
}

impl BlockedPage {
    pub fn new(
        git: Entity<GitProject>,
        editor: Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changes = cx.observe(&git, |this, git, cx| {
            let title = title(git.read(cx));
            if this.title != title {
                this.title = title.clone();
                let key = KEY.into();
                let workspace = git.read(cx).workspace().clone();
                workspace.update(cx, |_, cx| cx.emit(RenamePage { key, title }));
            }
            cx.notify();
        });
        Self {
            title: title(git.read(cx)),
            git,
            editor,
            focus: cx.focus_handle(),
            _changes: changes,
        }
    }

    /// La prochaine étape d'abord : résoudre, sinon continuer ; puis abandonner.
    fn actions(&self, cx: &App) -> impl IntoElement + use<> {
        let project = self.git.read(cx);
        let operation = project.resumable();
        let next = match project.conflicted().next() {
            Some(file) => {
                let path = file.path.clone();
                let name = [("name", file_name(&path))];
                let label = t_with("native.git.operation.resolveFile", &name);
                let (git, editor) = (self.git.clone(), self.editor.clone());
                let resolve = Button::new("resoudre").label(label);
                Some(resolve.on_click(move |_, _, cx| {
                    super::open(&git, &editor, Some(path.clone()), cx);
                }))
            }
            None => operation.map(|_| continue_button(&self.git, cx)),
        };
        let abort = operation.map(|operation| abort_button(&self.git, operation, cx).outline());
        h_flex()
            .flex_wrap()
            .gap(SPACE_SM)
            .children(next.map(|button| button.primary()))
            .children(abort)
    }
}

impl Focusable for BlockedPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BlockedPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let roles = theme::roles(cx);
        let blocked = git.resumable().is_some() || git.conflicted().next().is_some();
        let icon = match blocked {
            true => Icon::new(IconName::GitMerge).text_color(color(roles.attention)),
            false => Icon::new(IconName::CircleCheck).text_color(color(roles.success)),
        };
        let soft = color(roles.text_soft);
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_color(cx.theme().foreground)
            .items_center()
            .justify_center()
            .p(SPACE_XL)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(WIDTH))
                    .gap(SPACE_LG)
                    .child(
                        h_flex()
                            .gap(SPACE_SM)
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(icon.large())
                            .child(t("native.git.operation.label")),
                    )
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(title(git)),
                    )
                    .children(
                        reasons(git)
                            .into_iter()
                            .map(|text| div().text_color(soft).child(text)),
                    )
                    .when(blocked, |page| page.child(self.actions(cx))),
            )
    }
}

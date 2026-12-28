//! Volet Éditeur : édition de code avec coloration tree-sitter.

use gpui::{
    App, AppContext, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div,
};
use gpui_component::ActiveTheme;

use crate::shell::Pane;

/// Construit le volet. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(_window: &mut Window, cx: &mut App) -> Pane {
    let focus = cx.focus_handle();
    let view = cx.new(|_| EditorView {
        focus: focus.clone(),
    });
    Pane {
        view: view.into(),
        focus,
    }
}

/// Texte de remplacement.
struct EditorView {
    focus: FocusHandle,
}

impl Render for EditorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child("Éditeur : à venir")
    }
}

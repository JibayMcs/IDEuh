//! Journal d'un serveur, dans une boîte : texte en lecture seule, qui suit ce qui arrive.

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Window, div, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{Editor, EditorState};
use ideuh_core::toolchain::Language;

use super::LspProject;
use crate::ui::i18n::{t, t_with};

struct LogView {
    language: &'static str,
    text: Entity<EditorState>,
    /// Longueur et dernière ligne montrées : le journal n'est repris que s'il a changé.
    shown: (usize, Option<String>),
    _changes: Subscription,
}

impl LogView {
    fn new(
        lsp: &Entity<LspProject>,
        language: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .soft_wrap(true)
        });
        let changes = cx.observe_in(lsp, window, |this, lsp, window, cx| {
            this.reload(&lsp, window, cx)
        });
        let mut this = Self {
            language,
            text,
            shown: (usize::MAX, None),
            _changes: changes,
        };
        this.reload(lsp, window, cx);
        this
    }

    fn reload(&mut self, lsp: &Entity<LspProject>, window: &mut Window, cx: &mut Context<Self>) {
        let lines: Vec<&str> = lsp
            .read(cx)
            .log(self.language)
            .map(String::as_str)
            .collect();
        let now = (lines.len(), lines.last().map(|line| line.to_string()));
        if self.shown == now {
            return;
        }
        let content = match lines.is_empty() {
            true => t("lsp.log.empty").to_string(),
            false => lines.join("\n"),
        };
        self.shown = now;
        self.text.update(cx, |state, cx| {
            state.set_value(content, window, cx);
            // La fin, comme un terminal.
            let end = state.text().len();
            state.set_selected_range(end..end, cx);
        });
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(420.))
            .child(Editor::new(&self.text).h_full().readonly(true))
    }
}

pub(super) fn show(
    lsp: &Entity<LspProject>,
    language: &'static Language,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| LogView::new(lsp, language.id, window, cx));
    let title = t_with("lsp.log.title", &[("name", language.name)]);
    let width = (window.viewport_size().width * 0.8).min(px(1000.));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title(title.clone()).w(width).child(view.clone())
    });
}

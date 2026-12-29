//! Journal d'un serveur, dans une boîte : texte en lecture seule, qui suit ce qui arrive.

use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Task, Window, div, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{Editor, EditorState};
use ideuh_core::toolchain::Language;

use super::LspProject;
use crate::ui::i18n::{t, t_with};

/// Attente avant de montrer les lignes qui arrivent.
const REFRESH: Duration = Duration::from_millis(250);

struct LogView {
    language: &'static str,
    text: Entity<EditorState>,
    /// Version du journal montrée : il n'est repris que s'il a changé.
    shown: Option<u64>,
    /// Reprise à venir. Un serveur bavard écrit des dizaines de lignes par seconde : elles arrivent
    /// ensemble.
    waiting: Option<Task<()>>,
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
            this.changed(lsp, window, cx)
        });
        let mut this = Self {
            language,
            text,
            shown: None,
            waiting: None,
            _changes: changes,
        };
        this.reload(lsp, window, cx);
        this
    }

    /// L'état des serveurs a changé, peut-être sans que ce journal ait avancé.
    fn changed(&mut self, lsp: Entity<LspProject>, window: &mut Window, cx: &mut Context<Self>) {
        let now = lsp.read(cx).log_version(self.language);
        if self.shown == Some(now) || self.waiting.is_some() {
            return;
        }
        self.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.waiting = None;
                this.reload(&lsp, window, cx);
            });
        }));
    }

    fn reload(&mut self, lsp: &Entity<LspProject>, window: &mut Window, cx: &mut Context<Self>) {
        let project = lsp.read(cx);
        self.shown = Some(project.log_version(self.language));
        let lines: Vec<&str> = project.log(self.language).map(String::as_str).collect();
        let content = match lines.is_empty() {
            true => t("lsp.log.empty").to_string(),
            false => lines.join("\n"),
        };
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

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::ui::lsp::{ClientEvent, Message};
    use crate::ui::search::tests::open_project;

    /// Une rafale de lignes n'est reprise qu'une fois, et ce qui n'est pas du journal, jamais.
    #[gpui::test]
    fn a_burst_of_lines_is_shown_once(cx: &mut TestAppContext) {
        let (project, cx) = open_project(cx, &[("a.rs", "")]);
        let editor = project.view.read_with(cx, |view, _| view.editor().clone());
        let lsp = editor.read_with(cx, |editor, _| editor.lsp().clone());
        let view = cx.update(|window, cx| cx.new(|cx| LogView::new(&lsp, "rust", window, cx)));
        let shown = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| view.text.read(cx).value().to_string())
        };
        let empty = shown(cx);
        for i in 0..50 {
            let event = ClientEvent::Log(format!("ligne {i}"));
            let language = "rust".to_string();
            lsp.update(cx, |lsp, cx| {
                lsp.receive(Message::Event { language, event }, cx)
            });
            cx.run_until_parked();
        }
        assert_eq!(shown(cx), empty);
        cx.executor().advance_clock(REFRESH);
        cx.run_until_parked();
        assert_eq!(shown(cx).lines().count(), 50);
        assert!(shown(cx).ends_with("ligne 49"));
        lsp.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.waiting.is_none()));
    }
}

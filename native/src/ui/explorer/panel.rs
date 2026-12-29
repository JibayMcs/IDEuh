//! L'explorateur et l'éditeur en volets d'un dock (`gpui_component::dock`), sous les noms que la
//! disposition enregistre.

use gpui::{App, Context, EventEmitter, FocusHandle, Focusable, IntoElement, Window};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};

use super::ExplorerView;
use crate::editor::EditorView;
use crate::ui::i18n::t;

impl EventEmitter<PanelEvent> for ExplorerView {}

impl BasePanel for ExplorerView {
    fn panel_name(&self) -> &'static str {
        "ideuh.files"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ExplorerView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.files")
    }
}

impl EventEmitter<PanelEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state().read(cx).focus_handle(cx).clone()
    }
}

impl BasePanel for EditorView {
    fn panel_name(&self) -> &'static str {
        "ideuh.editor"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for EditorView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("dock.editor")
    }
}

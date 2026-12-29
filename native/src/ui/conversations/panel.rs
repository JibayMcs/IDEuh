//! Le panneau des conversations en volet du dock, sous le nom que la disposition enregistre.

use gpui::{App, Context, EventEmitter, FocusHandle, Focusable, IntoElement, Window};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};

use super::{ConversationsView, Found};
use crate::ui::i18n::t;

impl EventEmitter<PanelEvent> for ConversationsView {}
impl EventEmitter<Found> for ConversationsView {}

impl Focusable for ConversationsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for ConversationsView {
    fn panel_name(&self) -> &'static str {
        "ideuh.claude"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ConversationsView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("claude.conversations.title")
    }
}

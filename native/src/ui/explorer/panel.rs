//! L'explorateur en volet du dock (`gpui_component::dock`), sous le nom que la disposition
//! enregistre.

use gpui::{App, Context, EventEmitter, IntoElement, Window};
use gpui_component::button::Button;
use gpui_component::dock::{BasePanel, Panel, PanelEvent};

use super::ExplorerView;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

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
        t("native.dock.files")
    }

    fn toolbar_buttons(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Button>> {
        let collapse = Button::new("tout-replier")
            .icon(IconName::ListChevronsDownUp)
            .tooltip(t("layout.files.collapseAll"))
            .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx)));
        Some(vec![collapse])
    }
}

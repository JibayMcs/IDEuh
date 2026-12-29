//! Dessin du volet, et sa place dans le dock (`gpui_component::dock`).

use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, Styled,
    WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{Escape, Input};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};

use super::{SearchBar, TerminalsPanel};
use crate::terminal::TerminalView;
use crate::ui::commands::SearchTerminal;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

impl EventEmitter<PanelEvent> for TerminalsPanel {}

impl BasePanel for TerminalsPanel {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.terminal"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for TerminalsPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("native.dock.terminal")
    }

    /// Les onglets des terminaux servent de barre de titre.
    fn title_bar(&self, _: &App) -> bool {
        false
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl TerminalsPanel {
    fn search_bar(&self, search: &SearchBar, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let button = |id: &'static str, icon: IconName, tooltip: &str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(t(tooltip))
        };
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .text_sm()
            .bg(theme.muted)
            // Échap, que le champ laisse remonter.
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.close_search(window, cx)))
            .child(div().w_64().child(Input::new(&search.input).small()))
            .child(
                button("plus-ancien", IconName::ChevronUp, "native.terminal.older")
                    .on_click(cx.listener(|this, _, _, cx| this.search_again(true, cx))),
            )
            .child(
                button(
                    "plus-recent",
                    IconName::ChevronDown,
                    "native.terminal.newer",
                )
                .on_click(cx.listener(|this, _, _, cx| this.search_again(false, cx))),
            )
            .child(
                button("fin-recherche", IconName::X, "common.actions.close")
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
            )
            .children(search.missing.then(|| {
                div()
                    .text_color(theme.muted_foreground)
                    .child(t("search.noResults"))
            }))
    }

    /// Menu du clic droit dans un terminal, comme celui de la version Tauri.
    fn menu(&self, menu: PopupMenu, panel: WeakEntity<Self>, cx: &App) -> PopupMenu {
        let Some(tab) = self.tabs.get(self.active) else {
            return menu;
        };
        let view = tab.view.clone();
        let item = |label: &str, act: fn(&mut TerminalView, &mut Context<TerminalView>)| {
            let view = view.clone();
            PopupMenuItem::new(t(label)).on_click(move |_, _, cx| view.update(cx, act))
        };
        let selected = view.read(cx).selection_text().is_some();
        menu.item(item("menu.terminal.copy", |view, cx| view.copy(cx)).disabled(!selected))
            .item(item("menu.terminal.paste", |view, cx| view.paste(cx)))
            .separator()
            .item(item("menu.terminal.selectAll", |view, cx| {
                view.select_all(cx)
            }))
            .item(item("menu.terminal.clear", |view, cx| view.clear(cx)))
            .separator()
            .item(
                PopupMenuItem::new(t("native.terminal.search")).on_click(move |_, window, cx| {
                    let _ = panel.update(cx, |this, cx| this.show_search(window, cx));
                }),
            )
    }
}

impl Render for TerminalsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search = self.search.as_ref().map(|s| self.search_bar(s, cx));
        let shown = self.tabs.get(self.active).map(|tab| tab.view.clone());
        let this = cx.weak_entity();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SearchTerminal, window, cx| {
                this.show_search(window, cx);
            }))
            .child(self.tab_bar(cx))
            .children(search)
            .child(
                div()
                    .id("terminal-affiche")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .children(shown)
                    .context_menu(move |menu, _, cx| match this.upgrade() {
                        Some(panel) => panel.read(cx).menu(menu, this.clone(), cx),
                        None => menu,
                    }),
            )
    }
}

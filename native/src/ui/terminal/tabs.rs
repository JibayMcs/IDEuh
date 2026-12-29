//! Barre des onglets du volet : activer, fermer (croix ou clic du milieu), renommer (double clic),
//! réordonner par glisser-déposer, menu du clic droit.

use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClipboardItem, Context, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};

use super::TerminalsPanel;
use crate::ui::commands::NewTerminal;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

impl TerminalsPanel {
    pub(super) fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (warning, muted) = (theme.warning, theme.muted_foreground);
        let this = cx.weak_entity();
        let mut items = Vec::with_capacity(self.tabs.len());
        for (index, tab) in self.tabs.iter().enumerate() {
            let renaming = self.renaming.as_ref().filter(|r| r.tab == tab.id);
            let icon = tab.session.is_some().then(|| {
                let icon = Icon::new(IconName::GitFork).xsmall();
                let bypass = tab
                    .bypass
                    .then(|| bypass_icon(("bypass", index).into(), cx));
                h_flex()
                    .pl_2()
                    .gap_1()
                    .child(icon.text_color(muted))
                    .children(bypass)
            });
            let item = match renaming {
                Some(renaming) => Tab::new().child(
                    div()
                        .w(px(140.))
                        .on_action(cx.listener(|this, _: &Escape, window, cx| {
                            this.renaming = None;
                            this.focus_active(window, cx);
                            cx.notify();
                        }))
                        .child(Input::new(&renaming.input).xsmall()),
                ),
                None => Tab::new().label(self.label(index)),
            };
            // Cloche qui a sonné hors de la vue : une pastille.
            let bell = tab
                .bell
                .then(|| div().size(px(6.)).flex_none().rounded_full().bg(warning));
            let close = Button::new(("fermer-terminal", index))
                .ghost()
                .xsmall()
                .icon(IconName::X)
                .tooltip(t("common.actions.close"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // Sans cela, le clic activerait aussi l'onglet qui prend la place.
                    cx.stop_propagation();
                    this.close_tab(index, window, cx);
                }));
            let mut item = item
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        if event.click_count == 2 && this.renaming.is_none() {
                            this.start_rename(index, window, cx);
                        }
                    }),
                )
                .suffix(h_flex().pr_1().gap_1().children(bell).child(close));
            if let Some(icon) = icon {
                item = item.prefix(icon);
            }
            items.push(item);
        }
        // Onglet affiché d'une configuration qui tourne : de quoi l'arrêter.
        let running = self.tabs.get(self.active).and_then(|tab| {
            let run = tab.run.clone()?;
            (!tab.view.read(cx).is_stopped()).then_some(run)
        });
        let stop = running.map(|run| {
            Button::new("arreter-execution")
                .ghost()
                .xsmall()
                .icon(IconName::CircleStop)
                .tooltip(t("run.stop"))
                .on_click(cx.listener(move |this, _, _, cx| this.stop_run(&run, cx)))
        });
        let (clicked, moved, menu) = (this.clone(), this.clone(), this);
        TabBar::new("terminaux")
            .selected_index(self.active)
            .children(items)
            .on_click(move |index: &usize, window, cx| {
                let _ = clicked.update(cx, |this, cx| {
                    // Le second clic d'un renommage ne reprend pas le focus à la saisie.
                    let id = this.tabs.get(*index).map(|tab| tab.id);
                    if this.renaming.as_ref().map(|r| r.tab) != id {
                        this.activate(*index, window, cx);
                    }
                });
            })
            .on_reorder(move |from, to, _, cx| {
                let _ = moved.update(cx, |this, cx| this.reorder(from, to, cx));
            })
            .context_menu(move |index, popup, _, cx| {
                let Some(this) = menu.upgrade() else {
                    return popup;
                };
                let tabs = &this.read(cx).tabs;
                let session = tabs.get(index).and_then(|tab| tab.session.clone());
                tab_menu(popup, &menu, index, tabs.len(), session)
            })
            .suffix(
                h_flex()
                    .px_1()
                    .children(stop)
                    .child(
                        Button::new("chercher-terminal")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Search)
                            .tooltip(t("native.terminal.search"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_search(window, cx);
                            })),
                    )
                    .child(
                        Button::new("nouveau-terminal")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t("terminal.newTitle"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewTerminal), cx);
                            }),
                    ),
            )
    }
}

/// Une session lancée sans demande de permissions se signale partout où elle est montrée.
pub(in crate::ui) fn bypass_icon(id: ElementId, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(id)
        .flex_none()
        .tooltip(|window, cx| Tooltip::new(t("claude.tabs.bypassTitle")).build(window, cx))
        .child(
            Icon::new(IconName::Zap)
                .xsmall()
                .text_color(cx.theme().warning),
        )
}

fn tab_menu(
    menu: PopupMenu,
    panel: &WeakEntity<TerminalsPanel>,
    index: usize,
    count: usize,
    session: Option<String>,
) -> PopupMenu {
    type Act = fn(&mut TerminalsPanel, usize, &mut Window, &mut Context<TerminalsPanel>);
    let item = |label: &str, act: Act| {
        let panel = panel.clone();
        PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
            let _ = panel.update(cx, |this, cx| act(this, index, window, cx));
        })
    };
    let copy = session.map(|id| {
        PopupMenuItem::new(t("menu.claude.copyId")).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
        })
    });
    menu.item(item("common.actions.rename", TerminalsPanel::start_rename))
        .when_some(copy, |menu, copy| menu.item(copy))
        .separator()
        .item(item("menu.tabs.close", TerminalsPanel::close_tab))
        .item(item("menu.tabs.closeOthers", TerminalsPanel::close_others).disabled(count < 2))
        .item(
            item("menu.tabs.closeLeft", |this, index, window, cx| {
                this.close(0..index, window, cx)
            })
            .disabled(index == 0),
        )
        .item(
            item("menu.tabs.closeRight", |this, index, window, cx| {
                this.close(index + 1..usize::MAX, window, cx)
            })
            .disabled(index + 1 >= count),
        )
        .separator()
        .item(item("menu.terminalTabs.new", |this, _, window, cx| {
            this.new_shell(window, cx)
        }))
}

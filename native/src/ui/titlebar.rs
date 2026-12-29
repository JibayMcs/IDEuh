//! Commandes de la fenêtre à droite des onglets : mode bypass, zones et éditeur affichés, menu
//! Affichage. Équivalent de `src/components/TitleBar.tsx`.

use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Styled, Window, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::DockPlacement;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Selectable, Sizable, WindowExt, h_flex};

use super::git::Question;
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::workspace::WorkspaceView;
use super::workspace::arrangement::{View, ZONES};
use super::workspace::layout::Layout;
use crate::app;

/// Le mode bypass est actif : aucune restriction pour les fichiers ni pour les assistants.
pub fn bypass(cx: &App) -> bool {
    let settings = app::state(cx).read(cx).core().settings.get();
    settings.security.bypass_permissions
}

/// Bascule le mode bypass ; l'activer demande confirmation, avec les options qui seront données.
pub fn toggle_bypass(window: &mut Window, cx: &mut App) {
    let set = |on: bool, cx: &mut App| {
        app::state(cx).update(cx, |state, _| {
            state.update_settings(move |settings| settings.security.bypass_permissions = on)
        });
    };
    if bypass(cx) {
        return set(false, cx);
    }
    // Déjà demandé, ou une autre question attend.
    if window.has_active_dialog(cx) {
        return;
    }
    let args = app::state(cx).read(cx).core().settings.get();
    let args = match args.claude.bypass_args.join(" ") {
        none if none.is_empty() => t("titlebar.bypass.noArgs").to_string(),
        args => args,
    };
    Question::new(
        t("titlebar.bypass.confirmTitle"),
        t_with("titlebar.bypass.confirmMessage", &[("args", &args)]),
        t("titlebar.bypass.enable"),
    )
    .ask(window, cx, move |_, cx| set(true, cx));
}

/// Remet la disposition par défaut, après confirmation.
pub fn ask_reset(layout: &Entity<Layout>, window: &mut Window, cx: &mut App) {
    let layout = layout.downgrade();
    Question::new(
        t("titlebar.viewMenu.resetTitle"),
        t("titlebar.viewMenu.resetMessage"),
        t("titlebar.viewMenu.resetOk"),
    )
    .ask(window, cx, move |window, cx| {
        let _ = layout.update(cx, |layout, cx| layout.reset(window, cx));
    });
}

fn bypass_switch(cx: &App) -> impl IntoElement + use<> {
    let (on, off) = (IconName::ShieldOff, IconName::ShieldCheck);
    let (icon, label, hint) = match bypass(cx) {
        true => (on, "titlebar.bypass.labelOn", "titlebar.bypass.tooltipOn"),
        false => (
            off,
            "titlebar.bypass.labelOff",
            "titlebar.bypass.tooltipOff",
        ),
    };
    Button::new("bypass")
        .small()
        .icon(icon)
        .label(t(label))
        .tooltip(t(hint))
        .map(|button| match bypass(cx) {
            true => button.warning(),
            false => button.ghost(),
        })
        .on_click(|_, window, cx| toggle_bypass(window, cx))
}

fn zone_name(placement: DockPlacement) -> &'static str {
    match placement {
        DockPlacement::Left => "left",
        DockPlacement::Right => "right",
        DockPlacement::Bottom => "bottom",
        DockPlacement::Center => "center",
    }
}

/// Boutons des zones qui ont un panneau à montrer, puis de l'éditeur.
fn zone_toggles(layout: &Entity<Layout>, cx: &App) -> impl IntoElement + use<> {
    let arrangement = layout.read(cx).arrangement();
    let zones = ZONES.into_iter().filter_map(|placement| {
        let views = arrangement.views(placement);
        if views.is_empty() {
            return None;
        }
        let name = zone_name(placement);
        let views: Vec<String> = views.iter().map(|v| t(v.title()).to_string()).collect();
        let hint = t_with(
            "titlebar.zoneToggle",
            &[
                ("zone", &t(&format!("titlebar.zonePanel.{name}"))),
                ("views", &views.join(", ")),
            ],
        );
        let icon = match placement {
            DockPlacement::Left => IconName::PanelLeft,
            DockPlacement::Right => IconName::PanelRight,
            _ => IconName::PanelBottom,
        };
        let layout = layout.clone();
        Some(
            Button::new(name)
                .ghost()
                .small()
                .icon(icon)
                .selected(arrangement.is_zone_shown(placement))
                .tooltip(hint)
                .on_click(move |_, window, cx| {
                    layout.update(cx, |layout, cx| layout.toggle_zone(placement, window, cx));
                }),
        )
    });
    let editor = layout.clone();
    h_flex().children(zones).child(
        Button::new("editeur")
            .ghost()
            .small()
            .icon(IconName::CodeXml)
            .selected(!arrangement.is_hidden(View::Editor))
            .tooltip(t("titlebar.editorToggle"))
            .on_click(move |_, window, cx| {
                editor.update(cx, |layout, cx| {
                    layout.toggle_hidden(View::Editor, window, cx);
                });
            }),
    )
}

/// Entrées d'un panneau : l'afficher ou replier sa zone, et le masquer tout à fait.
fn view_menu(menu: PopupMenu, layout: &Entity<Layout>, view: View, cx: &App) -> PopupMenu {
    let arrangement = layout.read(cx).arrangement();
    let name = t(view.title());
    let act = |key: &str,
               icon: IconName,
               act: fn(&mut Layout, View, &mut Window, &mut Context<Layout>)| {
        let layout = layout.clone();
        PopupMenuItem::new(t_with(key, &[("view", &name)]))
            .icon(icon)
            .on_click(move |_, window, cx| {
                layout.update(cx, |layout, cx| act(layout, view, window, cx));
            })
    };
    let hidden = arrangement.is_hidden(view);
    let menu = match arrangement.is_shown(view) {
        true => menu.item(act(
            "palette.cmd.collapseView",
            IconName::ChevronDown,
            Layout::toggle,
        )),
        false => menu.item(act("palette.cmd.showView", IconName::Eye, Layout::show)),
    };
    match hidden {
        true => menu,
        false => menu.item(act("palette.cmd.hideView", IconName::EyeOff, Layout::hide)),
    }
}

/// Menu Affichage : chaque panneau sous sa zone, l'éditeur, et la disposition par défaut.
fn views_menu(layout: &Entity<Layout>) -> impl IntoElement + use<> {
    let layout = layout.clone();
    Button::new("affichage")
        .ghost()
        .small()
        .icon(IconName::PanelsTopLeft)
        .label(t("titlebar.viewMenu.button"))
        .tooltip(t("titlebar.viewMenu.tooltip"))
        .dropdown_menu(move |menu, window, cx| {
            let mut menu = menu;
            for placement in ZONES {
                let arrangement = layout.read(cx).arrangement();
                // Les panneaux masqués restent proposés, sous la zone où ils reviendront.
                let views: Vec<(View, bool)> = View::ALL
                    .into_iter()
                    .filter(|view| *view != View::Editor)
                    .filter(|view| arrangement.zone_of(*view) == placement)
                    .map(|view| (view, arrangement.is_hidden(view)))
                    .collect();
                if views.is_empty() {
                    continue;
                }
                let zone = zone_name(placement);
                menu = menu.label(t(&format!("titlebar.viewMenu.zone.{zone}")));
                for (view, hidden) in views {
                    let icon = match hidden {
                        true => IconName::EyeOff,
                        false => IconName::Eye,
                    };
                    let layout = layout.clone();
                    menu = menu.submenu_with_icon(
                        Some(Icon::new(icon)),
                        t(view.title()),
                        window,
                        cx,
                        move |menu, _, cx| view_menu(menu, &layout, view, cx),
                    );
                }
                menu = menu.separator();
            }
            let shown = !layout.read(cx).arrangement().is_hidden(View::Editor);
            let (editor, reset) = (layout.clone(), layout.clone());
            // Panneaux que l'utilisateur a glissés au centre, à côté de l'éditeur.
            let center: Vec<View> = View::ALL
                .into_iter()
                .filter(|view| *view != View::Editor)
                .filter(|view| {
                    layout.read(cx).arrangement().zone_of(*view) == DockPlacement::Center
                })
                .collect();
            menu = menu.label(t("titlebar.viewMenu.center")).item(
                PopupMenuItem::new(t("titlebar.viewMenu.editor"))
                    .checked(shown)
                    .on_click(move |_, window, cx| {
                        editor.update(cx, |layout, cx| {
                            layout.toggle_hidden(View::Editor, window, cx);
                        });
                    }),
            );
            for view in center {
                let layout = layout.clone();
                menu = menu.submenu(t(view.title()), window, cx, move |menu, _, cx| {
                    view_menu(menu, &layout, view, cx)
                });
            }
            menu.separator()
                .item(
                    PopupMenuItem::new(t("titlebar.viewMenu.reset"))
                        .on_click(move |_, window, cx| ask_reset(&reset, window, cx)),
                )
                .label(t("titlebar.viewMenu.dragHint"))
        })
}

/// Commandes placées à droite des onglets. Celles des panneaux n'y sont que si le projet est à
/// l'écran.
pub fn controls(project: Option<&Entity<WorkspaceView>>, cx: &App) -> impl IntoElement + use<> {
    let layout = project.map(|project| project.read(cx).layout().clone());
    h_flex()
        .gap_1()
        .child(bypass_switch(cx))
        .children(layout.map(|layout| {
            h_flex()
                .gap_1()
                .child(zone_toggles(&layout, cx))
                .child(views_menu(&layout))
        }))
}

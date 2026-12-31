//! Barre de titre de l'application : la marque, les onglets de projet, le champ des commandes au
//! centre ; à droite, le bypass, les volets, le thème et les réglages.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::DockPlacement;
use gpui_component::kbd::Kbd;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Selectable, Sizable, StyledExt, WindowExt, h_flex};

use super::commands::{Shortcuts, ShowSkills, run};
use super::git::Question;
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::style::{Frame, RADIUS_CONTROL};
use super::workspace::WorkspaceView;
use super::workspace::arrangement::{View, ZONES};
use super::workspace::layout::Layout;
use crate::app;
use crate::theme::{color, roles};

/// Largeur de fenêtre à partir de laquelle le champ des commandes montre son raccourci.
const KEYS_FROM: Pixels = px(1160.);
/// Et celle à partir de laquelle le bypass désactivé garde son mot.
const LABELS_FROM: Pixels = px(1360.);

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
        t("native.frame.resetMessage"),
        t("titlebar.viewMenu.resetOk"),
    )
    .ask(window, cx, move |window, cx| {
        let _ = layout.update(cx, |layout, cx| layout.reset(window, cx));
    });
}

/// État du bypass, toujours affiché : l'icône, le mot et la couleur changent ensemble. `short` :
/// l'icône seule quand il est désactivé, faute de place ; actif, il se lit toujours en entier.
fn bypass_switch(short: bool, cx: &App) -> impl IntoElement + use<> {
    let on = bypass(cx);
    let (icon, label, hint) = match on {
        true => (
            Icon::new(IconName::ShieldOff),
            "native.frame.bypassOn",
            "titlebar.bypass.tooltipOn",
        ),
        false => (
            Icon::new(IconName::ShieldCheck).text_color(color(roles(cx).success)),
            "native.frame.bypassOff",
            "titlebar.bypass.tooltipOff",
        ),
    };
    let button = Button::new("bypass").small().icon(icon).tooltip(t(hint));
    let button = match on {
        true => button.warning(),
        false => button.ghost(),
    };
    button
        .when(on || !short, |button| button.label(t(label)))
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

/// Boutons des zones qui ont un panneau à montrer.
fn zone_toggles(layout: &Entity<Layout>, cx: &App) -> impl IntoElement + use<> {
    let arrangement = layout.read(cx).arrangement();
    let shortcuts = Shortcuts::now(cx);
    let zones = ZONES.into_iter().filter_map(|placement| {
        let views = arrangement.views(placement);
        if views.is_empty() {
            return None;
        }
        let name = zone_name(placement);
        let views: Vec<String> = views.iter().map(|v| v.label().to_string()).collect();
        let hint = t_with(
            "titlebar.zoneToggle",
            &[
                ("zone", &t(&format!("titlebar.zonePanel.{name}"))),
                ("views", &views.join(", ")),
            ],
        );
        let (icon, command) = match placement {
            DockPlacement::Left => (IconName::PanelLeft, "layout.left"),
            DockPlacement::Right => (IconName::PanelRight, "layout.right"),
            _ => (IconName::PanelBottom, "layout.bottom"),
        };
        Some(
            Button::new(name)
                .ghost()
                .small()
                .icon(icon)
                .selected(arrangement.is_zone_shown(placement))
                .tooltip(shortcuts.hint(hint, command))
                .on_click(move |_, window, cx| run(command, window, cx)),
        )
    });
    h_flex().gap_1().children(zones)
}

/// Entrées d'un panneau : l'afficher ou replier sa zone, le masquer tout à fait, et le ranger dans
/// une autre zone.
pub(super) fn view_menu(
    menu: PopupMenu,
    layout: &Entity<Layout>,
    view: View,
    cx: &App,
) -> PopupMenu {
    let arrangement = layout.read(cx).arrangement();
    let name = view.label();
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
    let menu = match hidden {
        true => menu,
        false => menu.item(act("palette.cmd.hideView", IconName::EyeOff, Layout::hide)),
    };
    let here = arrangement.zone_of(view);
    let zones = ZONES.into_iter().filter(|placement| *placement != here);
    zones.fold(menu.separator(), |menu, placement| {
        let icon = match placement {
            DockPlacement::Left => IconName::PanelLeft,
            DockPlacement::Right => IconName::PanelRight,
            _ => IconName::PanelBottom,
        };
        let layout = layout.clone();
        let label = format!("native.frame.moveTo.{}", zone_name(placement));
        menu.item(
            PopupMenuItem::new(t(&label))
                .icon(icon)
                .on_click(move |_, window, cx| {
                    layout.update(cx, |layout, cx| layout.send_to(view, placement, window, cx));
                }),
        )
    })
}

/// Menu Affichage : chaque panneau sous sa zone, l'éditeur, et la disposition par défaut.
fn views_menu(layout: &Entity<Layout>) -> impl IntoElement + use<> {
    let layout = layout.clone();
    Button::new("affichage")
        .ghost()
        .small()
        .icon(IconName::PanelsTopLeft)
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
                        view.label(),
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
                menu = menu.submenu(view.label(), window, cx, move |menu, _, cx| {
                    view_menu(menu, &layout, view, cx)
                });
            }
            menu.separator()
                .menu_with_icon(
                    t("native.skills.title"),
                    Icon::new(IconName::Sparkles),
                    Box::new(ShowSkills),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t("titlebar.viewMenu.reset"))
                        .on_click(move |_, window, cx| ask_reset(&reset, window, cx)),
                )
                .label(t("titlebar.viewMenu.dragHint"))
        })
}

/// Filet entre deux groupes de boutons.
fn rule(cx: &App) -> impl IntoElement + use<> {
    let border = cx.theme().border;
    div().flex_none().mx_1().w(px(1.)).h(px(18.)).bg(border)
}

fn brand(cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .flex_none()
        .gap_2()
        .pr_2()
        .child(
            div()
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(color(roles(cx).action))
                .text_color(cx.theme().primary_foreground)
                .child(Icon::new(IconName::SquareTerminal).size(px(16.))),
        )
        .child(div().font_bold().child("IDEuh"))
}

/// Champ qui ouvre la palette de commandes.
fn command_field(width: Pixels, cx: &App) -> impl IntoElement + use<> {
    let theme = roles(cx);
    let (hover, soft) = (color(theme.hover), color(theme.text_soft));
    let shortcuts = Shortcuts::now(cx);
    let keys = shortcuts.keys("palette").filter(|_| width >= KEYS_FROM);
    let field = (width.as_f32() * 0.23).clamp(240., 430.);
    h_flex()
        .id("commandes")
        .debug_selector(|| "champ-commandes".into())
        .flex_shrink_1()
        .w(px(field))
        .min_w(px(120.))
        .h(px(30.))
        .px_2()
        .gap_2()
        .text_sm()
        .rounded(px(RADIUS_CONTROL.into()))
        .border_1()
        .border_color(color(theme.outline))
        .bg(color(theme.sunken))
        .text_color(soft)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(Icon::new(IconName::Search).small())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(t("native.frame.commands")),
        )
        .children(keys.map(|keys| Kbd::label(keys).outline()))
        .tooltip({
            let hint = shortcuts.hint(t("prefs.keys.cmd.palette"), "palette");
            move |window, cx| Tooltip::new(hint.clone()).build(window, cx)
        })
        .on_click(|_, window, cx| run("palette", window, cx))
}

/// Bouton d'une commande du registre, qui dit son raccourci.
pub(super) fn icon_button(
    id: &'static str,
    icon: IconName,
    label: &str,
    command: &'static str,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon)
        .tooltip(Shortcuts::now(cx).hint(t(label), command))
        .on_click(move |_, window, cx| run(command, window, cx))
}

/// Première rangée de la fenêtre, sous la barre de titre du système, qui garde le déplacement et
/// ses boutons. `tabs` : les onglets de projet ; `project` : celui à l'écran, dont les volets ont
/// leurs bascules.
pub fn title_bar(
    tabs: AnyElement,
    project: Option<&Entity<WorkspaceView>>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let size = window.viewport_size();
    let layout = project.map(|project| project.read(cx).layout().clone());
    let theme_icon = match cx.theme().is_dark() {
        true => IconName::Sun,
        false => IconName::Moon,
    };
    let left = h_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(brand(cx))
        .child(div().flex_1().min_w_0().h_full().child(tabs));
    // Sans largeur minimale : ses boutons ne sont jamais coupés, les onglets défilent à la place.
    let right = h_flex()
        .flex_1()
        .h_full()
        .justify_end()
        .gap_1()
        .child(bypass_switch(size.width < LABELS_FROM, cx))
        .children(layout.map(|layout| {
            h_flex()
                .gap_1()
                .child(rule(cx))
                .child(zone_toggles(&layout, cx))
                .child(views_menu(&layout))
        }))
        .child(rule(cx))
        .child(icon_button(
            "theme",
            theme_icon,
            "native.frame.toggleTheme",
            "theme.toggle",
            cx,
        ))
        .child(icon_button(
            "reglages",
            IconName::Settings,
            "native.settings.open",
            "app.preferences",
            cx,
        ));
    h_flex()
        .flex_none()
        .w_full()
        .h(Frame::of(size).title)
        .px_3()
        .gap_3()
        .bg(color(roles(cx).bar))
        .border_b_1()
        .border_color(cx.theme().border)
        .child(left)
        .child(command_field(size.width, cx))
        .child(right)
}

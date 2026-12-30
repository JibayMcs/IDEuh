//! Onglets de projet, dans la barre de titre : activer, fermer (croix ou clic du milieu),
//! réordonner par glisser-déposer, et « + » pour un onglet sur l'accueil. Au clavier, la tabulation y
//! mène, les flèches passent de l'un à l'autre et Entrée active. Chacun signale l'activité de son
//! projet, même quand un autre est à l'écran.

pub mod activity;
mod icons;

use std::collections::HashMap;
use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, BoxShadow, Context, Entity, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, Window, div, point, px,
};
use gpui_base::{Tab, Tabs};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex};
use ideuh_core::core::WorkspaceId;
use ideuh_core::graph_model::tab_status::GraphTabState;

use super::commands::{Shortcuts, run};
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::main_window::project_name;
use super::state_style;
use crate::app::AppState;
use crate::theme::{color, roles};

pub use icons::ProjectIcons;

/// Nom d'un onglet : le dossier du projet, ou l'accueil.
fn title(root: Option<&str>) -> SharedString {
    match root {
        Some(root) => project_name(Path::new(root)),
        None => t("native.home.tab"),
    }
}

/// Contour d'un onglet qui a le focus du clavier, dessiné dedans : rien ne bouge ni n'est coupé.
pub fn focus_ring(style: StyleRefinement, color: Hsla) -> StyleRefinement {
    style.shadow(vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }])
}

/// Onglet voisin de `active` parmi `count`, en boucle ; `None` s'il est seul.
fn neighbour(count: usize, active: usize, forward: bool) -> Option<usize> {
    let step = if forward { 1 } else { count.checked_sub(1)? };
    (count > 1).then(|| (active + step) % count)
}

/// Active le projet suivant, ou le précédent, dans l'ordre des onglets.
pub fn step(state: &Entity<AppState>, forward: bool, cx: &mut App) {
    state.update(cx, |state, cx| {
        let tabs = state.tabs();
        let active = tabs.tabs.iter().position(|tab| tab.label == tabs.active);
        let next = neighbour(tabs.tabs.len(), active.unwrap_or(0), forward);
        if let Some(id) = next.map(|index| tabs.tabs[index].label.clone()) {
            state.activate(id, cx);
        }
    });
}

/// Onglet en cours de déplacement ; son nom suit la souris.
#[derive(Clone)]
struct Dragged {
    from: usize,
    name: SharedString,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_3()
            .py_1()
            .text_sm()
            .font_family(theme.font_family.clone())
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(color(roles(cx).raised))
            .text_color(theme.foreground)
            .child(self.name.clone())
    }
}

/// Onglets de projet, puis « + ». `activity` : ce que signale chaque projet déjà affiché.
pub fn project_tabs(
    state: &Entity<AppState>,
    icons: &Entity<ProjectIcons>,
    activity: &HashMap<WorkspaceId, GraphTabState>,
    scroll: &ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let icons = icons.read(cx);
    let tabs = state.read(cx).tabs();
    let theme = roles(cx);
    let (text, soft) = (color(theme.text), color(theme.text_soft));
    let (hover, base, mark) = (color(theme.hover), color(theme.base), color(theme.focus));
    let items = tabs.tabs.iter().enumerate().map(|(index, tab)| {
        let root = tab.root.as_deref();
        let active = tab.label == tabs.active;
        let close = {
            let (state, id) = (state.clone(), tab.label.clone());
            move |cx: &mut App| {
                let id = id.clone();
                state.update(cx, |state, cx| state.close_tab(id, cx));
            }
        };
        let on_middle = close.clone();
        let (activating, id) = (state.clone(), tab.label.clone());
        let moving = state.clone();
        let name = title(root);
        let badge = match root {
            Some(root) => icons::badge(icons, root, &name),
            None => Icon::new(IconName::House).small().into_any_element(),
        };
        let status = activity.get(&tab.label).copied();
        let status = status.and_then(state_style::graph_tab);
        // Le dossier entier : deux projets peuvent porter le même nom.
        let place = root.map_or_else(|| name.clone(), |root| root.to_string().into());
        let hint = match status {
            Some(style) => t_with(
                "native.frame.tabState",
                &[("name", &place), ("state", &style.label())],
            ),
            None => place,
        };
        let dragged = Dragged {
            from: index,
            name: name.clone(),
        };
        Tab::new(("onglet-projet", index))
            .selected(active)
            .accessibility_label(hint.clone())
            .debug_selector(move || format!("onglet-projet-{index}"))
            .relative()
            .flex_none()
            .h_full()
            .max_w(px(220.))
            .pl_3()
            .pr_1()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .text_color(if active { text } else { soft })
            .focus_visible(move |style| focus_ring(style, mark))
            .when(!active, |tab| tab.hover(move |style| style.bg(hover)))
            .when(active, |tab| {
                let line = div().absolute().top_0().left_0().right_0();
                tab.bg(base).child(line.h(px(2.)).bg(mark))
            })
            .child(badge)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(active, |name| name.font_semibold())
                    .child(name),
            )
            .children(status.map(|style| style.mark(gpui_component::Size::XSmall, cx)))
            .child(
                Button::new(("fermer-onglet", index))
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip(t("native.tab.close"))
                    .on_click(move |_, _, cx| {
                        // Sans cela, le clic activerait aussi l'onglet qu'il ferme.
                        cx.stop_propagation();
                        close(cx);
                    }),
            )
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Middle, move |_, _, cx| on_middle(cx))
            .on_click(move |_, _, cx| {
                let id = id.clone();
                activating.update(cx, |state, cx| state.activate(id, cx));
            })
            .on_drag(dragged, |dragged, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| dragged.clone())
            })
            .drag_over::<Dragged>(move |style, _, _, _| style.bg(hover))
            .on_drop(move |dragged: &Dragged, _, cx| {
                moving.update(cx, |state, cx| state.move_tab(dragged.from, index, cx));
            })
    });
    let items: Vec<_> = items.collect();
    h_flex()
        .size_full()
        .min_w_0()
        .child(
            Tabs::new("onglets-projets")
                .flex()
                .items_center()
                .min_w_0()
                .h_full()
                .overflow_x_scroll()
                .track_scroll(scroll)
                .children(items),
        )
        .child(
            div().flex_none().pl_1().child(
                Button::new("nouvel-onglet")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip(Shortcuts::now(cx).hint(t("native.tab.new"), "tab.new"))
                    .on_click(|_, window, cx| run("tab.new", window, cx)),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_are_walked_in_a_loop() {
        assert_eq!(neighbour(3, 0, true), Some(1));
        assert_eq!(neighbour(3, 2, true), Some(0));
        assert_eq!(neighbour(3, 0, false), Some(2));
        assert_eq!(neighbour(1, 0, true), None);
        assert_eq!(neighbour(0, 0, false), None);
    }
}

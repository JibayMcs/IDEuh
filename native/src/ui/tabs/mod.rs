//! Barre des onglets de projet : activer, fermer (croix ou clic du milieu), réordonner par
//! glisser-déposer, et « + » pour un onglet sur l'accueil.

mod icons;

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Sizable, h_flex};
use ideuh_core::core::WorkspaceId;

use super::commands::{NewTab, OpenSettings};
use super::i18n::t;
use super::icons::IconName;
use super::main_window::project_name;
use super::titlebar;
use super::workspace::WorkspaceView;
use crate::app::AppState;

pub use icons::ProjectIcons;

/// Nom d'un onglet : le dossier du projet, ou l'accueil.
fn title(root: Option<&str>) -> SharedString {
    match root {
        Some(root) => project_name(Path::new(root)),
        None => t("native.home.tab"),
    }
}

/// `project` : le projet à l'écran, dont les panneaux ont leurs commandes à droite.
pub fn tab_bar(
    state: &Entity<AppState>,
    icons: &Entity<ProjectIcons>,
    project: Option<&Entity<WorkspaceView>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let icons = icons.read(cx);
    let tabs = state.read(cx).tabs();
    let ids: Vec<WorkspaceId> = tabs.tabs.iter().map(|tab| tab.label.clone()).collect();
    let active = ids.iter().position(|id| *id == tabs.active).unwrap_or(0);
    let items = tabs.tabs.iter().enumerate().map(|(index, tab)| {
        let root = tab.root.as_deref();
        let close = {
            let (state, id) = (state.clone(), tab.label.clone());
            move |cx: &mut App| {
                let id = id.clone();
                state.update(cx, |state, cx| state.close_tab(id, cx));
            }
        };
        let on_middle = close.clone();
        let name = title(root);
        let badge = root.map(|root| icons::badge(icons, root, &name));
        Tab::new()
            .label(name)
            .when_some(badge, |tab, badge| tab.prefix(h_flex().pl_2().child(badge)))
            .on_mouse_down(MouseButton::Middle, move |_, _, cx| on_middle(cx))
            .suffix(
                div().pr_1().child(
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
                ),
            )
    });
    let (activating, moving) = (state.clone(), state.clone());
    TabBar::new("onglets")
        .selected_index(active)
        .children(items)
        .on_click(move |index: &usize, _, cx| {
            if let Some(id) = ids.get(*index).cloned() {
                activating.update(cx, |state, cx| state.activate(id, cx));
            }
        })
        .on_reorder(move |from, to, _, cx| {
            moving.update(cx, |state, cx| state.move_tab(from, to, cx));
        })
        .suffix(
            h_flex()
                .px_1()
                .child(titlebar::controls(project, cx))
                .child(
                    Button::new("reglages")
                        .ghost()
                        .small()
                        .icon(IconName::Settings)
                        .tooltip(t("native.settings.open"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenSettings), cx)
                        }),
                )
                .child(
                    Button::new("nouvel-onglet")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .tooltip(t("native.tab.new"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewTab), cx)),
                ),
        )
}

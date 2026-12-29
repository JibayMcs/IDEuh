//! Fenêtre principale : la barre des onglets, et sous elle l'accueil ou le projet de l'onglet
//! actif.

use std::collections::HashMap;
use std::path::Path;

use gpui::{
    AnyView, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Sizable, WindowExt};
use ideuh_core::core::{CoreEvent, WorkspaceId};

use super::commands::{CloseTab, NewTab};
use super::home::HomeView;
use super::i18n::t;
use super::icons::IconName;
use super::workspace::WorkspaceView;
use crate::app::{AppState, CommandFailed, Status, host};

pub struct MainWindow {
    state: Entity<AppState>,
    home: Entity<HomeView>,
    /// Une vue par onglet de projet : elle garde son état quand un autre onglet est affiché.
    projects: HashMap<WorkspaceId, Entity<WorkspaceView>>,
    focus: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl MainWindow {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let handle = window.window_handle();
        state.update(cx, |state, _| state.set_window(handle));
        host::window_changed(true, window.is_window_active());
        let subscriptions = [
            cx.observe_window_activation(window, |_, window, _| {
                host::window_changed(true, window.is_window_active());
            }),
            cx.observe(&state, |this, state, cx| {
                // Onglets fermés : leurs vues partent avec eux.
                let state = state.read(cx);
                this.projects.retain(|id, _| state.workspace(id).is_some());
                cx.notify();
            }),
            cx.subscribe_in(&state, window, |_, _, event: &CoreEvent, window, cx| {
                if let CoreEvent::SettingsError(message) = event {
                    window.push_notification(Notification::error(message.clone()), cx);
                }
            }),
            cx.subscribe_in(
                &state,
                window,
                |_, _, failed: &CommandFailed, window, cx| {
                    window.push_notification(Notification::error(failed.0.clone()), cx);
                },
            ),
        ];
        // Les raccourcis globaux passent par l'élément qui a le focus : il en faut toujours un.
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            home: cx.new(|cx| HomeView::new(state.clone(), cx)),
            state,
            projects: HashMap::new(),
            focus,
            _subscriptions: subscriptions,
        }
    }

    /// Vue de l'onglet actif, créée à son premier affichage.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        let Some(workspace) = self.state.read(cx).active().cloned() else {
            return self.home.clone().into();
        };
        if *workspace.read(cx).status() == Status::Empty {
            return self.home.clone().into();
        }
        let id = workspace.read(cx).id().clone();
        self.projects
            .entry(id)
            .or_insert_with(|| cx.new(|cx| WorkspaceView::new(workspace, window, cx)))
            .clone()
            .into()
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.state.read(cx).tabs();
        let ids: Vec<WorkspaceId> = tabs.tabs.iter().map(|tab| tab.label.clone()).collect();
        let active = ids.iter().position(|id| *id == tabs.active).unwrap_or(0);
        TabBar::new("onglets")
            .selected_index(active)
            .children(
                tabs.tabs
                    .iter()
                    .map(|tab| Tab::new().label(title(tab.root.as_deref()))),
            )
            .on_click(cx.listener(move |this, index: &usize, _, cx| {
                if let Some(id) = ids.get(*index).cloned() {
                    this.state.update(cx, |state, cx| state.activate(id, cx));
                }
            }))
            .suffix(
                div()
                    .flex()
                    .child(
                        Button::new("nouvel-onglet")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .tooltip(t("tab.new"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewTab), cx);
                            }),
                    )
                    .child(
                        Button::new("fermer-onglet")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .tooltip(t("tab.close"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(CloseTab), cx);
                            }),
                    ),
            )
    }
}

/// Nom d'un onglet : le dossier du projet, ou l'accueil.
fn title(root: Option<&str>) -> SharedString {
    match root {
        Some(root) => project_name(Path::new(root)),
        None => t("home.tab"),
    }
}

pub(super) fn project_name(root: &Path) -> SharedString {
    match root.file_name() {
        Some(name) => name.to_string_lossy().into_owned().into(),
        None => root.to_string_lossy().into_owned().into(),
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.content(window, cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.tab_bar(cx))
            .child(div().flex_1().min_h_0().overflow_hidden().child(content))
    }
}

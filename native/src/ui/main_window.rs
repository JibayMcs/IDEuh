//! Fenêtre principale : la barre des onglets, et sous elle l'accueil ou le projet de l'onglet
//! actif.

use std::collections::HashMap;
use std::path::Path;

use gpui::{
    AnyView, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt};
use ideuh_core::core::{CoreEvent, WorkspaceId};

use super::home::HomeView;
use super::palette::tools::{self, Tools};
use super::tabs::tab_bar;
use super::workspace::WorkspaceView;
use crate::app::{AppState, CommandFailed, Status, host};

pub struct MainWindow {
    state: Entity<AppState>,
    home: Entity<HomeView>,
    /// L'accueil était à l'écran au dernier dessin.
    home_shown: bool,
    /// Une vue par onglet de projet : elle garde son état quand un autre onglet est affiché.
    projects: HashMap<WorkspaceId, Entity<WorkspaceView>>,
    /// Palette et recherche.
    tools: Entity<Tools>,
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
                if this.home_shown {
                    this.home.update(cx, |home, cx| home.reload(cx));
                }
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
        let tools = cx.new(|cx| Tools::new(state.clone(), focus.clone(), window, cx));
        cx.observe(&tools, |_, _, cx| cx.notify()).detach();
        Self {
            home: cx.new(|cx| HomeView::new(state.clone(), window, cx)),
            home_shown: false,
            tools,
            state,
            projects: HashMap::new(),
            focus,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn tools(&self) -> Entity<Tools> {
        self.tools.clone()
    }

    #[cfg(test)]
    pub fn project_view(&self, id: &WorkspaceId) -> Option<Entity<WorkspaceView>> {
        self.projects.get(id).cloned()
    }

    /// Vue de l'onglet actif, créée à son premier affichage.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        let project = self
            .state
            .read(cx)
            .active()
            .filter(|workspace| *workspace.read(cx).status() != Status::Empty)
            .cloned();
        // L'accueil relit les projets récents à chaque fois qu'il revient à l'écran.
        let home_shown = project.is_none();
        if home_shown && !self.home_shown {
            self.home.update(cx, |home, cx| home.reload(cx));
        }
        self.home_shown = home_shown;
        let Some(workspace) = project else {
            return self.home.clone().into();
        };
        let id = workspace.read(cx).id().clone();
        self.projects
            .entry(id)
            .or_insert_with(|| cx.new(|cx| WorkspaceView::new(workspace, window, cx)))
            .clone()
            .into()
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
        let project = (!self.home_shown)
            .then(|| self.projects.get(&self.state.read(cx).tabs().active))
            .flatten();
        let search = self.tools.read(cx).search_panel(cx);
        let root = tools::listen(div(), &self.tools, project);
        root.relative()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tab_bar(&self.state, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .children(search.map(|search| div().w(px(360.)).h_full().child(search)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .child(content),
                    ),
            )
            .child(self.tools.clone())
    }
}

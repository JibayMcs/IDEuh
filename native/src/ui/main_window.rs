//! Fenêtre principale : la barre des onglets, et sous elle l'accueil ou le projet de l'onglet
//! actif.

use std::collections::HashMap;
use std::path::Path;

use gpui::{
    AnyView, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt};
use ideuh_core::core::{CoreEvent, WorkspaceId};

use super::ask::{self, AskView};
use super::close;
use super::debug;
use super::home::HomeView;
use super::i18n::t_with;
use super::palette::tools::{self, Tools};
use super::settings::SettingsView;
use super::tabs::{ProjectIcons, tab_bar};
use super::workspace::WorkspaceView;
use crate::app::{AppState, AutoAccepted, CommandFailed, Status, host};
use crate::theme;

pub struct MainWindow {
    state: Entity<AppState>,
    home: Entity<HomeView>,
    icons: Entity<ProjectIcons>,
    /// L'accueil était à l'écran au dernier dessin.
    home_shown: bool,
    /// Une vue par onglet de projet : elle garde son état quand un autre onglet est affiché.
    projects: HashMap<WorkspaceId, Entity<WorkspaceView>>,
    /// Boîte des questions du cœur.
    ask: Entity<AskView>,
    /// Palette et recherche.
    tools: Entity<Tools>,
    /// Panneau des réglages, le temps qu'il est affiché.
    settings: Option<Entity<SettingsView>>,
    focus: FocusHandle,
    _subscriptions: [Subscription; 7],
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
            // Thème « system » : il suit celui du bureau.
            cx.observe_window_appearance(window, |this, window, cx| {
                let appearance = this.state.read(cx).core().settings.get().appearance;
                theme::apply(&appearance, window.appearance(), cx);
            }),
            cx.observe_in(&state, window, |this, state, window, cx| {
                this.sync_settings(state.read(cx).settings_open(), window, cx);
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
            cx.subscribe_in(
                &state,
                window,
                |_, _, event: &CoreEvent, window, cx| match event {
                    CoreEvent::SettingsError(message) => {
                        window.push_notification(Notification::error(message.clone()), cx);
                    }
                    // Ressources d'une vérification orpheline, gardées puis rendues.
                    CoreEvent::GatesOrphan { hold, held } => {
                        let values = [("unit", hold.unit.as_str())];
                        let note = if *held {
                            Notification::warning(t_with("native.gates.orphanHeld", &values))
                        } else {
                            Notification::info(t_with("native.gates.orphanReleased", &values))
                        };
                        window.push_notification(note, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&state, window, |_, _, auto: &AutoAccepted, window, cx| {
                if let Some(notice) = ask::auto_notice(&auto.0) {
                    window.push_notification(Notification::info(notice), cx);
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
        let icons = ProjectIcons::new(&state, cx);
        cx.observe(&icons, |_, _, cx| cx.notify()).detach();
        let appearance = state.read(cx).core().settings.get().appearance;
        theme::apply(&appearance, window.appearance(), cx);
        Self {
            settings: None,
            ask: cx.new(|cx| AskView::new(state.clone(), cx)),
            home: cx.new(|cx| HomeView::new(state.clone(), window, cx)),
            home_shown: false,
            icons,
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
    pub fn settings(&self) -> Option<Entity<SettingsView>> {
        self.settings.clone()
    }

    #[cfg(test)]
    pub fn icons(&self) -> Entity<ProjectIcons> {
        self.icons.clone()
    }

    #[cfg(test)]
    pub fn project_view(&self, id: &WorkspaceId) -> Option<Entity<WorkspaceView>> {
        self.projects.get(id).cloned()
    }

    /// Crée ou retire le panneau des réglages ; en se fermant, il enregistre ce qui est encore
    /// en cours de saisie.
    fn sync_settings(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open && self.settings.is_none() {
            let state = self.state.clone();
            let settings = cx.new(|cx| SettingsView::new(state, window, cx));
            settings.focus_handle(cx).focus(window, cx);
            self.settings = Some(settings);
        } else if !open && let Some(settings) = self.settings.take() {
            settings.update(cx, |settings, cx| settings.commit_all(window, cx));
            self.focus.focus(window, cx);
        }
    }

    /// Les réglages, sinon la vue de l'onglet actif, créée à son premier affichage.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        if let Some(settings) = &self.settings {
            // Au retour, l'accueil relira les projets récents.
            self.home_shown = false;
            return settings.clone().into();
        }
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
        // Réglages affichés : le projet est caché, ses commandes et sa recherche avec lui.
        let settings_shown = self.settings.is_some();
        let project = (!self.home_shown && !settings_shown)
            .then(|| self.projects.get(&self.state.read(cx).tabs().active))
            .flatten();
        let search = (!settings_shown)
            .then(|| self.tools.read(cx).search_panel(cx))
            .flatten();
        let root = tools::listen(div(), &self.tools, project);
        let root = match project {
            Some(project) => debug::listen(root, project.read(cx).debug(), cx),
            None => root,
        };
        root.relative()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tab_bar(&self.state, &self.icons, cx))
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
            .child(self.ask.clone())
            // En dernier, donc par-dessus tout : la fermeture refusée attend un choix.
            .children(close::overlay(&self.state, cx))
    }
}

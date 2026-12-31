//! Fenêtre principale : la barre de titre, et sous elle l'accueil, ou la barre d'activité et le
//! projet de l'onglet actif ; la barre d'état en bas.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{Local, TimeDelta};
use gpui::{
    AnyView, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, ScrollHandle, SharedString, Styled, Subscription, Window, div,
};
use gpui_component::button::Button;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt};
use ideuh_core::core::{CoreEvent, WorkspaceId, executor};
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::orchestrator::activity;
use ideuh_core::power::{self, Countdown, Interrupted};
use ideuh_core::sysmon::NodeUsage;

use super::activity_bar::activity_bar;
use super::ask::{self, AskView};
use super::close;
use super::commands::{CheckUpdate, NextProject, PreviousProject, ShowPluginSettings, ZoomCenter};
use super::debug;
use super::home::HomeView;
use super::i18n::{t, t_with};
use super::motion;
use super::palette::tools::{self, Tools};
use super::settings::SettingsView;
use super::status::system::ShowNode;
use super::statusbar::StatusBar;
use super::style::Frame;
use super::tabs::{self, ProjectIcons, project_tabs};
use super::titlebar::title_bar;
use super::workspace::{View, WorkspaceView};
use crate::app::{AppState, AutoAccepted, CommandFailed, Status, host};
use crate::theme;

/// Identifiant fixe : une seule extinction annoncée à la fois.
struct PowerOffNotice;

/// Extinction annoncée : l'avertissement reste affiché, avec son bouton d'annulation.
fn power_off_notice(countdown: &Countdown) -> Notification {
    let at = Local::now() + TimeDelta::from_std(countdown.delay).unwrap_or_default();
    let at = at.format("%H:%M:%S").to_string();
    let mut message = t_with(
        "native.powerOff.message",
        &[("graph", countdown.graph.as_str()), ("at", at.as_str())],
    )
    .to_string();
    for what in &countdown.interrupts {
        let what = match what {
            Interrupted::Conversation => t("native.powerOff.conversation"),
            Interrupted::Planning => t("native.powerOff.planning"),
            Interrupted::Verification => t("native.powerOff.verification"),
        };
        message = format!("{message} {what}");
    }
    Notification::warning(message)
        .title(t("native.powerOff.title"))
        .id::<PowerOffNotice>()
        .autohide(false)
        .action(|_, _, _| {
            Button::new("annuler-extinction")
                .label(t("native.powerOff.cancel"))
                .on_click(|_, _, _| power::cancel())
        })
}

pub struct MainWindow {
    state: Entity<AppState>,
    home: Entity<HomeView>,
    icons: Entity<ProjectIcons>,
    /// L'accueil était à l'écran au dernier dessin.
    home_shown: bool,
    /// Une vue par onglet de projet : elle garde son état quand un autre onglet est affiché.
    projects: HashMap<WorkspaceId, Entity<WorkspaceView>>,
    /// Ce que signale l'onglet de chacun.
    activity: HashMap<WorkspaceId, GraphTabState>,
    /// Onglets restaurés jamais affichés, dont les décisions en attente ont été cherchées.
    looked_at: HashSet<WorkspaceId>,
    /// Défilement des onglets de projet, et celui qui a été amené à l'écran en dernier.
    tabs_scroll: ScrollHandle,
    tab_revealed: Option<WorkspaceId>,
    /// Boîte des questions du cœur.
    ask: Entity<AskView>,
    /// Palette.
    tools: Entity<Tools>,
    /// Panneau des réglages, le temps qu'il est affiché.
    settings: Option<Entity<SettingsView>>,
    /// Élément qui avait le focus à leur ouverture, à qui le rendre.
    before_settings: Option<FocusHandle>,
    focus: FocusHandle,
    /// Barre d'état, en bas.
    status: Entity<StatusBar>,
    _subscriptions: [Subscription; 8],
}

impl MainWindow {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let handle = window.window_handle();
        state.update(cx, |state, _| state.set_window(handle));
        host::window_changed(true, window.is_window_active());
        motion::window_changed(handle.window_id(), window.is_window_active(), cx);
        let status = cx.new(|cx| StatusBar::new(state.clone(), cx));
        let subscriptions = [
            cx.subscribe_in(&status, window, |this, _, node: &ShowNode, window, cx| {
                this.show_node(&node.0, window, cx)
            }),
            cx.observe_window_activation(window, |_, window, cx| {
                host::window_changed(true, window.is_window_active());
                motion::window_changed(
                    window.window_handle().window_id(),
                    window.is_window_active(),
                    cx,
                );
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
                // Un onglet restauré n'a pas de projet ouvert avant son premier affichage.
                let tabs = &state.tabs().tabs;
                let open = |id: &WorkspaceId| tabs.iter().any(|tab| tab.label == *id);
                this.activity.retain(|id, _| open(id));
                this.looked_at.retain(open);
                this.look_at_restored(cx);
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
                    // Reste affichée jusqu'à l'annulation ou la fermeture par l'utilisateur.
                    CoreEvent::PowerOff(Some(countdown)) => {
                        window.push_notification(power_off_notice(countdown), cx);
                    }
                    CoreEvent::PowerOff(None) => {
                        window.remove_notification::<PowerOffNotice>(cx);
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
        let mut this = Self {
            settings: None,
            before_settings: None,
            activity: HashMap::new(),
            looked_at: HashSet::new(),
            tabs_scroll: ScrollHandle::new(),
            tab_revealed: None,
            ask: cx.new(|cx| AskView::new(state.clone(), cx)),
            home: cx.new(|cx| HomeView::new(state.clone(), window, cx)),
            home_shown: false,
            icons,
            tools,
            state,
            projects: HashMap::new(),
            status,
            focus,
            _subscriptions: subscriptions,
        };
        this.look_at_restored(cx);
        this
    }

    /// Cherche une fois si un onglet restauré, pas encore affiché, attend une décision : son projet
    /// n'est pas ouvert, et rien d'autre ne le dirait. Sa base est seulement lue : ses graphes ne
    /// changent pas d'état. Affiché, sa vue prend le relais.
    fn look_at_restored(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let core = state.core().clone();
        let restored = state.tabs().tabs.iter().filter_map(|tab| {
            let unseen = state.workspace(&tab.label).is_none();
            Some((tab.label.clone(), tab.root.clone().filter(|_| unseen)?))
        });
        for (id, root) in restored.collect::<Vec<_>>() {
            if !self.looked_at.insert(id.clone()) {
                continue;
            }
            let core = core.clone();
            let reading =
                executor::spawn(async move { activity::awaits_decision(&core, &root).await });
            cx.spawn(async move |this, cx| {
                // Illisible : l'ouverture du projet dira pourquoi.
                if !matches!(reading.await, Ok(Ok(true))) {
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    if !this.projects.contains_key(&id) {
                        this.activity.insert(id, GraphTabState::Decision);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    #[cfg(test)]
    pub fn signal(&self, id: &WorkspaceId) -> Option<GraphTabState> {
        self.activity.get(id).copied()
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
    pub fn status(&self) -> Entity<StatusBar> {
        self.status.clone()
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
            self.before_settings = window.focused(cx);
            let state = self.state.clone();
            let settings = cx.new(|cx| SettingsView::new(state, window, cx));
            settings.focus_handle(cx).focus(window, cx);
            self.settings = Some(settings);
        } else if !open && let Some(settings) = self.settings.take() {
            settings.update(cx, |settings, cx| settings.commit_all(window, cx));
            // Disparu entre-temps (autre onglet) : `Tools` rend alors le focus à la fenêtre.
            let previous = self.before_settings.take();
            previous.unwrap_or(self.focus.clone()).focus(window, cx);
        }
    }

    /// Montre le nœud choisi dans le badge : son graphe, ou l'onglet de son projet s'il est autre.
    fn show_node(&mut self, node: &NodeUsage, window: &mut Window, cx: &mut Context<Self>) {
        let root = Path::new(&node.root);
        let state = self.state.read(cx);
        let here = state
            .active()
            .and_then(|workspace| workspace.read(cx).root());
        if here != Some(root) {
            let tab = state.tabs().tabs.iter().find(|tab| {
                let tab = tab.root.as_deref();
                tab.is_some_and(|tab| Path::new(tab) == root)
            });
            if let Some(id) = tab.map(|tab| tab.label.clone()) {
                self.state.update(cx, |state, cx| state.activate(id, cx));
            }
            return;
        }
        let Some(project) = self.projects.get(&state.tabs().active) else {
            return;
        };
        let center = project.read(cx).center().clone();
        // Le graphe s'ouvre au centre, que l'utilisateur a pu masquer.
        project.update(cx, |project, cx| project.show(View::Editor, window, cx));
        self.state
            .update(cx, |state, cx| state.show_settings(false, cx));
        center.update(cx, |center, cx| {
            center.open(node.graph_id, window, cx);
            if let Some(graph) = center.active() {
                let id = node.node_id.clone();
                graph.update(cx, |graph, cx| graph.select(vec![id], cx));
            }
        });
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
        if let Some(project) = self.projects.get(&id) {
            return project.clone().into();
        }
        let project = cx.new(|cx| WorkspaceView::new(workspace, window, cx));
        self.follow_activity(&id, &project, cx);
        self.projects.insert(id, project.clone());
        project.into()
    }

    /// Tient à jour ce que l'onglet du projet signale, qu'il soit à l'écran ou non.
    fn follow_activity(
        &self,
        id: &WorkspaceId,
        project: &Entity<WorkspaceView>,
        cx: &mut Context<Self>,
    ) {
        let (tasks, conversations) = {
            let project = project.read(cx);
            (project.tasks().clone(), project.conversations().clone())
        };
        let follow = |this: &mut Self, id: &WorkspaceId, cx: &mut Context<Self>| {
            let Some(project) = this.projects.get(id) else {
                return;
            };
            let state = tabs::activity::of(project.read(cx), cx);
            if this.activity.insert(id.clone(), state) != Some(state) {
                cx.notify();
            }
        };
        let id = id.clone();
        cx.observe(&tasks, {
            let id = id.clone();
            move |this, _, cx| follow(this, &id, cx)
        })
        .detach();
        cx.observe(&conversations, move |this, _, cx| follow(this, &id, cx))
            .detach();
    }

    /// Amène l'onglet actif à l'écran quand il change, s'il était caché par le défilement.
    fn reveal_tab(&mut self, cx: &Context<Self>) {
        let tabs = self.state.read(cx).tabs();
        if self.tab_revealed.as_ref() == Some(&tabs.active) {
            return;
        }
        let index = tabs.tabs.iter().position(|tab| tab.label == tabs.active);
        if let Some(index) = index {
            self.tabs_scroll.scroll_to_item(index);
            self.tab_revealed = Some(tabs.active.clone());
        }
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
        self.reveal_tab(cx);
        // Réglages affichés : le projet est caché, ses commandes avec lui.
        let settings_shown = self.settings.is_some();
        let project = (!self.home_shown && !settings_shown)
            .then(|| self.projects.get(&self.state.read(cx).tabs().active))
            .flatten();
        let status = self.status.clone();
        let root = tools::listen(div(), &self.tools, project, cx)
            .on_action(move |_: &CheckUpdate, _, cx| {
                status.update(cx, |status, cx| status.check_update(cx))
            })
            .on_action(cx.listener(|this, _: &ShowPluginSettings, window, cx| {
                this.state
                    .update(cx, |state, cx| state.show_settings(true, cx));
                this.sync_settings(true, window, cx);
                if let Some(settings) = this.settings.clone() {
                    settings.update(cx, |settings, cx| settings.show_claude_plugin(window, cx));
                }
            }));
        let root = match project {
            Some(project) => {
                let project = project.read(cx);
                let layout = project.layout().clone();
                debug::listen(root, project.debug(), cx).on_action(
                    move |_: &ZoomCenter, window, cx| {
                        layout.update(cx, |layout, cx| layout.toggle_center_zoom(window, cx))
                    },
                )
            }
            None => root,
        };
        // Seul, un onglet n'a pas de voisin : les raccourcis restent libres.
        let root = match self.state.read(cx).tabs().tabs.len() {
            0 | 1 => root,
            _ => {
                let (next, previous) = (self.state.clone(), self.state.clone());
                root.on_action(move |_: &NextProject, _, cx| tabs::step(&next, true, cx))
                    .on_action(move |_: &PreviousProject, _, cx| tabs::step(&previous, false, cx))
            }
        };
        let tabs = project_tabs(
            &self.state,
            &self.icons,
            &self.activity,
            &self.tabs_scroll,
            cx,
        );
        self.status
            .update(cx, |status, cx| status.follow(project, cx));
        let frame = Frame::of(window.viewport_size());
        root.relative()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(title_bar(tabs.into_any_element(), project, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .children(project.map(|project| activity_bar(project, frame, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .child(content),
                    ),
            )
            .child(self.status.clone())
            .child(self.tools.clone())
            .child(self.ask.clone())
            // En dernier, donc par-dessus tout : la fermeture refusée attend un choix.
            .children(close::overlay(&self.state, cx))
    }
}

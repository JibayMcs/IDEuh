//! Panneau Tâches d'un projet : les graphes (état, avancement, coût), la file d'intégration de
//! chaque dépôt, et les tâches parallèles créées à la main.
//!
//! [`state::Lists`] dit quoi montrer, sans affichage ; les lignes sont dans [`rows`], les actions
//! dans [`actions`]. Tout se relit au fil des événements du projet.

mod actions;
mod confirm;
pub(super) mod form;
mod rows;
pub mod state;

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    SharedString, Subscription, Task, Window,
};
use gpui_component::WindowExt;
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::integration::{MergeStep, run_list};
use ideuh_core::orchestrator::store::graph_list;
use ideuh_core::platform::Slash;
use ideuh_core::tasks::{Step, TaskStep, task_list};

pub use self::confirm::{confirm, confirm_as, confirm_then};
use self::form::Form;
use self::state::Lists;
use super::graph::flatten;
use super::graph::tabs::CenterTabs;
use super::i18n::{t, t_count, t_with};
use super::terminal::TerminalsPanel;
use crate::app::{self, Status, Workspace};

/// Attente avant de relire : un graphe qui tourne s'annonce souvent plusieurs fois de suite.
const RELOAD_DELAY: Duration = Duration::from_millis(200);

/// Parties du panneau qui se replient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Graphs,
    Tasks,
    /// Tâches d'un graphe, dépliées sous sa ligne.
    Graph(i64),
}

pub struct TasksView {
    workspace: Entity<Workspace>,
    center: Entity<CenterTabs>,
    terminals: Entity<TerminalsPanel>,
    lists: Lists,
    /// Les listes ont été lues au moins une fois.
    loaded: bool,
    error: Option<SharedString>,
    /// Lecture en cours ; `true` : à relancer à son arrivée.
    reading: Option<bool>,
    timer: Option<Task<()>>,
    /// Sections dont l'état n'est pas celui par défaut (un graphe est replié, le reste déplié).
    toggled: HashSet<Section>,
    /// Tâches en cours de suppression, de vérification ou de mise en file.
    busy: HashSet<String>,
    /// Création d'une tâche, quand elle est ouverte.
    form: Option<Entity<Form>>,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl TasksView {
    pub fn new(
        workspace: Entity<Workspace>,
        center: Entity<CenterTabs>,
        terminals: Entity<TerminalsPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = app::state(cx);
        let subscriptions = [
            cx.observe(&workspace, |this, _, cx| {
                if !this.loaded && this.reading.is_none() {
                    this.reload(cx);
                }
                // Le bail décide des actions proposées.
                cx.notify();
            }),
            // Seulement les événements de ce projet : la portée est déjà respectée.
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &CoreEvent, window, cx| {
                    if let CoreEvent::Project { event, .. } = event {
                        this.received(event, window, cx);
                    }
                },
            ),
            // Langue, affichage des coûts.
            cx.subscribe(&state, |_, _, event: &CoreEvent, cx| {
                if matches!(event, CoreEvent::SettingsChanged(_)) {
                    cx.notify();
                }
            }),
        ];
        // Planification en cours : le bouton « Orchestrer » le montre.
        let planner = center.read(cx).planner().clone();
        cx.observe(&planner, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            workspace,
            center,
            terminals,
            lists: Lists::default(),
            loaded: false,
            error: None,
            reading: None,
            timer: None,
            toggled: HashSet::new(),
            busy: HashSet::new(),
            form: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    pub fn lists(&self) -> &Lists {
        &self.lists
    }

    /// Cœur et racine du projet ; `None` tant qu'il n'est pas prêt.
    fn project(&self, cx: &App) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        let root = workspace.root().filter(|_| ready)?.slash();
        Some((workspace.core().clone(), root))
    }

    fn read_only(&self, cx: &App) -> bool {
        self.workspace.read(cx).driven_elsewhere().is_some()
    }

    fn received(&mut self, event: &ProjectEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ProjectEvent::GraphChanged { .. }
            | ProjectEvent::GraphOpen { .. }
            | ProjectEvent::TasksQueue => self.schedule_reload(cx),
            // Session reprise en main puis fermée : le nœud reprend, ou pourquoi il ne peut pas.
            ProjectEvent::GraphTakenBack { error, .. } => {
                let note = match error {
                    Some(error) => Notification::error(error.clone()),
                    None => Notification::info(t("orchestrator.node.takenBack")),
                };
                window.push_notification(note, cx);
                self.schedule_reload(cx);
            }
            ProjectEvent::FsChanged(change) if change.tasks || change.git => {
                self.schedule_reload(cx);
            }
            ProjectEvent::TasksGate { task_id, gate } => {
                match gate {
                    Some(gate) => {
                        self.lists.gates.insert(task_id.clone(), gate.clone());
                    }
                    None => {
                        self.lists.gates.remove(task_id);
                        self.schedule_reload(cx);
                    }
                }
                cx.notify();
            }
            ProjectEvent::TasksStep(step) => self.stepped(step, window, cx),
            ProjectEvent::RunMerge(step) => self.merged(step, window, cx),
            _ => {}
        }
    }

    /// Étape d'une tâche : ce que la version Tauri annonce aussi.
    fn stepped(&mut self, step: &TaskStep, window: &mut Window, cx: &mut Context<Self>) {
        let title = ("title", step.title.as_str());
        let count = |key: &str, count: usize| {
            t_count(key, i64::try_from(count).unwrap_or(i64::MAX), &[title])
        };
        let note = match &step.step {
            Step::ReviewStarted => {
                self.lists.reviewing.insert(step.task_id.clone());
                None
            }
            Step::ReviewEnded => {
                self.lists.reviewing.remove(&step.task_id);
                None
            }
            Step::Verified { count: gates } => {
                Some(Notification::success(count("tasks.verify.passed", *gates)))
            }
            Step::VerifyFailed { gates } => Some(Notification::warning(t_with(
                "tasks.verify.failed",
                &[title, ("gates", &gates.join(", "))],
            ))),
            Step::RepairSent {
                gates,
                attempt,
                max,
            } => Some(Notification::info(t_with(
                "tasks.verify.repairSent",
                &[
                    title,
                    ("gates", &gates.join(", ")),
                    ("attempt", &attempt.to_string()),
                    ("max", &max.to_string()),
                ],
            ))),
            Step::NeedsHuman { max } => Some(Notification::warning(t_with(
                "tasks.verify.needsHuman",
                &[title, ("max", &max.to_string())],
            ))),
            Step::Approved { count: points } => Some(Notification::success(count(
                "tasks.review.approved",
                *points,
            ))),
            Step::ReviewRepairSent { count: points } => Some(Notification::info(count(
                "tasks.review.repairSent",
                *points,
            ))),
            Step::ReviewChanges { count: points } => Some(Notification::warning(count(
                "tasks.review.changes",
                *points,
            ))),
            Step::Failed { message } => Some(Notification::error(message.clone())),
        };
        if let Some(note) = note {
            window.push_notification(note, cx);
        }
        self.schedule_reload(cx);
        cx.notify();
    }

    /// Fusion d'un run, demandée d'ici ou par Claude.
    fn merged(&mut self, step: &MergeStep, window: &mut Window, cx: &mut Context<Self>) {
        match step {
            MergeStep::Started { tasks, .. } => {
                // Leur dossier va disparaître : les terminaux qui y sont ouverts se ferment.
                let sessions: Vec<String> = tasks
                    .iter()
                    .filter_map(|id| Some(self.lists.task(id)?.session_id.clone()))
                    .collect();
                self.close_sessions(&sessions, window, cx);
            }
            MergeStep::Merged { message } => {
                window.push_notification(Notification::success(message.clone()), cx);
            }
            MergeStep::Conflicts { message } => {
                let note = Notification::warning(message.clone()).autohide(false);
                window.push_notification(note, cx);
            }
            MergeStep::Failed { message } => {
                window.push_notification(Notification::error(message.clone()), cx);
            }
            MergeStep::Declined => {}
        }
        self.schedule_reload(cx);
    }

    fn close_sessions(&self, sessions: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.terminals.update(cx, |terminals, cx| {
            for session in sessions {
                terminals.close_session(session, window, cx);
            }
        });
    }

    fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELOAD_DELAY).await;
            let _ = this.update(cx, |this, cx| this.reload(cx));
        }));
    }

    /// Relit graphes, tâches et runs. Une seule lecture à la fois : l'état Git de chaque worktree
    /// en fait partie.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.reading {
            *again = true;
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.reading = Some(false);
        let reading = executor::spawn(async move {
            let graphs = graph_list(&core, &root).await?;
            let tasks = task_list(&core, &root).await?;
            let runs = run_list(&core, &root).await?;
            Ok((graphs, tasks, runs))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                let again = this.reading.take() == Some(true);
                this.loaded = true;
                match result {
                    Ok((graphs, tasks, runs)) => {
                        this.lists.graphs = graphs;
                        this.lists.tasks = tasks;
                        this.lists.runs = runs;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                if again {
                    this.reload(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn is_open(&self, section: Section) -> bool {
        let toggled = self.toggled.contains(&section);
        toggled == matches!(section, Section::Graph(_))
    }

    fn toggle(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.toggled.remove(&section) {
            self.toggled.insert(section);
        }
        cx.notify();
    }

    /// Montre la création d'une tâche, là où elle en était si elle est déjà ouverte.
    pub fn new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.form {
            Some(form) => form.update(cx, |form, cx| form.focus_title(window, cx)),
            None => self.toggle_form(window, cx),
        }
    }

    /// Ouvre ou referme la création d'une tâche.
    pub fn toggle_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = match self.form.take() {
            Some(_) => None,
            None => {
                let form = cx.new(|cx| Form::new(&self.workspace, window, cx));
                cx.subscribe_in(&form, window, Self::form_done).detach();
                form.update(cx, |form, cx| form.focus_title(window, cx));
                Some(form)
            }
        };
        cx.notify();
    }
}

impl EventEmitter<PanelEvent> for TasksView {}

impl Focusable for TasksView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for TasksView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.tasks"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for TasksView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.tasks")
    }
}

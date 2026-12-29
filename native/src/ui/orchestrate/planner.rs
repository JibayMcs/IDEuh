//! Le Planner d'un projet, mené par le cœur : un seul travail à la fois, un nouveau graphe ou un
//! brouillon à revoir. La boîte « Orchestrer » et les graphes ouverts suivent le même.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, Context, Entity, EventEmitter, Task};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, ProjectEvent, WorkspaceId, executor};
use ideuh_core::error::Result;
use ideuh_core::orchestrator::Planned as Graph;
use ideuh_core::orchestrator::planner::{
    PlanRequest, cancel_planning, graph_plan, graph_replan, stop_planning,
};
use ideuh_core::platform::Slash;
use ideuh_core::tabs;

use crate::app::{Status, Workspace};
use crate::ui::i18n::t;

const TICK: Duration = Duration::from_secs(1);
/// Attente au plus de la fin du Planner quand son onglet ou l'application se ferme.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Le Planner a rendu ce graphe.
#[derive(Debug, Clone, Copy)]
pub struct Planned {
    pub id: i64,
    /// Nouveau, et non un brouillon revu.
    pub created: bool,
}

impl EventEmitter<Planned> for Planner {}

/// Arrête le Planner avant la fermeture de son onglet ou de l'application ; retiré avec lui.
struct StopOnClose {
    core: Core,
    hook: u64,
}

impl StopOnClose {
    fn new(core: Core, owner: WorkspaceId, root: String) -> Self {
        // L'onglet a déjà quitté la liste quand son crochet tourne : l'arrêt ne passe pas par le
        // contrôle d'accès du cœur.
        let hook = core.projects.before_close(owner, move || {
            if !stop_planning(Path::new(&root), STOP_TIMEOUT) {
                eprintln!("[ideuh] le Planner ne s'est pas arrêté à temps");
            }
        });
        Self { core, hook }
    }
}

impl Drop for StopOnClose {
    fn drop(&mut self) {
        self.core.projects.forget_before_close(self.hook);
    }
}

struct Running {
    /// Projet pour lequel il travaille.
    root: String,
    /// Brouillon à revoir ; `None` pour un nouveau graphe.
    graph: Option<i64>,
    since: Instant,
    cancelling: bool,
    /// Fait avancer la durée affichée.
    _tick: Task<()>,
}

pub struct Planner {
    workspace: Entity<Workspace>,
    window: AnyWindowHandle,
    running: Option<Running>,
}

/// Cœur et racine d'un projet ; `None` tant qu'il n'est pas prêt.
pub(super) fn project(workspace: &Entity<Workspace>, cx: &App) -> Option<(Core, String)> {
    let workspace = workspace.read(cx);
    let ready = *workspace.status() == Status::Ready;
    let root = workspace.root().filter(|_| ready)?.slash();
    Some((workspace.core().clone(), root))
}

/// Un graphe a été créé ou revu sans que le cœur l'annonce : les vues du projet le relisent.
pub(super) fn announce(core: &Core, root: &str, id: i64) {
    let changed = ProjectEvent::GraphChanged { graph_id: id };
    tabs::emit_project(core, Path::new(root), changed);
}

impl Planner {
    pub fn new(workspace: Entity<Workspace>, window: AnyWindowHandle) -> Self {
        Self {
            workspace,
            window,
            running: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Ce brouillon est en train d'être revu.
    pub fn replanning(&self, graph: i64) -> bool {
        let running = self.running.as_ref();
        running.is_some_and(|running| running.graph == Some(graph))
    }

    pub fn cancelling(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.cancelling)
    }

    /// Secondes depuis le début du travail en cours.
    pub fn elapsed(&self) -> Option<u64> {
        let running = self.running.as_ref()?;
        Some(running.since.elapsed().as_secs())
    }

    /// Planifie un nouveau graphe.
    pub fn plan(&mut self, request: PlanRequest, cx: &mut Context<Self>) {
        self.start(None, cx, move |core, root| graph_plan(core, root, request));
    }

    /// Fait revoir un brouillon d'après des remarques.
    pub fn replan(&mut self, graph: i64, feedback: String, cx: &mut Context<Self>) {
        self.start(Some(graph), cx, move |core, root| {
            graph_replan(core, root, graph, feedback)
        });
    }

    fn start<F: Future<Output = Result<Graph>> + Send + 'static>(
        &mut self,
        graph: Option<i64>,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Core, &str) -> F,
    ) {
        if self.busy() {
            return;
        }
        let Some((core, root)) = project(&self.workspace, cx) else {
            self.show(Notification::warning(t("native.graph.notReady")), cx);
            return;
        };
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let ticked = this.update(cx, |this, cx| {
                    // Demandée avant que l'assistant ne soit lancé, l'annulation n'a rien arrêté.
                    if this.cancelling() {
                        this.stop();
                    }
                    cx.notify();
                });
                if ticked.is_err() {
                    return;
                }
            }
        });
        self.running = Some(Running {
            root: root.clone(),
            graph,
            since: Instant::now(),
            cancelling: false,
            _tick: tick,
        });
        cx.notify();
        // Appelé d'ici : le travail compte dès maintenant pour qui voudrait fermer.
        let work = work(&core, &root);
        let owner = self.workspace.read(cx).id().clone();
        let stop = StopOnClose::new(core.clone(), owner, root.clone());
        let planning = executor::spawn(async move {
            // Gardé jusqu'à la fin du travail, même si cette vue disparaît avant.
            let _stop = stop;
            work.await
        });
        cx.spawn(async move |this, cx| {
            let result = planning.await;
            let _ = this.update(cx, |this, cx| {
                let cancelled = this.cancelling();
                this.running = None;
                match result {
                    Ok(Ok(planned)) => {
                        let id = planned.graph.id;
                        announce(&core, &root, id);
                        let created = graph.is_none();
                        cx.emit(Planned { id, created });
                    }
                    Ok(Err(error)) if cancelled || error.is_cancelled() => {}
                    Ok(Err(error)) => this.show(Notification::error(error.to_string()), cx),
                    Err(error) => this.show(Notification::error(error.to_string()), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Arrête le travail en cours ; il se termine peu après.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &mut self.running {
            running.cancelling = true;
            self.stop();
            cx.notify();
        }
    }

    fn stop(&self) {
        if let Some(running) = &self.running {
            cancel_planning(Path::new(&running.root));
        }
    }

    fn show(&self, note: Notification, cx: &mut Context<Self>) {
        let window = self.window;
        cx.defer(move |cx| {
            // Fenêtre déjà fermée : plus personne à prévenir.
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        });
    }
}

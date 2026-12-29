//! Actions sur l'exécution d'un nœud, demandées par son panneau. Elles sont menées par la vue du
//! graphe : le panneau peut être fermé, détaché ou remis dans le graphe avant leur fin.

use gpui::{AnyWindowHandle, Context};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::orchestrator::takeover::graph_node_takeover;
use ideuh_core::scheduler::{self, NodeAction, interact, pause_point};
use ideuh_core::tasks::{Autonomy, TaskInfo, task_list};

use super::{GraphView, flatten};
use crate::app::terminals::TerminalRequest;
use crate::ui::i18n::t;
use crate::ui::node::Draft;

/// Tâche d'un nœud, avec son worktree et sa session.
pub(in crate::ui) async fn find_task(core: &Core, root: &str, id: &str) -> Result<TaskInfo> {
    let tasks = task_list(core, root).await?;
    let task = tasks.into_iter().find(|task| task.id == id);
    task.ok_or_else(|| Error::msg(t("native.node.sessionMissing").to_string()))
}

impl GraphView {
    /// Une action sur ce nœud est en route.
    pub(super) fn working(&self, node: &str) -> bool {
        self.working.iter().any(|busy| busy == node)
    }

    /// Attend un travail du cœur sur un nœud ; son échec est montré dans `from`, la fenêtre d'où
    /// il vient, ou dans celle du projet si elle a été fermée. Le graphe se relit par
    /// `graph:changed`.
    fn work<T: Send + 'static>(
        &mut self,
        node: String,
        from: AnyWindowHandle,
        work: impl Future<Output = Result<T>> + Send + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        self.working.push(node.clone());
        cx.notify();
        let work = executor::spawn(work);
        // Onglet fermé entre-temps : la vue vit jusqu'à la fin de l'action.
        let view = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = flatten(work.await);
            view.update(cx, |this, cx| {
                if let Some(index) = this.working.iter().position(|busy| *busy == node) {
                    this.working.remove(index);
                }
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(error) => this.show_error(from, error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_error(&self, from: AnyWindowHandle, error: String, cx: &mut Context<Self>) {
        let main = self.window;
        cx.defer(move |cx| {
            for window in [from, main] {
                let note = Notification::error(error.clone());
                let shown = window.update(cx, |_, window, cx| window.push_notification(note, cx));
                if shown.is_ok() {
                    return;
                }
            }
        });
    }

    pub(in crate::ui) fn decide(
        &mut self,
        node: String,
        action: NodeAction,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, id) = (self.id, node.clone());
        let work =
            async move { scheduler::graph_node_action(&core, &root, graph, id, action).await };
        self.work(node, from, work, cx, |_, (), _| {});
    }

    pub(in crate::ui) fn stop_node(
        &mut self,
        node: String,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, id) = (self.id, node.clone());
        let work = async move { scheduler::graph_node_stop(&core, &root, graph, id).await };
        self.work(node, from, work, cx, |_, _, _| {});
    }

    pub(in crate::ui) fn pause_after(
        &mut self,
        node: String,
        enabled: bool,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, id) = (self.id, node.clone());
        let work = async move {
            pause_point::graph_node_pause_after(&core, &root, graph, id, enabled).await
        };
        self.work(node, from, work, cx, |_, _, _| {});
    }

    /// Demande de correction, ou consigne seule à l'agent. Partie, sa consigne quitte la saisie.
    pub(in crate::ui) fn send(
        &mut self,
        node: String,
        instruct: bool,
        request: interact::FixRequest,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, id) = (self.id, node.clone());
        let work = async move {
            if instruct {
                let text = request.instruction;
                return interact::graph_node_instruct(&core, &root, graph, id, text).await;
            }
            interact::graph_node_fix(&core, &root, graph, id, request)
                .await
                .map(drop)
        };
        let sent = node.clone();
        self.work(node, from, work, cx, move |this, (), cx| {
            this.instruction_sent(&sent, cx);
        });
    }

    /// Vide la consigne du nœud là où elle est maintenant : panneau, fenêtre à part, ou en chemin
    /// de l'un à l'autre.
    fn instruction_sent(&mut self, node: &str, cx: &mut Context<Self>) {
        if let Some(draft) = self.moving.as_mut().filter(|draft| draft.node() == node) {
            draft.forget_instruction();
        }
        for panel in [self.panel.clone(), self.detached_panel(cx)] {
            if let Some(panel) = panel.filter(|panel| panel.read(cx).node_id() == node) {
                panel.update(cx, |panel, cx| panel.instruction_sent(cx));
            }
        }
    }

    /// Ouvre la session de l'agent dans un terminal.
    pub(in crate::ui) fn open_session(
        &mut self,
        node: String,
        task: String,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = async move { find_task(&core, &root, &task).await };
        self.work(node, from, work, cx, move |this, task, cx| {
            this.show_task(task, from, cx);
        });
    }

    fn show_task(&mut self, task: TaskInfo, from: AnyWindowHandle, cx: &mut Context<Self>) {
        let request = TerminalRequest::Task {
            id: task.id,
            cwd: task.cwd,
            title: task.title.into(),
            session: task.session_id,
            bypass: task.autonomy == Autonomy::Bypass,
        };
        self.workspace.update(cx, |_, cx| cx.emit(request));
        // Le terminal est dans la fenêtre du projet : elle passe devant celle du nœud.
        if from != self.window {
            self.raise(cx);
        }
    }

    /// Arrête le tour de l'agent et ouvre sa session ; à sa fermeture, le nœud reprend.
    pub(in crate::ui) fn take_over(
        &mut self,
        node: String,
        task: String,
        from: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, id) = (self.id, node.clone());
        let work = async move {
            // La tâche d'abord : introuvable, l'agent n'est pas arrêté pour rien.
            let task = find_task(&core, &root, &task).await?;
            let session = graph_node_takeover(&core, &root, graph, id).await?;
            Ok((session, task))
        };
        let taken = node.clone();
        self.work(node, from, work, cx, move |this, (session, task), cx| {
            this.taken_over(taken, Some(session), cx);
            this.show_task(task, from, cx);
        });
    }

    /// Saisie laissée par le panneau précédent de ce nœud, pour celui qui le remplace.
    pub(in crate::ui) fn take_draft(&mut self, node: &str) -> Option<Draft> {
        self.moving.take_if(|draft| draft.node() == node)
    }
}

//! Actions du panneau, menées par le cœur hors du fil principal. Leur échec est une notification.

use std::time::Duration;

use gpui::{ClipboardItem, Context, Entity, Window};
use gpui_component::WindowExt;
use gpui_component::button::ButtonVariant;
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::error::Result;
use ideuh_core::integration::{run_cancel, run_resume, task_dequeue, task_enqueue};
use ideuh_core::orchestrator::store::{graph_create, graph_delete};
use ideuh_core::reviewer::ReviewOptions;
use ideuh_core::tasks::{
    TaskInfo, VerifyOptions, task_merge, task_remove, task_review, task_verify,
};

use super::TasksView;
use super::confirm::{confirm, confirm_as};
use super::form::{Form, FormEvent};
use super::state::Lists;
use crate::ui::graph::flatten;
use crate::ui::graph::tabs::open_graph;
use crate::ui::i18n::{t, t_with};

/// Le temps que les terminaux d'une tâche se terminent avant de retirer leur dossier.
const CLOSING: Duration = Duration::from_millis(300);

impl TasksView {
    /// Attend un travail du cœur, puis relit les listes ; son échec est montré.
    fn run<T: Send + 'static>(
        &mut self,
        task: Option<String>,
        work: impl Future<Output = Result<T>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy.extend(task.clone());
        cx.notify();
        let work = executor::spawn(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(work.await);
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(task) = task {
                    this.busy.remove(&task);
                }
                match result {
                    Ok(value) => done(this, value, window, cx),
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Graphes
    // -----------------------------------------------------------------------

    pub(super) fn open_graph(&mut self, id: i64, cx: &mut Context<Self>) {
        open_graph(&self.workspace, id, cx);
    }

    /// Graphe vide, ouvert aussitôt pour y ajouter des nœuds.
    pub(super) fn new_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = async move { graph_create(&core, &root, String::new(), String::new()).await };
        self.run(None, work, window, cx, |this, planned, window, cx| {
            this.center.update(cx, |center, cx| {
                center.open_editing(planned.graph.id, window, cx);
            });
        });
    }

    /// Supprime un graphe après confirmation ; `cleanup` : avec les worktrees de ses tâches.
    pub(super) fn delete_graph(
        &mut self,
        id: i64,
        cleanup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(graph) = self.lists.graphs.iter().find(|g| g.id == id) else {
            return;
        };
        let title = graph.title.clone();
        let values = [("title", title.as_str())];
        let question = if cleanup {
            t_with("orchestrator.deleteCleanupConfirm", &values)
        } else {
            t_with("orchestrator.deleteConfirm", &values)
        };
        let accept = t("common.actions.delete");
        let view = cx.weak_entity();
        confirm(
            question,
            accept,
            view,
            window,
            cx,
            move |this, window, cx| {
                let Some((core, root)) = this.project(cx) else {
                    return;
                };
                if cleanup {
                    let tasks = this.lists.tasks_of(id);
                    let sessions: Vec<String> = tasks.map(|t| t.session_id.clone()).collect();
                    this.close_sessions(&sessions, window, cx);
                }
                let title = title.clone();
                let work = async move { graph_delete(&core, &root, id, Some(cleanup)).await };
                this.run(None, work, window, cx, move |this, (), window, cx| {
                    this.center
                        .update(cx, |center, cx| center.close_graph(id, window, cx));
                    let note = t_with("orchestrator.deleted", &[("title", &title)]);
                    window.push_notification(Notification::success(note), cx);
                });
            },
        );
    }

    // -----------------------------------------------------------------------
    // Tâches
    // -----------------------------------------------------------------------

    /// La tâche, si l'on peut y toucher ; sinon, pourquoi.
    fn free_task(
        &self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&TaskInfo> {
        let task = self.lists.task(id)?;
        if Lists::is_busy(task) {
            let note = t_with("tasks.graphBusy", &[("title", &task.title)]);
            window.push_notification(Notification::warning(note), cx);
            return None;
        }
        Some(task)
    }

    /// Ouvre la session de l'agent dans un terminal, dans le worktree de la tâche.
    pub(super) fn open_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let terminals = self.terminals.clone();
        if let Some(task) = self.free_task(id, window, cx) {
            terminals.update(cx, |panel, cx| panel.open_task(task, window, cx));
        }
    }

    pub(super) fn verify(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (id, options) = (
            id.to_string(),
            VerifyOptions {
                auto: false,
                repair: false,
            },
        );
        let busy = Some(id.clone());
        // Le résultat est annoncé par `TasksStep`.
        let work = async move { task_verify(&core, &root, id, options).await };
        self.run(busy, work, window, cx, |_, (), _, _| {});
    }

    pub(super) fn review_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (id, options) = (
            id.to_string(),
            ReviewOptions {
                auto: false,
                repair: false,
            },
        );
        let busy = Some(id.clone());
        let work = async move { task_review(&core, &root, id, options).await };
        self.run(busy, work, window, cx, |_, (), _, _| {});
    }

    /// Met la tâche dans la file d'intégration, ou l'en retire.
    pub(super) fn queue(
        &mut self,
        id: &str,
        enqueue: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let id = id.to_string();
        let busy = Some(id.clone());
        let work = async move {
            if enqueue {
                task_enqueue(&core, &root, id).await
            } else {
                task_dequeue(&core, &root, id).await
            }
        };
        self.run(busy, work, window, cx, |_, (), _, _| {});
    }

    /// Fusionne la tâche directement dans la branche courante du projet, après confirmation.
    pub(super) fn merge_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.free_task(id, window, cx) else {
            return;
        };
        let (id, title, branch, repo) = (
            task.id.clone(),
            task.title.clone(),
            task.branch.clone(),
            task.repo.clone(),
        );
        let Some((_, root)) = self.project(cx) else {
            return;
        };
        let finding = async move {
            let find = move || {
                let found = ideuh_core::repos::discover(std::path::Path::new(&root));
                found.into_iter().find(|r| r.id == repo)?.branch
            };
            Ok(executor::spawn_blocking(find).await.ok().flatten())
        };
        self.run(None, finding, window, cx, move |_, target, window, cx| {
            let target = target.unwrap_or_else(|| "HEAD".into());
            let question = t_with(
                "tasks.merge.confirm",
                &[("title", &title), ("branch", &branch), ("target", &target)],
            );
            let (accept, view) = (t("tasks.actions.merge"), cx.weak_entity());
            // Une fusion ne perd rien de ce qui est déjà là : bouton ordinaire, pas rouge.
            confirm_as(
                ButtonVariant::Primary,
                question,
                accept,
                view,
                window,
                cx,
                move |this, window, cx| {
                    let Some((core, root)) = this.project(cx) else {
                        return;
                    };
                    let (busy, id) = (Some(id.clone()), id.clone());
                    let work = async move { task_merge(&core, &root, id).await };
                    this.run(busy, work, window, cx, |_, summary, window, cx| {
                        let note = t_with("tasks.merge.done", &[("summary", &summary)]);
                        window.push_notification(Notification::success(note), cx);
                    });
                },
            );
        });
    }

    /// Supprime la tâche après confirmation, en disant ce qui serait perdu.
    pub(super) fn remove_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.free_task(id, window, cx) else {
            return;
        };
        let force = task.unmerged;
        let question = if force {
            t_with(
                "tasks.remove.confirmUnmerged",
                &[
                    ("title", &task.title),
                    ("commits", &task.ahead.to_string()),
                    ("files", &task.uncommitted.to_string()),
                ],
            )
        } else {
            let values = [("title", task.title.as_str()), ("branch", &task.branch)];
            t_with("tasks.remove.confirm", &values)
        };
        let (id, session) = (task.id.clone(), task.session_id.clone());
        let accept = t("common.actions.delete");
        let view = cx.weak_entity();
        confirm(
            question,
            accept,
            view,
            window,
            cx,
            move |this, window, cx| {
                let Some((core, root)) = this.project(cx) else {
                    return;
                };
                this.close_sessions(std::slice::from_ref(&session), window, cx);
                let (busy, id) = (Some(id.clone()), id.clone());
                let closing = cx.background_executor().timer(CLOSING);
                let work = async move {
                    closing.await;
                    task_remove(&core, &root, id, force).await
                };
                this.run(busy, work, window, cx, |_, (), _, _| {});
            },
        );
    }

    pub(super) fn copy(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    // -----------------------------------------------------------------------
    // Runs et création
    // -----------------------------------------------------------------------

    /// Arrête la file d'intégration en cours, ou la reprend.
    pub(super) fn drive_run(&mut self, resume: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = async move {
            if resume {
                return run_resume(&core, &root).await;
            }
            let cancel = move || run_cancel(&core, &root);
            match executor::spawn_blocking(cancel).await {
                Ok(result) => result,
                Err(error) => Err(ideuh_core::error::Error::msg(error.to_string())),
            }
        };
        self.run(None, work, window, cx, |_, (), _, _| {});
    }

    /// Tâche créée : sa session s'ouvre, l'agent reçoit sa consigne.
    pub(super) fn form_done(
        &mut self,
        _: &Entity<Form>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.form = None;
        if let FormEvent::Created(created) = event {
            for note in &created.notes {
                window.push_notification(Notification::info(note.clone()), cx);
            }
            self.terminals
                .update(cx, |panel, cx| panel.open_task(&created.task, window, cx));
            self.reload(cx);
        }
        cx.notify();
    }
}

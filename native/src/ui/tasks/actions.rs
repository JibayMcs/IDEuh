//! Actions du panneau, menées par le cœur hors du fil principal. Leur échec est une notification.

use std::path::Path;
use std::time::Duration;

use gpui::{App, ClipboardItem, Context, Entity, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::button::ButtonVariant;
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::error::Result;
use ideuh_core::git::current_branch;
use ideuh_core::git_model::messages::GitOp;
use ideuh_core::git_model::queue::Failure;
use ideuh_core::handoff::{self, Activity};
use ideuh_core::integration::{run_cancel, run_resume, task_dequeue, task_enqueue};
use ideuh_core::orchestrator::store::{graph_create, graph_delete};
use ideuh_core::repos::RepoRef;
use ideuh_core::reviewer::ReviewOptions;
use ideuh_core::tasks::{
    TaskInfo, VerifyOptions, task_ask_integration, task_merge, task_remove, task_request_repair,
    task_retry, task_review, task_send_review, task_verify,
};

use super::confirm::{confirm, confirm_as};
use super::form::{Form, FormEvent};
use super::state::{Action, Detail, Lists};
use super::{ShowChanges, TasksView};
use crate::ui::graph::flatten;
use crate::ui::graph::tabs::open_graph;
use crate::ui::i18n::{lang, t, t_with};

/// Le temps que les terminaux d'une tâche se terminent avant de retirer leur dossier.
const CLOSING: Duration = Duration::from_millis(300);

/// Ce qu'il faut d'une tâche pour la fusionner : la liste peut être relue pendant la question.
pub(super) struct Mergeable {
    id: String,
    title: String,
    branch: String,
    worktree: String,
    session: String,
    /// Une vérification réussie, à jour du worktree (sinon la question le dit).
    verified: bool,
}

impl Mergeable {
    pub(super) fn of(task: &TaskInfo) -> Self {
        Self {
            id: task.id.clone(),
            title: task.title.clone(),
            branch: task.branch.clone(),
            worktree: task.worktree.clone(),
            session: task.session_id.clone(),
            verified: task
                .verification
                .as_ref()
                .is_some_and(|v| v.passed && v.current),
        }
    }
}

/// Question posée avant de fusionner une tâche.
pub(super) fn merge_question(
    task: &Mergeable,
    target: &str,
    working: bool,
    unsaved: Option<String>,
) -> SharedString {
    let key = if working {
        "tasks.merge.confirmWorking"
    } else {
        "tasks.merge.confirm"
    };
    let values = [
        ("title", task.title.as_str()),
        ("branch", &task.branch),
        ("target", target),
    ];
    let text = t_with(key, &values);
    // Fusion directe possible sans vérification : la question le dit, l'action reste permise.
    let text: SharedString = if task.verified {
        text
    } else {
        format!("{text}\n\n{}", t("tasks.merge.unverified")).into()
    };
    match unsaved {
        Some(warning) => format!("{text}\n\n{warning}").into(),
        None => text,
    }
}

impl TasksView {
    /// Attend un travail du cœur, puis relit les listes ; son échec est montré, pas son arrêt à la
    /// demande de l'utilisateur.
    pub(super) fn run<T: Send + 'static>(
        &mut self,
        task: Option<String>,
        work: impl Future<Output = Result<T>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy.extend(task.clone());
        cx.notify();
        let work = executor::spawn(async move {
            match work.await {
                Err(error) if error.is_cancelled() => Ok(None),
                result => result.map(Some),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(work.await);
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(task) = task {
                    this.busy.remove(&task);
                }
                match result {
                    Ok(Some(value)) => done(this, value, window, cx),
                    Ok(None) => {}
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
                    let tasks = this.lists.tasks_of(id).map(|t| t.id.clone());
                    let tasks: Vec<String> = tasks.collect();
                    this.close_views(&tasks, window, cx);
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

    /// Ouvre la session de l'agent dans un terminal, dans le worktree de la tâche, que les vues Git
    /// suivent alors ([`TasksView::session_shown`]). Si l'agent d'un graphe y travaille, la tâche
    /// est seulement suivie.
    pub(super) fn open_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.lists.task(id).is_some_and(Lists::is_busy) {
            self.track(Some(id.to_string()), cx);
        }
        let terminals = self.terminals.clone();
        if let Some(task) = self.free_task(id, window, cx) {
            terminals.update(cx, |panel, cx| panel.open_task(task, window, cx));
        }
    }

    /// Terminal dans le worktree de la tâche.
    pub(super) fn open_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = self.lists.task(id) {
            let (cwd, title) = (task.cwd.clone(), task.title.clone().into());
            self.terminals.update(cx, |panel, cx| {
                panel.open_worktree(&cwd, title, window, cx);
            });
        }
    }

    /// Les vues Git portent sur le worktree de la tâche, et leur panneau est montré.
    pub(super) fn follow(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.git.update(cx, |git, cx| git.focus_task(Some(id), cx)) {
            self.unfollowed = None;
            cx.emit(ShowChanges);
            return;
        }
        let busy = self.git.read(cx).busy();
        if let Some(text) = busy.and_then(|op| Failure::Busy(op).message(lang())) {
            window.push_notification(Notification::warning(text), cx);
        }
    }

    pub(super) fn act(
        &mut self,
        id: &str,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Verify => self.verify(id, window, cx),
            Action::Retry => self.retry(id, window, cx),
            Action::Review => self.review_task(id, window, cx),
            Action::Repair | Action::SendReview | Action::AskIntegration => {
                self.tell_agent(id, action, window, cx);
            }
            Action::Enqueue => self.queue(id, true, window, cx),
            Action::Dequeue => self.queue(id, false, window, cx),
            Action::Merge => self.merge_task(id, window, cx),
        }
    }

    /// Transmet à l'agent un rapport préparé par le cœur, puis ouvre sa session : le message l'y
    /// attend si elle était fermée.
    fn tell_agent(
        &mut self,
        id: &str,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        if self.free_task(id, window, cx).is_none() {
            return;
        }
        let id = id.to_string();
        let (busy, task) = (Some(id.clone()), id.clone());
        let work = async move {
            match action {
                Action::SendReview => task_send_review(&core, &root, task).await,
                Action::AskIntegration => task_ask_integration(&core, &root, task).await,
                _ => task_request_repair(&core, &root, task).await,
            }
        };
        self.run(busy, work, window, cx, move |this, (), window, cx| {
            this.open_session(&id, window, cx);
        });
    }

    /// Tentatives remises à zéro, puis nouvelle vérification ; en cas d'échec, le rapport part à
    /// l'agent.
    fn retry(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.show_detail(id, Detail::Checks, cx);
        let id = id.to_string();
        let options = VerifyOptions {
            auto: false,
            repair: true,
        };
        let busy = Some(id.clone());
        let work = async move {
            task_retry(&core, &root, id.clone()).await?;
            task_verify(&core, &root, id, options).await
        };
        self.run(busy, work, window, cx, |_, (), _, _| {});
    }

    pub(super) fn verify(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.show_detail(id, Detail::Checks, cx);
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
        self.show_detail(id, Detail::Review, cx);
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

    /// L'agent de la tâche est en plein tour, dans un terminal d'IDEuh.
    pub(super) fn is_working(&self, session: &str, cx: &App) -> bool {
        let sessions = handoff::open_sessions(self.workspace.read(cx).core());
        sessions.get(session) == Some(&Some(Activity::Working))
    }

    /// Fusionne la tâche directement dans la branche courante du projet, après confirmation. La
    /// question dit si l'agent travaille encore, et les fichiers pas enregistrés.
    pub(super) fn merge_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.free_task(id, window, cx) else {
            return;
        };
        let (task, repo) = (Mergeable::of(task), task.repo.clone());
        let Some((_, root)) = self.project(cx) else {
            return;
        };
        let finding = async move {
            let find = move || {
                let found = ideuh_core::repos::discover(std::path::Path::new(&root));
                found.into_iter().find(|r| r.id == repo)
            };
            Ok(executor::spawn_blocking(find).await.ok().flatten())
        };
        self.run(None, finding, window, cx, move |this, repo, window, cx| {
            this.ask_merge(task, repo, window, cx);
        });
    }

    fn ask_merge(
        &mut self,
        task: Mergeable,
        repo: Option<RepoRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dir, branch) = repo.map(|repo| (repo.dir, repo.branch)).unzip();
        let branch = branch.flatten();
        let target = branch.clone().unwrap_or_else(|| "HEAD".into());
        let working = self.is_working(&task.session, cx);
        // Ceux du projet, que la fusion change sur le disque, et ceux de la tâche, qu'elle ne
        // prendrait pas.
        let dirs = dir.as_deref().into_iter().chain([task.worktree.as_str()]);
        let unsaved = self.git.read(cx).unsaved_warning_in(dirs.collect(), cx);
        // Sans rien à craindre, une fusion ne perd rien de ce qui est déjà là : bouton ordinaire.
        let variant = if working || unsaved.is_some() {
            ButtonVariant::Danger
        } else {
            ButtonVariant::Primary
        };
        let question = merge_question(&task, &target, working, unsaved);
        let (accept, view) = (t("tasks.actions.merge"), cx.weak_entity());
        confirm_as(
            variant,
            question,
            accept,
            view,
            window,
            cx,
            move |this, window, cx| {
                // La branche du dépôt a changé pendant la question : rien ne se fusionne.
                if let Some(dir) = &dir
                    && current_branch(Path::new(dir)) != branch
                {
                    let note = Notification::warning(t("native.git.branchChanged"));
                    window.push_notification(note, cx);
                    return;
                }
                // L'agent s'est remis au travail pendant la question : elle ne le disait pas.
                if !working && this.is_working(&task.session, cx) {
                    let (view, id) = (cx.weak_entity(), task.id.clone());
                    // Une fois cette boîte fermée.
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |this, cx| this.merge_task(&id, window, cx));
                    });
                    return;
                }
                this.merge(&task, dir.clone(), window, cx);
            },
        );
    }

    /// Mène la fusion dans la file Git du projet : ni commit ni pull ne passe en même temps.
    /// `dir` : dépôt où fusionner.
    fn merge(
        &mut self,
        task: &Mergeable,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, root)) = self.project(cx) else {
            return;
        };
        let op = GitOp::Merge {
            name: task.branch.clone(),
        };
        let id = task.id.clone();
        // Dépôt introuvable : c'est le cœur qui le dit.
        let dir = dir.unwrap_or_else(|| root.clone());
        let merging = self.git.update(cx, |git, cx| {
            let held = git.hold_in(Some(dir), op.clone(), window, cx)?;
            let id = id.clone();
            let work = move |core, _| async move { task_merge(&core, &root, id).await };
            Some(git.run_held(held, op, work, window, cx))
        });
        let Some(merging) = merging else {
            return;
        };
        self.busy.insert(id.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let summary = merging.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy.remove(&id);
                if let Some(summary) = summary {
                    let note = t_with("tasks.merge.done", &[("summary", &summary)]);
                    window.push_notification(Notification::success(note), cx);
                }
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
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
        let id = task.id.clone();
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
                this.close_views(std::slice::from_ref(&id), window, cx);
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

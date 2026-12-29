//! Opérations sur les branches, les tags et les commits, communes à l'historique et au menu des
//! branches. Celles qui créent un commit ou perdent quelque chose sont confirmées.

use gpui::{Context, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::git_cli::{
    git_branch_create, git_branch_delete, git_branch_rename, git_branch_unmerged, git_checkout,
    git_cherry_pick, git_merge, git_revert, git_tag_create, git_tag_delete, git_tag_push,
};
use ideuh_core::git_model::messages::GitOp;

use super::{GitProject, Question};
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};

/// Ce que [`GitProject::perform`] attend d'une commande qui n'écrit rien.
const SILENT: String = String::new();

impl GitProject {
    /// Bascule sur une branche ; `remote` : branche distante, suivie par une branche locale.
    pub fn checkout(
        &mut self,
        name: String,
        remote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.warned(window, cx, move |git, window, cx| {
            let name = name.clone();
            let op = GitOp::Checkout {
                name: name.clone(),
                remote,
            };
            let work = move |core, dir: String| async move {
                git_checkout(&core, &dir, name, remote).await?;
                Ok(SILENT)
            };
            git.perform(op, work, window, cx);
        });
    }

    /// Crée une branche depuis `start` (la branche courante sinon), et bascule dessus si demandé.
    pub fn create_branch(
        &mut self,
        name: String,
        start: Option<String>,
        checkout: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Sans autre départ que la branche courante, aucun fichier ne change.
        let moves = checkout && start.is_some();
        let create = move |git: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let (name, start) = (name.clone(), start.clone());
            let op = GitOp::CreateBranch { name: name.clone() };
            let work = move |core, dir: String| async move {
                git_branch_create(&core, &dir, name, start, checkout).await?;
                Ok(SILENT)
            };
            git.perform(op, work, window, cx);
        };
        if moves {
            self.warned(window, cx, create);
        } else {
            create(self, window, cx);
        }
    }

    pub fn rename_branch(
        &mut self,
        old: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = GitOp::RenameBranch { name: name.clone() };
        let work = move |core, dir: String| async move {
            git_branch_rename(&core, &dir, old, name).await?;
            Ok(SILENT)
        };
        self.perform(op, work, window, cx);
    }

    /// Supprime une branche locale, après confirmation. Si Git refuse (commits non fusionnés),
    /// propose de forcer.
    pub fn delete_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        Question::new(
            t("git.branch.deleteTitle"),
            t_with("git.branch.deleteMessage", &[("name", &name)]),
            t("common.actions.delete"),
        )
        .ask(window, cx, move |window, cx| {
            git.update(cx, |git, cx| git.try_delete(name.clone(), window, cx));
        });
    }

    fn try_delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let op = GitOp::DeleteBranch { name: name.clone() };
        let branch = name.clone();
        let work = move |core, dir: String| async move {
            git_branch_delete(&core, &dir, branch, false).await
        };
        let deleting = self.attempt(op.clone(), work, window, cx);
        let (core, dir) = (self.core(cx), self.dir.clone().unwrap_or_default());
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = deleting.await else {
                return;
            };
            let error = match result {
                Ok(()) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.finished(&op, Some(""), window, cx);
                    });
                    return;
                }
                Err(error) => error,
            };
            // Forcer n'est proposé que si Git refuse parce que des commits ne sont pas fusionnés.
            let check = name.clone();
            let unmerged =
                executor::spawn(async move { git_branch_unmerged(&core, &dir, check).await });
            let unmerged = flatten(unmerged.await).unwrap_or(false);
            let _ = this.update_in(cx, |_, window, cx| {
                if !unmerged {
                    window.push_notification(Notification::error(error), cx);
                    return;
                }
                let git = cx.entity();
                let text = format!("{error}\n\n{}", t("git.branch.unmergedWarning"));
                Question::new(
                    t("git.branch.unmergedTitle"),
                    text.into(),
                    t("git.branch.deleteAnyway"),
                )
                .ask(window, cx, move |window, cx| {
                    let name = name.clone();
                    let work = move |core, dir: String| async move {
                        git_branch_delete(&core, &dir, name, true).await?;
                        Ok(SILENT)
                    };
                    git.update(cx, |git, cx| git.perform(op.clone(), work, window, cx));
                });
            });
        })
        .detach();
    }

    /// Fusionne une branche dans la branche courante, après confirmation.
    pub fn merge(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let into = self.status.branch.clone().unwrap_or_default();
        let text = t_with("git.merge.message", &[("name", &name), ("into", &into)]);
        let text = match self.unsaved_warning(cx) {
            Some(warning) => format!("{text}\n\n{warning}").into(),
            None => text,
        };
        let git = cx.entity();
        Question::new(t("git.merge.title"), text, t("git.merge.ok"))
            .harmless()
            .ask(window, cx, move |window, cx| {
                let op = GitOp::Merge { name: name.clone() };
                let name = name.clone();
                let work =
                    move |core, dir: String| async move { git_merge(&core, &dir, name).await };
                git.update(cx, |git, cx| git.perform(op, work, window, cx));
            });
    }

    /// Crée un commit qui annule le commit `id`, après confirmation.
    pub fn revert(
        &mut self,
        id: String,
        summary: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = cx.entity();
        Question::new(
            t("git.revert.title"),
            t_with("git.revert.message", &[("summary", summary)]),
            t("git.revert.ok"),
        )
        .harmless()
        .ask(window, cx, move |window, cx| {
            let id = id.clone();
            let work = move |core, dir: String| async move { git_revert(&core, &dir, id).await };
            git.update(cx, |git, cx| git.perform(GitOp::Revert, work, window, cx));
        });
    }

    /// Applique le commit `id` sur la branche courante, après confirmation.
    pub fn cherry_pick(
        &mut self,
        id: String,
        summary: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let branch = self.status.branch.as_deref().unwrap_or("HEAD");
        let values = [("summary", summary), ("branch", branch)];
        let git = cx.entity();
        Question::new(
            t("git.cherryPick.title"),
            t_with("git.cherryPick.message", &values),
            t("git.cherryPick.ok"),
        )
        .harmless()
        .ask(window, cx, move |window, cx| {
            let id = id.clone();
            let work =
                move |core, dir: String| async move { git_cherry_pick(&core, &dir, id).await };
            git.update(cx, |git, cx| {
                git.perform(GitOp::CherryPick, work, window, cx)
            });
        });
    }

    /// Crée un tag sur le commit `id`.
    pub fn create_tag(
        &mut self,
        name: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = GitOp::CreateTag { name: name.clone() };
        let work = move |core, dir: String| async move {
            git_tag_create(&core, &dir, name, id, String::new()).await?;
            Ok(SILENT)
        };
        self.perform(op, work, window, cx);
    }

    /// Supprime un tag local, après confirmation.
    pub fn delete_tag(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        Question::new(
            t("git.tag.title"),
            t_with("git.tag.deleteConfirm", &[("name", &name)]),
            t("common.actions.delete"),
        )
        .ask(window, cx, move |window, cx| {
            let op = GitOp::DeleteTag { name: name.clone() };
            let name = name.clone();
            let work = move |core, dir: String| async move {
                git_tag_delete(&core, &dir, name).await?;
                Ok(SILENT)
            };
            git.update(cx, |git, cx| git.perform(op, work, window, cx));
        });
    }

    pub fn push_tag(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let op = GitOp::PushTag { name: name.clone() };
        let work = move |core, dir: String| async move {
            git_tag_push(&core, &dir, name).await?;
            Ok(SILENT)
        };
        self.perform(op, work, window, cx);
    }
}

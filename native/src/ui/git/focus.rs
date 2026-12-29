//! Tâche suivie : le panneau des modifications, l'historique et les branches portent sur son
//! worktree au lieu du dépôt affiché, jusqu'au retour au projet. Équivalent de `focusTask`
//! (`src/lib/tasks.ts`). Les tâches sont données par leur panneau, qui les relit.

use std::path::Path;

use gpui::{App, Context, Entity, IntoElement, ParentElement, Styled, div};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use ideuh_core::repos::RepoRef;
use ideuh_core::tasks::TaskInfo;

use super::GitProject;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Worktree d'une tâche.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskTree {
    pub task: String,
    pub title: String,
    pub branch: String,
    /// `id` : dépôt du projet dont vient le worktree ; `dir` : le worktree.
    pub tree: RepoRef,
}

impl TaskTree {
    /// `None` : le worktree n'existe plus, il n'y a rien à suivre.
    pub fn of(task: &TaskInfo) -> Option<Self> {
        task.exists.then(|| Self {
            task: task.id.clone(),
            title: task.title.clone(),
            branch: task.branch.clone(),
            tree: RepoRef {
                id: task.repo.clone(),
                dir: task.worktree.clone(),
                branch: Some(task.branch.clone()),
            },
        })
    }
}

impl GitProject {
    /// Tâche suivie.
    pub fn focused(&self) -> Option<&TaskTree> {
        let id = self.focus.as_ref()?;
        self.trees.iter().find(|tree| tree.task == *id)
    }

    /// Tâche dont c'est la branche dans le dépôt affiché : elle est extraite dans son worktree, on
    /// la suit au lieu de basculer dessus.
    pub fn task_of_branch(&self, branch: &str) -> Option<&TaskTree> {
        let same = |tree: &&TaskTree| {
            tree.branch == branch && Some(tree.tree.id.as_str()) == self.active()
        };
        self.trees.iter().find(same)
    }

    /// Tâches du projet. Celle qui était suivie n'existe plus : retour au projet.
    pub fn set_tasks(&mut self, trees: Vec<TaskTree>, cx: &mut Context<Self>) {
        if self.trees == trees {
            return;
        }
        self.trees = trees;
        if self.focus.is_some() && self.focused().is_none() {
            self.focus = None;
            self.look_elsewhere(cx);
        }
        cx.notify();
    }

    /// Suit une tâche, ou revient au projet (`None`). Refusé (faux) pendant une opération, qui
    /// porte sur le dossier affiché, et pour une tâche inconnue.
    pub fn focus_task(&mut self, task: Option<&str>, cx: &mut Context<Self>) -> bool {
        if self.focus.as_deref() == task {
            return true;
        }
        let known = task.is_none_or(|id| self.trees.iter().any(|tree| tree.task == id));
        if !known || self.busy().is_some() {
            return false;
        }
        self.focus = task.map(String::from);
        self.look_elsewhere(cx);
        true
    }

    /// Affiche le dépôt ou le worktree qui contient ce fichier ; faux s'il n'y en a pas, ou pendant
    /// une opération.
    pub fn show_repo_of(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let Some(repo) = self.repo_of(path).cloned() else {
            return false;
        };
        let tree = self.trees.iter().find(|tree| tree.tree.dir == repo.dir);
        if let Some(task) = tree.map(|tree| tree.task.clone()) {
            return self.focus_task(Some(&task), cx);
        }
        self.select(&repo.id, cx);
        self.focus.is_none() && self.active() == Some(&repo.id)
    }

    /// Oublie l'état affiché, celui d'un autre dossier comme celui des lectures en cours, et lit
    /// le bon.
    pub(super) fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        let status = std::mem::take(&mut self.status);
        if let Some(dir) = self.dir.take() {
            self.left = Some((dir, status));
        }
        self.error = None;
        self.loaded = false;
        self.applied = self.ticket;
        self.read_now(cx).detach();
        cx.notify();
    }
}

/// Bandeau de la tâche suivie, avec le retour au projet.
pub(super) fn banner(project: &Entity<GitProject>, cx: &App) -> Option<impl IntoElement + use<>> {
    let git = project.read(cx);
    let focused = git.focused()?;
    let text = t_with(
        "tasks.focus.banner",
        &[("title", &focused.title), ("branch", &focused.branch)],
    );
    let theme = cx.theme();
    let project = project.clone();
    Some(
        h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .text_xs()
            .bg(theme.muted)
            .child(
                Icon::new(IconName::GitFork)
                    .xsmall()
                    .text_color(theme.primary),
            )
            .child(div().flex_1().min_w_0().child(text))
            .child(
                Button::new("revenir-au-projet")
                    .xsmall()
                    .outline()
                    .icon(IconName::Undo2)
                    .label(t("tasks.focus.back"))
                    .loading(git.busy().is_some())
                    .on_click(move |_, _, cx| {
                        project.update(cx, |git, cx| git.focus_task(None, cx));
                    }),
            ),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use ideuh_core::platform::Slash;

    use super::*;
    use crate::ui::git::changes::tests::{frame, git, lines, open, repository, wait};

    const WORKTREE: &str = ".ideuh/worktrees/essai";

    fn shows(project: &Entity<GitProject>, dir: &str, cx: &mut VisualTestContext) {
        wait(cx, dir, |cx| {
            project.read_with(cx, |g, _| g.is_read() && g.dir() == Some(dir))
        });
        frame(cx);
    }

    fn changed(project: &Entity<GitProject>, cx: &mut VisualTestContext) -> Vec<String> {
        project.read_with(cx, |g, _| {
            g.changes().iter().map(|c| c.rel_path.clone()).collect()
        })
    }

    #[gpui::test]
    fn the_panel_follows_a_task_and_comes_back(cx: &mut TestAppContext) {
        let (opened, root, cx) = open(cx, "exit 1", |root| {
            repository(root);
            std::fs::write(root.join(".git/info/exclude"), ".ideuh/\n").unwrap();
            git(
                root,
                &["worktree", "add", "-q", "-b", "agent/essai", WORKTREE],
            );
            let tree = root.join(WORKTREE);
            std::fs::write(tree.join("a.txt"), lines(&[(2, "deux")])).unwrap();
            std::fs::write(root.join("projet.txt"), "p\n").unwrap();
        });
        let project = opened.git.clone();
        let (root, tree) = (root.slash(), root.join(WORKTREE).slash());
        let task = TaskTree {
            task: "t1".into(),
            title: "Essai".into(),
            branch: "agent/essai".into(),
            tree: RepoRef {
                id: String::new(),
                dir: tree.clone(),
                branch: Some("agent/essai".into()),
            },
        };
        assert_eq!(changed(&project, cx), ["projet.txt"]);

        // Inconnue : rien ne change.
        assert!(!project.update(cx, |g, cx| g.focus_task(Some("t1"), cx)));
        project.update(cx, |g, cx| g.set_tasks(vec![task.clone()], cx));
        assert!(project.read_with(cx, |g, _| g.task_of_branch("agent/essai").is_some()));
        assert!(project.read_with(cx, |g, _| g.task_of_branch("main").is_none()));

        assert!(project.update(cx, |g, cx| g.focus_task(Some("t1"), cx)));
        shows(&project, &tree, cx);
        assert_eq!(changed(&project, cx), ["a.txt"]);
        project.read_with(cx, |g, _| {
            assert_eq!(g.status().branch.as_deref(), Some("agent/essai"));
            assert_eq!(g.active(), Some(""));
        });

        // Le même dépôt, choisi à la main, ramène au projet ; un fichier du worktree le suit.
        project.update(cx, |g, cx| g.select("", cx));
        shows(&project, &root, cx);
        let file = Path::new(&tree).join("a.txt");
        assert!(project.update(cx, |g, cx| g.show_repo_of(&file, cx)));
        shows(&project, &tree, cx);
        let file = Path::new(&root).join("a.txt");
        assert!(project.update(cx, |g, cx| g.show_repo_of(&file, cx)));
        shows(&project, &root, cx);

        // Tâche supprimée pendant qu'on la suit.
        project.update(cx, |g, cx| g.focus_task(Some("t1"), cx));
        shows(&project, &tree, cx);
        project.update(cx, |g, cx| g.set_tasks(Vec::new(), cx));
        shows(&project, &root, cx);
        assert!(project.read_with(cx, |g, _| g.focused().is_none()));

        // Worktree disparu du disque, la liste des tâches ne le sachant pas encore.
        project.update(cx, |g, cx| {
            g.set_tasks(vec![task], cx);
            g.focus_task(Some("t1"), cx);
        });
        shows(&project, &tree, cx);
        std::fs::remove_dir_all(&tree).unwrap();
        project.update(cx, |g, cx| g.refresh(cx));
        shows(&project, &root, cx);
        assert_eq!(changed(&project, cx), ["projet.txt"]);
        assert!(project.read_with(cx, |g, _| g.focused().is_none()));
    }
}

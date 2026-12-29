//! Page « Changements » : le diff du run ou de la tâche d'un nœud, dans un onglet du centre. Échap
//! la ferme et ramène au nœud d'où elle vient, dans le même projet.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::diff::{DiffFile, DiffState};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::integration::run_list;
use ideuh_core::platform::Slash;

use super::records::files_view;
use super::{Files, read_diff};
use crate::app::Workspace;
use crate::ui::graph::pages::OpenPage;
use crate::ui::graph::tabs::LeavePage;
use crate::ui::graph::{find_task, flatten};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::run;

/// Travail dont les changements sont montrés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// Tout ce qui est intégré dans le run de ce dépôt.
    Run(String),
    /// Le worktree de cette tâche.
    Task(String),
}

/// Nœud d'où l'on regarde les changements, et où l'on revient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub graph: i64,
    pub node: String,
    pub title: SharedString,
}

/// Fichiers modifiés par ce travail depuis sa base, et si le diff a été coupé.
pub async fn read(core: Core, root: String, work: Work) -> Result<(Vec<DiffFile>, bool)> {
    let (worktree, base) = match work {
        Work::Run(repo) => {
            let runs = run_list(&core, &root).await?;
            let run = runs.into_iter().find(|run| run.repo == repo);
            let run = run.ok_or_else(|| Error::msg(t("tasks.run.nothing").to_string()))?;
            (run.worktree, run.base_sha)
        }
        Work::Task(id) => {
            let task = find_task(&core, &root, &id).await?;
            if !task.exists {
                return Err(Error::msg(t("native.node.noWorktree").to_string()));
            }
            (task.worktree, task.base_sha)
        }
    };
    executor::spawn_blocking(move || read_diff(&worktree, &base))
        .await
        .map_err(|e| Error::msg(e.to_string()))?
}

/// Ce qu'une validation montre du run : sa branche, et le diff de tout ce qu'il intègre. Une valeur
/// que la lecture n'a pas pu établir (diff coupé, illisible) reste `None` : rien n'est inventé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReview {
    pub branch: String,
    pub files: Option<usize>,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
}

/// Résumé du run de ce dépôt, lu hors du fil principal.
pub async fn read_review(core: Core, root: String, repo: String) -> Result<RunReview> {
    let runs = run_list(&core, &root).await?;
    let run = runs.into_iter().find(|run| run.repo == repo);
    let run = run.ok_or_else(|| Error::msg(t("tasks.run.nothing").to_string()))?;
    let (branch, worktree, base) = (run.branch, run.worktree, run.base_sha);
    let diff = executor::spawn_blocking(move || read_diff(&worktree, &base))
        .await
        .map_err(|e| Error::msg(e.to_string()))?;
    Ok(summarize(branch, diff))
}

/// Chiffres d'un diff lu. Un diff coupé ou illisible n'établit ni fichiers ni lignes.
fn summarize(branch: String, diff: Result<(Vec<DiffFile>, bool)>) -> RunReview {
    let known = match diff {
        Ok((files, false)) => Some(files),
        _ => None,
    };
    match known {
        Some(files) => RunReview {
            branch,
            files: Some(files.len()),
            additions: Some(files.iter().map(DiffFile::additions).sum()),
            deletions: Some(files.iter().map(DiffFile::deletions).sum()),
        },
        None => RunReview {
            branch,
            files: None,
            additions: None,
            deletions: None,
        },
    }
}

/// Un diff lu, tel qu'il s'affiche.
pub fn shown(result: std::result::Result<(Vec<DiffFile>, bool), String>, cx: &mut App) -> Files {
    match result {
        Ok((files, truncated)) => Files::Ready {
            count: files.len(),
            diff: cx.new(|cx| DiffState::new(files, cx)),
            truncated,
        },
        Err(error) => Files::Missing(error.into()),
    }
}

/// Ouvre la page dans le centre, ou y revient en relisant les changements.
pub fn open(workspace: &Entity<Workspace>, origin: Origin, work: Work, cx: &mut App) {
    let key = format!("changes:{}:{}", origin.graph, origin.node);
    let title = t_with("native.node.changesTitle", &[("title", &origin.title)]);
    let page = OpenPage {
        key: key.clone(),
        title,
        icon: IconName::FileDiff,
        build: Rc::new({
            let workspace = workspace.clone();
            let work = work.clone();
            move |_, cx| {
                let (workspace, origin) = (workspace.clone(), origin.clone());
                let (key, work) = (key.clone(), work.clone());
                let view = cx.new(|cx| WorkDiff::new(workspace, key, origin, work, cx));
                let focus = view.focus_handle(cx);
                (view.into(), focus)
            }
        }),
        again: Rc::new(move |view, _, cx| {
            if let Ok(view) = view.clone().downcast::<WorkDiff>() {
                view.update(cx, |page, cx| {
                    page.work = work.clone();
                    page.reload(cx);
                });
            }
        }),
    };
    workspace.update(cx, |_, cx| cx.emit(page));
}

pub struct WorkDiff {
    workspace: Entity<Workspace>,
    key: String,
    origin: Origin,
    work: Work,
    files: Files,
    /// Numéro de la dernière lecture : une plus ancienne est ignorée.
    ticket: u64,
    focus: FocusHandle,
}

impl WorkDiff {
    fn new(
        workspace: Entity<Workspace>,
        key: String,
        origin: Origin,
        work: Work,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspace,
            key,
            origin,
            work,
            files: Files::Unread,
            ticket: 0,
            focus: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let project = self.workspace.read(cx);
        let Some(root) = project.root().map(Slash::slash) else {
            self.files = Files::Missing(t("native.graph.notReady"));
            return;
        };
        self.ticket += 1;
        let ticket = self.ticket;
        let reading = executor::spawn(read(project.core().clone(), root, self.work.clone()));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                if this.ticket == ticket {
                    this.files = shown(result, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        let leave = LeavePage {
            key: self.key.clone(),
            graph: self.origin.graph,
            node: self.origin.node.clone(),
        };
        self.workspace.update(cx, |_, cx| cx.emit(leave));
    }
}

impl Focusable for WorkDiff {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkDiff {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = match &self.work {
            Work::Run(repo) => Some(repo.clone()),
            Work::Task(_) => None,
        };
        let review = review.map(|repo| {
            Button::new("relire-le-run")
                .small()
                .icon(IconName::GitMerge)
                .label(t("tasks.run.review"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    run::review(&this.workspace, repo.clone(), window, cx);
                }))
        });
        let theme = cx.theme();
        let read = match self.files {
            Files::Ready { count, .. } => count.to_string(),
            _ => "?".into(),
        };
        let bar = h_flex()
            .debug_selector(|| format!("changements-{read}"))
            .flex_none()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("revenir-au-noeud")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .label(t("native.node.back"))
                    .tooltip(t("native.node.backHint"))
                    .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(self.origin.title.clone()),
            )
            .children(review);
        v_flex()
            .id("changements-du-noeud")
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if key.key == "escape" && !key.modifiers.modified() {
                    cx.stop_propagation();
                    this.leave(cx);
                }
            }))
            .child(bar)
            .child(div().flex_1().min_h_0().child(files_view(&self.files, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -1,2 +1,3 @@
 keep
-old
+new
+more
";

    fn files() -> Vec<DiffFile> {
        DiffFile::parse(PATCH).unwrap()
    }

    #[test]
    fn a_read_diff_gives_its_files_and_lines() {
        let review = summarize("ideuh/run-1".into(), Ok((files(), false)));
        assert_eq!(review.branch, "ideuh/run-1");
        assert_eq!(
            (review.files, review.additions, review.deletions),
            (Some(1), Some(2), Some(1))
        );
    }

    #[test]
    fn what_is_not_established_stays_unknown() {
        // Diff coupé : les chiffres seraient faux, la branche reste connue.
        let cut = summarize("ideuh/run-1".into(), Ok((files(), true)));
        assert_eq!(cut.branch, "ideuh/run-1");
        assert_eq!(
            (cut.files, cut.additions, cut.deletions),
            (None, None, None)
        );
        let failed = summarize("ideuh/run-1".into(), Err(Error::msg("git")));
        assert_eq!(failed.files, None);
        assert_eq!(failed.additions, None);
    }
}

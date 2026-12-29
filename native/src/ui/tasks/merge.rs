//! « Relire et fusionner » : ce que contient le run d'un dépôt, puis sa fusion dans la branche de
//! l'utilisateur. Le résultat est annoncé par le cœur (`RunMerge`), et affiché par le panneau.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::integration::{self, ItemStatus, RunInfo};
use ideuh_core::platform::Slash;
use ideuh_core::repos;

use super::state::{item_tone, status_key};
use crate::app::Workspace;
use crate::ui::graph::flatten;
use crate::ui::graph::tone_color;
use crate::ui::i18n::{t, t_with};

/// Un run, et ce qui décide de sa fusion.
struct Review {
    run: RunInfo,
    /// Fichiers modifiés, relatifs au worktree du run.
    files: Vec<String>,
    /// Pourquoi la fusion est impossible pour l'instant.
    refusal: Option<SharedString>,
}

async fn read(core: Core, root: String, repo: String, read_only: bool) -> Result<Option<Review>> {
    let runs = integration::run_list(&core, &root).await?;
    let Some(run) = runs.into_iter().find(|run| run.repo == repo) else {
        return Ok(None);
    };
    let blocker = integration::run_merge_blocker(&core, &root, Some(repo.clone())).await?;
    let files = integration::run_files(&core, &root, Some(repo.clone())).await?;
    let branch = {
        let branch = move || {
            let found = repos::discover(Path::new(&root));
            found.into_iter().find(|r| r.id == repo)?.branch
        };
        executor::spawn_blocking(branch).await.ok().flatten()
    };
    let integrated = run.items.iter().any(|i| i.status == ItemStatus::Integrated);
    let refusal = if let Some(blocker) = blocker {
        Some(blocker.into())
    } else if !integrated {
        Some(t("tasks.run.nothing"))
    } else if branch.as_ref() != Some(&run.target) {
        Some(t_with("tasks.run.switchFirst", &[("target", &run.target)]))
    } else if run.processing || read_only {
        // La file finit d'abord ; en lecture seule, le bandeau du projet dit pourquoi.
        Some(SharedString::default())
    } else {
        None
    };
    Ok(Some(Review {
        run,
        files: files.into_iter().map(|file| file.rel_path).collect(),
        refusal,
    }))
}

/// Montre le run du dépôt `repo` et propose sa fusion.
pub fn review(workspace: &Entity<Workspace>, repo: String, window: &mut Window, cx: &mut App) {
    let project = workspace.read(cx);
    let Some(root) = project.root().map(Slash::slash) else {
        return;
    };
    let core = project.core().clone();
    let read_only = project.driven_elsewhere().is_some();
    let reading = executor::spawn(read(core.clone(), root.clone(), repo, read_only));
    window
        .spawn(cx, async move |cx| {
            let result = flatten(reading.await);
            // Fenêtre fermée entre-temps : plus rien à montrer.
            let _ = cx.update(|window, cx| match result {
                Ok(Some(review)) => show(core, root, review, window, cx),
                Ok(None) => window.push_notification(t("tasks.run.nothing"), cx),
                Err(error) => window.push_notification(Notification::error(error), cx),
            });
        })
        .detach();
}

fn show(core: Core, root: String, review: Review, window: &mut Window, cx: &mut App) {
    let review = Rc::new(review);
    let cleanup = Rc::new(Cell::new(true));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let run = &review.run;
        let number = run.number.to_string();
        let alert = alert
            .title(t_with(
                "tasks.run.reviewTitle",
                &[
                    ("number", &number),
                    ("branch", &run.branch),
                    ("target", &run.target),
                ],
            ))
            .width(px(620.))
            .child(content(&review, &cleanup, cx));
        if review.refusal.is_some() {
            return alert
                .button_props(DialogButtonProps::default().ok_text(t("common.actions.close")));
        }
        let (core, root, repo) = (core.clone(), root.clone(), run.repo.clone());
        let cleanup = cleanup.clone();
        alert
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t_with("tasks.run.merge", &[("target", &run.target)]))
                    .cancel_text(t("common.actions.close")),
            )
            .confirm()
            .on_ok(move |_, _, _| {
                let (core, root, repo) = (core.clone(), root.clone(), repo.clone());
                let cleanup = cleanup.get();
                // Résultat et échec sont annoncés par `RunMerge`.
                executor::spawn(async move {
                    integration::run_merge(&core, &root, Some(repo), cleanup).await
                });
                true
            })
    });
}

fn content(review: &Review, cleanup: &Rc<Cell<bool>>, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let items = &review.run.items;
    let count = |integrated: bool| {
        let same = |i: &&integration::RunItem| (i.status == ItemStatus::Integrated) == integrated;
        items.iter().filter(same).count().to_string()
    };
    let list = |integrated: bool| {
        let same =
            move |i: &&integration::RunItem| (i.status == ItemStatus::Integrated) == integrated;
        items
            .iter()
            .filter(same)
            .map(|item| {
                let color = tone_color(item_tone(item.status), cx);
                let status = t(&format!("tasks.run.status.{}", status_key(item.status)));
                let title = SharedString::from(item.title.clone());
                let message = item.message.clone().filter(|_| !integrated);
                v_flex()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .child(div().text_xs().text_color(color).child(status)),
                    )
                    .children(message.map(|message| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .line_clamp(3)
                            .child(message)
                    }))
            })
            .collect::<Vec<_>>()
    };
    let heading = |text: SharedString| div().pt_2().text_xs().text_color(muted).child(text);
    let (merged, others) = (list(true), list(false));
    let files = review.files.len().to_string();
    let (ticked, cleanup) = (cleanup.get(), cleanup.clone());
    v_flex()
        .gap_1()
        .text_sm()
        .child(
            v_flex()
                .id("contenu-du-run")
                .max_h(px(420.))
                .overflow_y_scroll()
                .gap_1()
                .child(heading(t_with(
                    "tasks.run.integrated",
                    &[("count", &count(true))],
                )))
                .children(
                    merged
                        .is_empty()
                        .then(|| div().child(t("tasks.run.nothing"))),
                )
                .children(merged)
                .children((!others.is_empty()).then(|| {
                    heading(t_with(
                        "tasks.run.notIntegrated",
                        &[("count", &count(false))],
                    ))
                }))
                .children(others)
                .child(heading(t_with("tasks.run.files", &[("count", &files)])))
                .children(
                    review
                        .files
                        .is_empty()
                        .then(|| div().child(t("tasks.run.noFiles"))),
                )
                .children(
                    review
                        .files
                        .iter()
                        .map(|file| div().text_xs().truncate().child(file.clone())),
                ),
        )
        .child(match &review.refusal {
            Some(reason) => div()
                .pt_2()
                .text_color(cx.theme().warning)
                .child(reason.clone())
                .into_any_element(),
            None => Checkbox::new("nettoyer")
                .label(t("tasks.run.cleanup"))
                .checked(ticked)
                .on_click(move |checked, window, _| {
                    cleanup.set(*checked);
                    window.refresh();
                })
                .into_any_element(),
        })
}

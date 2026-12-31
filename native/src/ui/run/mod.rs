//! Vue du run d'un dépôt (« Relire et fusionner ») : les tâches intégrées et leurs vérifications,
//! les fichiers modifiés, la fusion dans la branche de l'utilisateur, ou l'abandon du run. Le
//! résultat d'une fusion est annoncé par le cœur (`RunMerge`), et affiché par le panneau Tâches.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::integration::{self, ItemStatus, RunInfo};
use ideuh_core::platform::Slash;
use ideuh_core::repos;

use crate::app::Workspace;
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::state_style;
use crate::ui::tasks::confirm_then;

#[cfg(test)]
mod tests;

/// Un run, et ce qui décide de sa fusion.
struct Review {
    run: RunInfo,
    /// Fichiers modifiés, relatifs au worktree du run.
    files: Vec<String>,
    /// Pourquoi la fusion est impossible pour l'instant.
    refusal: Option<SharedString>,
    /// Le motif peut être levé par les vérifications du run, lancées d'ici.
    verifiable: bool,
    /// Abandon et clôture à la main possibles : la file est au repos et le projet piloté ici.
    closable: bool,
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
    let on_target = branch.as_ref() == Some(&run.target);
    // Un motif avec un run intégré, hors file et hors lecture seule : la vérification le lève.
    let verifiable = blocker.is_some() && integrated && !run.processing && !read_only;
    let refusal = refusal(
        blocker,
        integrated,
        (on_target, &run.target),
        run.processing,
        read_only,
    );
    Ok(Some(Review {
        closable: !run.processing && !read_only,
        verifiable,
        run,
        files: files.into_iter().map(|file| file.rel_path).collect(),
        refusal,
    }))
}

/// Pourquoi la fusion est impossible pour l'instant, le cas échéant.
fn refusal(
    blocker: Option<String>,
    integrated: bool,
    (on_target, target): (bool, &str),
    processing: bool,
    read_only: bool,
) -> Option<SharedString> {
    if let Some(blocker) = blocker {
        Some(blocker.into())
    } else if !integrated {
        Some(t("tasks.run.nothing"))
    } else if !on_target {
        Some(t_with("tasks.run.switchFirst", &[("target", target)]))
    } else if read_only {
        Some(t("native.run.readOnly"))
    } else if processing {
        Some(t("native.run.processing"))
    } else {
        None
    }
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
        let verify = review
            .verifiable
            .then(|| verify_button(&core, &root, &run.repo).into_any_element());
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
            .child(content(&review, &cleanup, verify, cx))
            .child(closing(&core, &root, &review));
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

/// Lance les vérifications du run ; le résultat s'annonce, puis la fusion se retente depuis Relire.
fn verify_button(core: &Core, root: &str, repo: &str) -> impl IntoElement + use<> {
    let (core, root, repo) = (core.clone(), root.to_string(), repo.to_string());
    Button::new("verifier-run")
        .small()
        .outline()
        .icon(IconName::ListChecks)
        .label(t("native.run.verify"))
        .tooltip(t("native.run.verifyHint"))
        .on_click(move |_, window, cx| {
            window.close_dialog(cx);
            window.push_notification(t("native.run.verifying"), cx);
            let (core, root, repo) = (core.clone(), root.clone(), repo.clone());
            let work =
                executor::spawn(
                    async move { integration::run_verify(&core, &root, Some(repo)).await },
                );
            window
                .spawn(cx, async move |cx| {
                    let result = flatten(work.await);
                    let _ = cx.update(|window, cx| {
                        let note = match result {
                            Ok(verification) if verification.passed => {
                                Notification::success(t("native.run.verified"))
                            }
                            Ok(verification) => Notification::error(t_with(
                                "native.run.verifyFailed",
                                &[("message", &verification.message)],
                            )),
                            Err(error) => Notification::error(error),
                        };
                        window.push_notification(note, cx);
                    });
                })
                .detach();
        })
}

/// Nombre de vérifications réussies d'une tâche du run.
fn passed(item: &integration::RunItem) -> Option<SharedString> {
    let results = item.results.as_ref()?;
    let count = results.iter().filter(|gate| gate.passed).count();
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    Some(t_count("tasks.run.gatesPassed", count, &[]))
}

/// Vérifications en échec d'une tâche du run, nommées.
fn failed(item: &integration::RunItem) -> Option<SharedString> {
    let results = item.results.as_ref()?;
    let gates: Vec<&str> = results
        .iter()
        .filter(|gate| !gate.passed)
        .map(|gate| gate.name.as_str())
        .collect();
    let gates = (!gates.is_empty()).then(|| gates.join(", "))?;
    Some(t_with("native.run.gatesFailed", &[("gates", &gates)]))
}

/// Abandonner le run, ou le clore comme déjà fusionné ailleurs : après confirmation.
fn closing(core: &Core, root: &str, review: &Review) -> impl IntoElement + use<> {
    let run = &review.run;
    let values = [("branch", run.branch.as_str()), ("target", &run.target)];
    let actions = [
        (
            "abandonner-run",
            "tasks.run.abandon",
            t_with("tasks.run.abandonConfirm", &values),
            false,
        ),
        (
            "run-deja-fusionne",
            "tasks.run.markMerged",
            t_with("tasks.run.markMergedConfirm", &values),
            true,
        ),
    ];
    let buttons = actions.map(|(id, label, question, merged)| {
        let (core, root, repo) = (core.clone(), root.to_string(), run.repo.clone());
        Button::new(id)
            .small()
            .ghost()
            .label(t(label))
            .disabled(!review.closable)
            .on_click(move |_, window, cx| {
                window.close_dialog(cx);
                let (core, root, repo) = (core.clone(), root.clone(), repo.clone());
                confirm_then(question.clone(), t(label), window, cx, move |window, cx| {
                    let (core, root, repo) = (core.clone(), root.clone(), Some(repo.clone()));
                    let work = executor::spawn(async move {
                        if merged {
                            integration::run_mark_merged(&core, &root, repo).await
                        } else {
                            integration::run_abandon(&core, &root, repo).await
                        }
                    });
                    window
                        .spawn(cx, async move |cx| {
                            if let Err(error) = flatten(work.await) {
                                let note = Notification::error(error);
                                let _ = cx.update(|window, cx| window.push_notification(note, cx));
                            }
                        })
                        .detach();
                });
            })
    });
    h_flex().gap_2().justify_start().children(buttons)
}

fn content(
    review: &Review,
    cleanup: &Rc<Cell<bool>>,
    verify: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement + use<> {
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
                let state = state_style::item(item.status);
                let title = SharedString::from(item.title.clone());
                let message = item.message.clone().filter(|_| !integrated);
                v_flex()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .children(
                                passed(item)
                                    .map(|gates| div().text_xs().text_color(muted).child(gates)),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(state.color(cx))
                                    .child(state.mark(gpui_component::Size::XSmall, cx))
                                    .child(state.label()),
                            ),
                    )
                    .children(failed(item).map(|failures| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().danger)
                            .child(failures)
                    }))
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
            Some(reason) => v_flex()
                .pt_2()
                .gap_2()
                .child(div().text_color(cx.theme().warning).child(reason.clone()))
                .children(verify)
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

//! Détails d'une tâche, dépliés sous sa ligne : fichiers modifiés depuis sa base, résultat de
//! chaque vérification, points de la relecture. Équivalent de
//! `src/components/tasks/TaskStatus.tsx`.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::gates::{GateCause, GateResult};
use ideuh_core::git::{ChangeKind, CommitFile};
use ideuh_core::guard;
use ideuh_core::reviewer::{
    Finding, ReviewDetails, Severity, task_review_cancel, task_review_details,
};
use ideuh_core::tasks::{
    TaskInfo, VerificationDetails, task_files, task_verification, task_verify_cancel,
};

use super::TasksView;
use super::state::{Action, Detail};
use crate::app::commands::OpenFile;
use crate::theme;
use crate::ui::explorer::file_icon;
use crate::ui::git::changes::render::kind;
use crate::ui::git::diff::{self, Source};
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Fin de la sortie d'une gate gardée à l'écran.
const OUTPUT_LINES: usize = 80;

pub(super) enum Content {
    Files(Vec<CommitFile>),
    Checks(Option<VerificationDetails>),
    Review(Option<ReviewDetails>),
}

/// Détail déplié.
#[derive(Default)]
pub(super) struct Opened {
    /// Ce que valait la tâche à la lecture : au-delà, le détail est à relire.
    version: Option<i64>,
    /// `None` tant qu'il n'a pas été lu une première fois.
    pub content: Option<Result<Content, SharedString>>,
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(OUTPUT_LINES)..].join("\n")
}

/// `850 ms`, `12.4 s`.
fn duration(ms: u64) -> String {
    match ms {
        0..1000 => format!("{ms} ms"),
        #[allow(clippy::cast_precision_loss)]
        _ => format!("{:.1} s", ms as f64 / 1000.),
    }
}

/// Pourquoi une gate s'est arrêtée, si son code d'erreur ne le dit pas.
fn cause(gate: &GateResult) -> Option<SharedString> {
    let key = match gate.cause {
        GateCause::Passed | GateCause::Failed => {
            return gate.env_error.then(|| t("tasks.verify.envError"));
        }
        GateCause::Timeout => "timeout",
        GateCause::Idle => "idle",
        GateCause::Cancelled => "cancelled",
        GateCause::Crash => "crash",
        GateCause::CleanupFailed => "cleanup_failed",
    };
    Some(t(&format!("tasks.verify.cause.{key}")))
}

/// Fichier d'un point de relecture : relatif au dossier de la session, ou absolu.
fn finding_path(cwd: &str, file: &str) -> PathBuf {
    Path::new(cwd).join(file)
}

impl TasksView {
    pub(super) fn is_detailed(&self, id: &str, detail: Detail) -> bool {
        self.details.contains_key(&(id.to_string(), detail))
    }

    pub(super) fn toggle_detail(&mut self, id: &str, detail: Detail, cx: &mut Context<Self>) {
        let key = (id.to_string(), detail);
        if self.details.remove(&key).is_none() {
            self.details.insert(key, Opened::default());
            self.refresh_details(cx);
        }
        cx.notify();
    }

    pub(super) fn show_detail(&mut self, id: &str, detail: Detail, cx: &mut Context<Self>) {
        if !self.is_detailed(id, detail) {
            self.toggle_detail(id, detail, cx);
        }
    }

    /// Relit les détails dépliés dont la tâche a avancé ; ceux d'une tâche disparue s'en vont.
    pub(super) fn refresh_details(&mut self, cx: &mut Context<Self>) {
        let lists = &self.lists;
        self.details.retain(|(id, _), _| lists.task(id).is_some());
        let mut due = Vec::new();
        for ((id, detail), opened) in &mut self.details {
            let Some(task) = lists.task(id) else {
                continue;
            };
            let version = match detail {
                // Leur nombre peut rester le même : relus avec la liste.
                Detail::Files => self.reads,
                Detail::Checks => task.verification.as_ref().map_or(0, |v| v.at),
                Detail::Review => task.review.as_ref().map_or(0, |r| r.at),
            };
            if opened.version != Some(version) {
                opened.version = Some(version);
                due.push((id.clone(), *detail, version));
            }
        }
        for (id, detail, version) in due {
            self.read_detail(id, detail, version, cx);
        }
    }

    fn read_detail(&self, id: String, detail: Detail, version: i64, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let task = id.clone();
        let reading = executor::spawn(async move {
            Ok(match detail {
                Detail::Files => Content::Files(task_files(&core, &root, task).await?),
                Detail::Checks => Content::Checks(task_verification(&core, &root, task).await?),
                Detail::Review => Content::Review(task_review_details(&core, &root, task).await?),
            })
        });
        cx.spawn(async move |this, cx| {
            let content = flatten(reading.await).map_err(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                // Repliée, ou relue depuis.
                if let Some(opened) = this.details.get_mut(&(id, detail))
                    && opened.version == Some(version)
                {
                    opened.content = Some(content);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Diff d'un fichier de la tâche, de sa base à son worktree.
    pub(super) fn show_task_diff(
        &mut self,
        id: &str,
        path: &str,
        old_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(task) = self.lists.task(id) {
            let source = Source::task(
                task.worktree.clone(),
                &task.base_sha,
                path.to_string(),
                old_path,
            );
            diff::open(&self.git, None, source, cx);
        }
    }

    /// Ouvre dans le worktree le fichier d'un point de relecture, à sa ligne.
    fn open_finding(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Le chemin vient du relecteur : il ne fait pas sortir du projet, le cœur en juge.
        let checked = guard::check(
            self.workspace.read(cx).core(),
            path.to_string_lossy().as_ref(),
        );
        match checked {
            Ok(_) => {
                let position = line.map(|line| (line.max(1), 1));
                let file = OpenFile { path, position };
                self.workspace.update(cx, |_, cx| cx.emit(file));
            }
            Err(e) => window.push_notification(Notification::error(e.to_string()), cx),
        }
    }

    /// Arrête la vérification ou la relecture en cours.
    fn cancel(&self, id: &str, detail: Detail) {
        let id = id.to_string();
        executor::spawn_blocking(move || match detail {
            Detail::Review => task_review_cancel(id),
            _ => task_verify_cancel(id),
        });
    }

    // -----------------------------------------------------------------------
    // Dessin
    // -----------------------------------------------------------------------

    /// Détails dépliés d'une tâche.
    pub(super) fn details(&self, task: &TaskInfo, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for detail in [Detail::Checks, Detail::Review, Detail::Files] {
            let Some(opened) = self.details.get(&(task.id.clone(), detail)) else {
                continue;
            };
            let theme = cx.theme();
            let note = |text: SharedString| div().text_color(theme.muted_foreground).child(text);
            let body = match &opened.content {
                None => div().child(Spinner::new().xsmall()),
                Some(Err(error)) => div().text_color(theme.danger).child(error.clone()),
                Some(Ok(Content::Files(files))) if files.is_empty() => {
                    note(t("tasks.card.noFiles"))
                }
                Some(Ok(Content::Files(files))) => v_flex().children(
                    files
                        .iter()
                        .enumerate()
                        .map(|(index, file)| self.file(task, index, file, cx))
                        .collect::<Vec<_>>(),
                ),
                Some(Ok(Content::Checks(None))) => note(t("tasks.verify.never")),
                Some(Ok(Content::Checks(Some(checks)))) => v_flex().gap_1().children(
                    checks
                        .results
                        .iter()
                        .map(|gate| self.gate(task, gate, cx))
                        .collect::<Vec<_>>(),
                ),
                Some(Ok(Content::Review(None))) => note(t("tasks.review.never")),
                Some(Ok(Content::Review(Some(review)))) => self.review(task, review, cx),
            };
            out.push(
                v_flex()
                    .gap_1()
                    .pl_8()
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .child(body)
                    .children(self.buttons(task, detail, cx))
                    .into_any_element(),
            );
        }
        out
    }

    fn file(
        &self,
        task: &TaskInfo,
        index: usize,
        file: &CommitFile,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let (letter, kind_key, color) = kind(file.kind, theme::palette(cx));
        let (dir, name) = file
            .rel_path
            .rsplit_once('/')
            .unwrap_or(("", &file.rel_path));
        let hint = SharedString::from(format!("{} : {}", file.rel_path, t(kind_key)));
        let (id, path, old_path) = (task.id.clone(), file.path.clone(), file.old_path.clone());
        h_flex()
            .id(SharedString::from(format!(
                "fichier-tache-{}-{index}",
                task.id
            )))
            .h(px(22.))
            .gap_1p5()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(div().w(px(12.)).flex_none().text_color(color).child(letter))
            .child(img(file_icon(name, theme.is_dark())).size_3p5().flex_none())
            .child(
                div()
                    .flex_none()
                    .when(file.kind == ChangeKind::Deleted, |name| name.line_through())
                    .child(name.to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(dir.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.show_task_diff(&id, &path, old_path.clone(), cx);
            }))
            .into_any_element()
    }

    /// Résultat d'une gate ; sa sortie est dépliée d'office en cas d'échec.
    fn gate(&self, task: &TaskInfo, gate: &GateResult, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let key = (task.id.clone(), gate.name.clone());
        let open = self.unfolded.contains(&key) == gate.passed;
        let (icon, color) = match gate.passed {
            true => (IconName::Check, theme.success),
            false => (IconName::CircleX, theme.danger),
        };
        let code = gate.code.filter(|_| !gate.passed);
        let code = code.map(|code| t_with("tasks.verify.code", &[("code", &code.to_string())]));
        let command = SharedString::from(gate.command.clone());
        let id = SharedString::from(format!("gate-{}-{}", task.id, gate.name));
        let output = open.then(|| match gate.output.trim() {
            "" => t("tasks.verify.noOutput"),
            _ => tail(&gate.output).into(),
        });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .id(id)
                    .gap_2()
                    .cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(command.clone()).build(window, cx))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(div().min_w_0().truncate().child(gate.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(duration(gate.duration_ms)),
                    )
                    .children(code.map(|code| div().flex_none().text_color(muted).child(code)))
                    .children(
                        cause(gate)
                            .map(|cause| div().flex_none().text_color(theme.warning).child(cause)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.unfolded.remove(&key) {
                            this.unfolded.insert(key.clone());
                        }
                        cx.notify();
                    })),
            )
            .children(
                gate.note
                    .clone()
                    .map(|note| div().text_color(muted).child(note)),
            )
            .children(output.map(|output| {
                div()
                    .p_2()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .child(output)
            }))
    }

    fn review(&self, task: &TaskInfo, details: &ReviewDetails, cx: &Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let findings = details.review.findings.iter().enumerate();
        let findings: Vec<_> = findings
            .map(|(index, finding)| self.finding(task, index, finding, cx))
            .collect();
        v_flex()
            .gap_2()
            .child(details.review.summary.clone())
            .children(findings)
            .child(
                div()
                    .text_color(muted)
                    .child(t_with("tasks.review.by", &[("model", &details.model)])),
            )
    }

    fn finding(
        &self,
        task: &TaskInfo,
        index: usize,
        finding: &Finding,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let (severity, color) = match finding.severity {
            Severity::Blocker => ("tasks.review.severity.blocker", theme.danger),
            Severity::Major => ("tasks.review.severity.major", theme.warning),
            Severity::Minor => ("tasks.review.severity.minor", muted),
            Severity::External => ("tasks.review.severity.external", theme.info),
        };
        let place = match finding.line {
            Some(line) => format!("{}:{line}", finding.file),
            None => finding.file.clone(),
        };
        let (path, line) = (finding_path(&task.cwd, &finding.file), finding.line);
        // Un point hors du dépôt n'a pas forcément de fichier.
        let has_file = !finding.file.is_empty();
        v_flex()
            .id(SharedString::from(format!("point-{}-{index}", task.id)))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().flex_none().text_color(color).child(t(severity)))
                    .child(div().flex_1().min_w_0().child(finding.title.clone())),
            )
            .when(has_file, |point| {
                point
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover))
                    .child(div().truncate().text_color(muted).child(place))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_finding(path.clone(), line, window, cx);
                    }))
            })
            .child(div().text_color(muted).child(finding.detail.clone()))
            .into_any_element()
    }

    /// Suite à donner, sous le détail.
    fn buttons(&self, task: &TaskInfo, detail: Detail, cx: &mut Context<Self>) -> Option<Div> {
        let (running, first) = match detail {
            Detail::Files => return None,
            Detail::Checks => (self.lists.gates.contains_key(&task.id), Action::Verify),
            Detail::Review => (self.lists.reviewing.contains(&task.id), Action::Review),
        };
        let row = h_flex().flex_wrap().gap_1();
        if running {
            let id = task.id.clone();
            return Some(
                row.child(
                    Button::new(SharedString::from(format!("annuler-{detail:?}-{id}")))
                        .xsmall()
                        .outline()
                        .icon(IconName::CircleStop)
                        .label(t("common.actions.cancel"))
                        .on_click(cx.listener(move |this, _, _, _| this.cancel(&id, detail))),
                ),
            );
        }
        let locked = self.read_only(cx) || self.busy.contains(&task.id);
        let off = first == Action::Review && !self.review_offered(cx);
        // Tentatives épuisées : en accorder une vaut mieux qu'un message de plus.
        let next = match detail {
            Detail::Review => Action::SendReview,
            _ if task.needs_human => Action::Retry,
            _ => Action::Repair,
        };
        let button = |action: Action, disabled: bool| {
            let id = task.id.clone();
            Button::new(SharedString::from(format!("{action:?}-{id}")))
                .xsmall()
                .label(t(action.label()))
                .disabled(disabled || locked || !self.lists.allows(task, action))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.act(&id, action, window, cx);
                }))
        };
        Some(
            row.child(button(first, off).outline()).children(
                self.lists
                    .allows(task, next)
                    .then(|| button(next, false).primary()),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_outputs_keep_their_end() {
        let text: Vec<String> = (0..100).map(|n| n.to_string()).collect();
        let kept = tail(&text.join("\n"));
        assert!(kept.starts_with("20\n") && kept.ends_with("\n99"), "{kept}");
        assert_eq!(tail("seule"), "seule");
        assert_eq!(duration(850), "850 ms");
        assert_eq!(duration(12_430), "12.4 s");
    }

    #[test]
    fn findings_open_in_the_worktree() {
        let place = |file| finding_path("/p/.ideuh/worktrees/a", file);
        assert_eq!(
            place("src/a.rs"),
            Path::new("/p/.ideuh/worktrees/a/src/a.rs")
        );
        #[cfg(unix)]
        assert_eq!(place("/p/b.rs"), Path::new("/p/b.rs"));
    }

    #[test]
    fn every_cause_has_its_text() {
        let gate = |cause, env_error| GateResult {
            name: "tests".into(),
            command: "true".into(),
            passed: false,
            code: None,
            duration_ms: 0,
            output: String::new(),
            env_error,
            failures: vec![],
            note: None,
            cause,
            cleanup_confirmed: true,
            process: None,
        };
        assert_eq!(cause(&gate(GateCause::Failed, false)), None);
        let texts = [
            gate(GateCause::Failed, true),
            gate(GateCause::Timeout, false),
            gate(GateCause::Idle, false),
            gate(GateCause::Cancelled, false),
            gate(GateCause::Crash, true),
            gate(GateCause::CleanupFailed, false),
        ];
        for text in texts.iter().map(cause) {
            assert!(!text.unwrap().starts_with("tasks."));
        }
    }
}

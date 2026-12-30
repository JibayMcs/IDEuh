//! Opération arrêtée sur un conflit : la reprendre, l'abandonner, et résoudre ses fichiers. Ses
//! boutons sont communs au panneau des modifications, à la page des conflits et à celle qui explique
//! le blocage du commit ([`super::blocked`]).

use std::path::Path;

use gpui::{
    App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::git::{ChangeKind, FileChange};
use ideuh_core::git_cli::{git_abort, git_mark_resolved, git_take_side};
use ideuh_core::git_model::messages::{
    GitOp, Refusal, is_resumable, operation_banner, operation_label,
};
use ideuh_core::git_rebase::{RebaseOutcome, git_continue};

use crate::editor::EditorView;
use crate::theme::{self, color};
use crate::ui::git::{GitProject, Question, named};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::style::{RADIUS_CARD, SPACE_MD, SPACE_SM, SPACE_XS};

/// Côté pris en entier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

impl Side {
    /// Nom pour `git_take_side`, et fin des clés de traduction.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ours => "ours",
            Self::Theirs => "theirs",
        }
    }
}

pub(super) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl GitProject {
    /// Fichiers en conflit du dépôt affiché.
    pub fn conflicted(&self) -> impl Iterator<Item = &FileChange> {
        let changes = self.changes().iter();
        changes.filter(|change| change.kind == ChangeKind::Conflicted)
    }

    /// Opération en cours que l'on peut reprendre ou abandonner.
    pub fn resumable(&self) -> Option<&str> {
        let operation = self.status().operation.as_deref();
        operation.filter(|operation| is_resumable(operation))
    }

    /// Reprend l'opération arrêtée, une fois ses conflits résolus.
    pub fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.resumable().map(String::from) else {
            return;
        };
        if self.conflicted().next().is_some() {
            return;
        }
        let op = GitOp::Continue {
            operation: operation.clone(),
        };
        let work = |core, dir: String| async move { git_continue(&core, &dir, operation).await };
        let running = self.run(op.clone(), work, window, cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Some(outcome) = running.await {
                let _ = cx.update(|window, cx| announce(&op, &outcome, window, cx));
            }
        })
        .detach();
    }

    /// Prend tout un côté d'un fichier en conflit, et le marque résolu. `allow_delete` : la question
    /// posée annonçait que ce côté retire le fichier du disque.
    pub fn take_side(
        &mut self,
        path: String,
        side: Side,
        allow_delete: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = file_name(&path).to_string();
        let work = move |core, dir: String| async move {
            git_take_side(&core, &dir, path, side.name().into(), allow_delete).await?;
            Ok(String::new())
        };
        self.perform(GitOp::Resolve { name }, work, window, cx);
    }

    /// Marque un fichier résolu, tel qu'il est sur le disque.
    pub fn mark_resolved(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = file_name(&path).to_string();
        let work = move |core, dir: String| async move {
            git_mark_resolved(&core, &dir, path).await?;
            Ok(String::new())
        };
        self.perform(GitOp::Resolve { name }, work, window, cx);
    }
}

/// Dit la fin d'un rebase ou d'une reprise ; un nouvel arrêt n'est pas une réussite.
pub(in crate::ui::git) fn announce(
    op: &GitOp,
    outcome: &RebaseOutcome,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(text) = op.outcome(lang(), outcome) else {
        return;
    };
    let note = match outcome {
        RebaseOutcome::Done => Notification::success(text),
        RebaseOutcome::Stopped { .. } => Notification::warning(text),
    };
    window.push_notification(note, cx);
}

/// Texte de la confirmation d'un abandon : il nomme les fichiers en conflit pas enregistrés, dont le
/// texte est une résolution commencée qui n'est que dans l'éditeur.
pub(super) fn abort_text(project: &GitProject, operation: &str, cx: &App) -> SharedString {
    let label = operation_label(operation, lang());
    let text = t_with("git.abort.message", &[("op", &label)]);
    let conflicted = |path: &&Path| project.conflicted().any(|c| Path::new(&c.path) == *path);
    match named(project.unsaved(cx).filter(conflicted)) {
        Some(files) => {
            let warning = t("native.git.unsaved.abort");
            format!("{text}\n\n{warning}\n{files}").into()
        }
        None => text,
    }
}

/// Abandonne l'opération en cours, après confirmation.
pub fn ask_abort(git: &Entity<GitProject>, window: &mut Window, cx: &mut App) {
    let Some(operation) = git.read(cx).resumable().map(String::from) else {
        return;
    };
    let text = abort_text(git.read(cx), &operation, cx);
    let mut question = Question::new(t("git.abort.title"), text, t("git.abort.ok"));
    question.refuse = t("git.abort.cancel");
    git.update(cx, |git, cx| {
        git.ask(question, window, cx, move |git, window, cx| {
            let operation = operation.clone();
            // Terminée ou remplacée par une autre pendant la question.
            if git.resumable() != Some(&operation) {
                return;
            }
            let work = |core, dir: String| async move {
                git_abort(&core, &dir, operation).await?;
                Ok(String::new())
            };
            git.perform(GitOp::Abort, work, window, cx);
        });
    });
}

/// Prend tout un côté d'un fichier, après confirmation ; refusé tant que l'éditeur a un texte que
/// Git ne voit pas. `deleted` : ce côté a supprimé le fichier, qui sera retiré du disque.
pub(super) fn ask_side(
    git: &Entity<GitProject>,
    editor: &Entity<EditorView>,
    path: &str,
    side: Side,
    deleted: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if editor.read(cx).is_dirty(Path::new(path)) {
        let text = Refusal::Unsaved.message(lang());
        window.push_notification(Notification::warning(text), cx);
        return;
    }
    let side_text = |group: &str| format!("conflicts.{group}.{}", side.name());
    let title = t(&side_text("takeAll"));
    let name = [("name", file_name(path))];
    let key = if deleted {
        "takeAllDelete"
    } else {
        "takeAllConfirm"
    };
    let text = t_with(&side_text(key), &name);
    let path = path.to_string();
    let question = Question::new(title.clone(), text, title);
    git.update(cx, |git, cx| {
        git.ask(question, window, cx, move |git, window, cx| {
            git.take_side(path.clone(), side, deleted, window, cx);
        });
    });
}

/// Titre d'une opération en cours : « Fusion en cours ».
pub(super) fn operation_title(operation: &str) -> SharedString {
    if is_resumable(operation) {
        t(&format!("native.git.operation.title.{operation}"))
    } else {
        operation_banner(operation, lang()).into()
    }
}

/// Ce qui empêche le commit pendant une opération que l'on peut reprendre.
pub(in crate::ui::git) fn commit_locked(git: &GitProject) -> Option<SharedString> {
    let label = operation_label(git.resumable()?, lang());
    let text = t_with("native.git.operation.commitLocked", &[("op", &label)]);
    Some(text)
}

/// Ce qu'il reste à faire, d'après le dernier état lu par Git ; `None` : rien que l'on puisse faire
/// depuis IDEuh.
pub(super) fn next_step(git: &GitProject) -> Option<SharedString> {
    let conflicted: Vec<&FileChange> = git.conflicted().collect();
    match conflicted[..] {
        [] => {
            let label = operation_label(git.resumable()?, lang());
            Some(t_with("native.git.operation.ready", &[("op", &label)]))
        }
        [file] => {
            let name = file_name(&file.path);
            Some(t_with("native.git.operation.resolveIn", &[("name", name)]))
        }
        _ => {
            let count = conflicted.len() as i64;
            Some(t_count("native.git.operation.resolveFiles", count, &[]))
        }
    }
}

/// Bouton qui reprend l'opération ; il attend que Git ne voie plus de fichier en conflit.
pub(super) fn continue_button(git: &Entity<GitProject>, cx: &App) -> Button {
    let project = git.read(cx);
    let waiting = project.busy().is_some() || project.conflicted().next().is_some();
    let git = git.clone();
    Button::new("continuer")
        .icon(IconName::Play)
        .label(t("git.continue.button"))
        .tooltip(t("git.continue.title"))
        .disabled(waiting)
        .on_click(move |_, window, cx| {
            git.update(cx, |git, cx| git.resume(window, cx));
        })
}

/// Bouton qui abandonne l'opération, après confirmation.
pub(super) fn abort_button(git: &Entity<GitProject>, operation: &str, cx: &App) -> Button {
    let label = operation_label(operation, lang());
    let busy = git.read(cx).busy().is_some();
    let git = git.clone();
    Button::new("abandonner")
        .label(t_with("native.git.operation.abort", &[("op", &label)]))
        .disabled(busy)
        .on_click(move |_, window, cx| ask_abort(&git, window, cx))
}

/// Encart de l'opération en cours, en tête des modifications : ce qu'il reste à faire, résoudre les
/// conflits, continuer, abandonner.
pub(in crate::ui::git) fn banner(
    git: &Entity<GitProject>,
    editor: &Entity<EditorView>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let project = git.read(cx);
    let operation = project.status().operation.as_deref();
    let conflicts = project.conflicted().count();
    let title = match operation {
        Some(operation) => operation_title(operation),
        // Une mise de côté réappliquée laisse des conflits sans opération en cours.
        None if conflicts > 0 => t("conflicts.title"),
        None => return None,
    };
    let roles = theme::roles(cx);
    // Les trois boutons gardent leur place du début à la fin de l'opération : une fois le dernier
    // conflit résolu, le premier reste là, inactif. Abandonner ne prend jamais celle de Continuer.
    let resolve = (conflicts > 0 || project.resumable().is_some()).then(|| {
        let (git, editor) = (git.clone(), editor.clone());
        let button = Button::new("resoudre").small().w_full();
        let button = match conflicts {
            0 => button
                .outline()
                .icon(IconName::Check)
                .label(t("native.git.operation.resolved"))
                .disabled(true),
            count => {
                button
                    .primary()
                    .label(t_count("native.git.operation.resolve", count as i64, &[]))
            }
        };
        button.on_click(move |_, _, cx| super::open(&git, &editor, None, cx))
    });
    let actions = project.resumable().map(|operation| {
        let resume = continue_button(git, cx).small().w_full();
        // Une seule action principale à la fois : la prochaine étape.
        let resume = if conflicts == 0 {
            resume.primary()
        } else {
            resume
        };
        let abort = abort_button(git, operation, cx).small().ghost().w_full();
        [resume, abort.text_color(color(roles.failure))]
    });
    let attention = color(roles.attention);
    Some(
        v_flex()
            .flex_none()
            .mx(SPACE_SM)
            .my(SPACE_XS)
            .p(SPACE_MD)
            .gap(SPACE_SM)
            .rounded(px(f32::from(RADIUS_CARD)))
            .bg(color(roles.attention_bg))
            .child(
                h_flex()
                    .gap(SPACE_SM)
                    .text_color(attention)
                    .child(Icon::new(IconName::GitMerge).small().flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            // Deux lignes quel que soit le texte, qui change avec les conflits : les boutons ne
            // bougent pas. Plus long (grande police), il défile.
            .children(next_step(project).map(|text| {
                div()
                    .id("prochaine-etape")
                    .flex_none()
                    .line_height(rems(1.4))
                    .h(rems(2.8))
                    .overflow_y_scroll()
                    .child(text)
            }))
            .children(resolve)
            .children(actions.into_iter().flatten()),
    )
}

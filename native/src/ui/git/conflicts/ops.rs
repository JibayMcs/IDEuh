//! Opération arrêtée sur un conflit : la reprendre, l'abandonner, et résoudre ses fichiers. Le
//! bandeau est commun au panneau des modifications et à la page des conflits.

use std::path::Path;

use gpui::{
    App, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex};
use ideuh_core::git::{ChangeKind, FileChange};
use ideuh_core::git_cli::{git_abort, git_mark_resolved, git_take_side};
use ideuh_core::git_model::messages::{
    GitOp, Refusal, is_resumable, operation_banner, operation_label,
};
use ideuh_core::git_rebase::{RebaseOutcome, git_continue};

use crate::editor::EditorView;
use crate::ui::git::{GitProject, Question, named};
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;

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

/// Bandeau de l'opération en cours : la continuer, l'abandonner. `resolve` : bouton qui mène à la
/// page des conflits, là où l'on n'y est pas.
pub(in crate::ui::git) fn banner(
    git: &Entity<GitProject>,
    resolve: Option<&Entity<EditorView>>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let project = git.read(cx);
    let operation = project.status().operation.as_deref();
    let conflicts = project.conflicted().next().is_some();
    if operation.is_none() && !(conflicts && resolve.is_some()) {
        return None;
    }
    let text = match operation {
        Some(operation) => operation_banner(operation, lang()).into(),
        // Une mise de côté réappliquée laisse des conflits sans opération en cours.
        None => t("conflicts.title"),
    };
    let busy = project.busy().is_some();
    let resumable = project.resumable().is_some();
    let theme = cx.theme();
    let resolve = resolve.filter(|_| conflicts).map(|editor| {
        let (git, editor) = (git.clone(), editor.clone());
        Button::new("resoudre")
            .xsmall()
            .primary()
            .label(t("conflicts.open"))
            .on_click(move |_, _, cx| super::open(&git, &editor, None, cx))
    });
    let actions = resumable.then(|| {
        let (resumed, aborted) = (git.clone(), git.clone());
        h_flex()
            .flex_none()
            .gap_1()
            .child(
                Button::new("continuer")
                    .xsmall()
                    .label(t("git.continue.button"))
                    .tooltip(t("git.continue.title"))
                    .disabled(busy || conflicts)
                    .on_click(move |_, window, cx| {
                        resumed.update(cx, |git, cx| git.resume(window, cx));
                    }),
            )
            .child(
                Button::new("abandonner")
                    .xsmall()
                    .danger()
                    .label(t("git.abort.button"))
                    .disabled(busy)
                    .on_click(move |_, window, cx| ask_abort(&aborted, window, cx)),
            )
    });
    let text = h_flex()
        .flex_1()
        // Dans un volet étroit, les boutons passent dessous au lieu d'écraser le texte.
        .min_w(px(200.))
        .gap_2()
        .child(
            Icon::new(IconName::TriangleAlert)
                .small()
                .flex_none()
                .text_color(theme.warning),
        )
        .child(div().flex_1().min_w_0().child(text));
    Some(
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .px_2()
            .py_1()
            .bg(theme.muted)
            .text_sm()
            .child(text)
            .child(h_flex().gap_1().children(resolve).children(actions)),
    )
}

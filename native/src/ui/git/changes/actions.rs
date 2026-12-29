//! Actions du panneau. Les écritures passent par [`GitProject::run`] : le `git` du système, une
//! opération à la fois.

use std::collections::BTreeSet;
use std::path::Path;

use gpui::{AppContext, ClipboardItem, Context, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::git::{ChangeKind, Ignored, git_ignore_path};
use ideuh_core::git_cli::{
    Hunk, git_commit, git_fetch, git_generate_cancel, git_generate_message, git_last_message,
    git_pull, git_push, git_revert_hunk, git_rollback,
};
use ideuh_core::git_model::draft::Draft;
use ideuh_core::git_model::messages::{self, GitOp, Refusal};

use super::ChangesView;
use super::stash::StashView;
use crate::app::commands::OpenFile;
use crate::ui::git::diff::{self, Source};
use crate::ui::git::{GitProject, Question, conflicts, named, rebase};
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t, t_with};

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Ce qui a été ignoré, et où ; un fichier déjà suivi ne l'est pas vraiment.
pub fn ignored_notice(ignored: &Ignored) -> Notification {
    let values = [
        ("pattern", ignored.pattern.as_str()),
        ("file", name_of(&ignored.file)),
    ];
    if ignored.tracked {
        Notification::warning(t_with("files.ignoredTracked", &values))
    } else {
        Notification::success(t_with("files.ignored", &values))
    }
}

impl ChangesView {
    fn refuse(&self, refusal: Refusal, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::warning(refusal.message(lang())), cx);
    }

    // -----------------------------------------------------------------------
    // Fichiers cochés
    // -----------------------------------------------------------------------

    pub(super) fn is_checked(&self, path: &str) -> bool {
        self.draft.as_ref().is_none_or(|d| d.is_checked(path))
    }

    /// Fichiers cochés parmi ceux affichés, et parmi ceux que le filtre masque.
    pub(super) fn checked_count(&self, cx: &Context<Self>) -> (usize, usize) {
        let changes = self.git.read(cx).changes();
        let all = changes.iter().filter(|c| self.is_checked(&c.path)).count();
        let shown = self.shown(cx).into_iter().filter_map(|i| changes.get(i));
        let shown = shown.filter(|c| self.is_checked(&c.path)).count();
        (shown, all - shown)
    }

    pub fn set_checked(&mut self, path: &str, on: bool, cx: &mut Context<Self>) {
        // Choisi par l'utilisateur : la fin du conflit n'y changera rien.
        self.set_aside.remove(path);
        self.edit(|draft| draft.set_checked(path, on), cx);
    }

    /// Décoche les fichiers qui entrent en conflit, et recoche ceux qui en sortent s'ils l'étaient
    /// avant. Un fichier en conflit coché par l'utilisateur le reste.
    pub(super) fn follow_conflicts(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let Some(draft) = self.draft.as_mut().filter(|d| Some(d.root()) == git.dir()) else {
            return;
        };
        let now: BTreeSet<String> = git.conflicted().map(|c| c.path.clone()).collect();
        for path in now.difference(&self.conflicted) {
            if draft.is_checked(path) {
                draft.set_checked(path, false);
                self.set_aside.insert(path.clone());
            }
        }
        for path in self.conflicted.difference(&now) {
            if self.set_aside.remove(path) {
                draft.set_checked(path, true);
            }
        }
        self.conflicted = now;
    }

    /// Coche tout ce qui est affiché, ou le décoche si tout l'était. Un fichier en conflit ne se coche qu'un par un.
    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let changes = self.git.read(cx).changes();
        let shown = self.shown(cx).into_iter().filter_map(|i| changes.get(i));
        let (conflicted, others): (Vec<_>, Vec<_>) =
            shown.partition(|c| c.kind == ChangeKind::Conflicted);
        let on = others.iter().any(|c| !self.is_checked(&c.path));
        let conflicted = conflicted
            .into_iter()
            .filter(|c| !on && self.is_checked(&c.path));
        let paths: Vec<String> = others
            .iter()
            .copied()
            .chain(conflicted)
            .map(|c| c.path.clone())
            .collect();
        self.edit(
            |draft| {
                for path in &paths {
                    draft.set_checked(path, on);
                }
            },
            cx,
        );
    }

    // -----------------------------------------------------------------------
    // Commit
    // -----------------------------------------------------------------------

    /// Un commit est en cours : son message ne se modifie plus.
    pub(super) fn committing(&self, cx: &Context<Self>) -> bool {
        matches!(self.git.read(cx).busy(), Some(GitOp::Commit | GitOp::Amend))
    }

    /// Pourquoi l'état du dépôt empêche tout commit ; affiché à côté des boutons.
    pub(super) fn blocked(&self, cx: &Context<Self>) -> Option<Refusal> {
        let draft = self.draft.as_ref()?;
        draft.can_commit(self.git.read(cx).status()).err()
    }

    /// Ouvre la page qui explique ce qui bloque le commit.
    pub fn explain(&mut self, cx: &mut Context<Self>) {
        conflicts::explain(&self.git, &self.editor, cx);
    }

    pub(super) fn can_commit(&self, cx: &Context<Self>) -> bool {
        let git = self.git.read(cx);
        let ready = self.generating.is_none() && git.busy().is_none();
        let draft = self.draft.as_ref();
        ready && draft.is_some_and(|d| d.commit_request(git.status()).is_ok())
    }

    /// Commit des fichiers cochés, suivi d'un push si `push`.
    pub fn commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating.is_some() {
            return;
        }
        let Some(draft) = &self.draft else {
            return;
        };
        let request = match draft.commit_request(self.git.read(cx).status()) {
            Ok(request) => request,
            Err(refusal) => return self.refuse(refusal, window, cx),
        };
        let root = draft.root().to_string();
        let sent = request.message.clone();
        let op = if request.amend {
            GitOp::Amend
        } else {
            GitOp::Commit
        };
        let Some(held) = self.git.update(cx, |git, cx| {
            git.hold_in(Some(root.clone()), op.clone(), window, cx)
        }) else {
            return;
        };
        // Gardée jusqu'au push : rien ne passe entre les deux, et il part du dossier du commit.
        let kept = push.then(|| held.clone());
        let committing = self.git.update(cx, |git, cx| {
            let work = |core, dir: String| async move {
                let partial = Some(request.partial);
                git_commit(
                    &core,
                    &dir,
                    request.message,
                    request.paths,
                    request.amend,
                    partial,
                )
                .await
            };
            git.run_held(held, op.clone(), work, window, cx)
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(summary) = committing.await else {
                // Pas de push : la file se libère, et ce qui l'attendait doit le voir.
                drop(kept);
                let _ = this.update(cx, |this, cx| this.git.update(cx, |_, cx| cx.notify()));
                return;
            };
            let pushing = this.update_in(cx, |this, window, cx| {
                this.committed(&root, &sent, window, cx);
                kept.map(|held| {
                    this.git.update(cx, |git, cx| {
                        let work =
                            |core, dir: String| async move { git_push(&core, &dir, false).await };
                        git.run_held(held, GitOp::Push, work, window, cx)
                    })
                })
            });
            let pushed = match pushing {
                Ok(Some(pushing)) => pushing.await,
                Ok(None) => None,
                Err(_) => return,
            };
            // Push refusé : le commit, lui, est fait, et c'est dit aussi.
            let text = match pushed {
                Some(output) => Some(messages::commit_and_push_done(lang(), &summary, &output)),
                None => op.done(lang(), &summary),
            };
            let _ = cx.update(|window, cx| {
                if let Some(text) = text {
                    window.push_notification(Notification::success(text), cx);
                }
            });
        })
        .detach();
    }

    fn committed(&mut self, root: &str, sent: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.as_ref().map(Draft::root) != Some(root) {
            return;
        }
        // L'état du dossier du commit, même si les vues viennent d'en changer.
        let status = self.git.read(cx).status_in(root);
        let changes = status.map_or(&[][..], |status| &status.changes);
        if let Some(draft) = &mut self.draft {
            draft.committed(sent, changes);
        }
        self.edit(|_| {}, cx);
        self.show_message(window, cx);
    }

    /// Coche ou décoche l'amend ; le message du dernier commit remplit un champ vide.
    pub fn set_amend(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut empty = false;
        self.edit(|draft| empty = draft.set_amend(on), cx);
        self.show_message(window, cx);
        let Some(root) = self.draft.as_ref().map(|d| d.root().to_string()) else {
            return;
        };
        if !empty {
            return;
        }
        let core = self.git.read(cx).core(cx);
        let dir = root.clone();
        let reading = executor::spawn(async move { git_last_message(&core, &dir).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(message) => {
                    if this.draft.as_ref().map(Draft::root) == Some(root.as_str()) {
                        this.edit(|draft| draft.fill_last_message(message), cx);
                        this.show_message(window, cx);
                    }
                }
                Err(error) => window.push_notification(Notification::error(error), cx),
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Rédaction du message
    // -----------------------------------------------------------------------

    /// Fait rédiger le message par l'assistant, d'après le diff des fichiers cochés.
    pub fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating.is_some() {
            return;
        }
        let git = self.git.read(cx);
        let Some(draft) = &self.draft else {
            return;
        };
        let paths = match draft.paths_to_describe(git.changes()) {
            Ok(paths) => paths,
            Err(refusal) => return self.refuse(refusal, window, cx),
        };
        let (core, amend) = (git.core(cx), draft.amend());
        let root = draft.root().to_string();
        self.generations += 1;
        let number = self.generations;
        self.generating = Some((number, root.clone()));
        self.show_placeholder(window, cx);
        cx.notify();
        let dir = root.clone();
        let writing =
            executor::spawn(async move { git_generate_message(&core, &dir, paths, amend).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(writing.await);
            let _ = this.update_in(cx, |this, window, cx| {
                // Annulée : son résultat n'intéresse plus personne.
                if this.generating.as_ref().map(|(n, _)| *n) != Some(number) {
                    return;
                }
                this.generating = None;
                this.show_placeholder(window, cx);
                match result {
                    Ok(generated) => {
                        if this.draft.as_ref().map(Draft::root) == Some(root.as_str()) {
                            this.edit(|draft| draft.message = generated.message, cx);
                            this.show_message(window, cx);
                        }
                        if generated.truncated {
                            let note = Notification::info(t("git.generate.truncated"));
                            window.push_notification(note, cx);
                        }
                    }
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn cancel_generation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, root)) = self.generating.take() {
            git_generate_cancel(&root);
            self.show_placeholder(window, cx);
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Fichiers
    // -----------------------------------------------------------------------

    pub(super) fn open_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let file = OpenFile {
            path: path.into(),
            position: None,
        };
        self.workspace.update(cx, |_, cx| cx.emit(file));
    }

    /// Clic sur un fichier : son diff ; en conflit, la page qui le résout.
    pub(in crate::ui::git) fn show(&mut self, path: &str, cx: &mut Context<Self>) {
        let kind = self.git.read(cx).change(path).map(|c| c.kind);
        if kind == Some(ChangeKind::Conflicted) {
            conflicts::open(&self.git, &self.editor, Some(path.to_string()), cx);
        } else {
            self.show_diff(path, cx);
        }
    }

    /// Diff d'un fichier modifié avec HEAD ; rien pour un autre.
    pub fn show_diff(&mut self, path: &str, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let (Some(change), Some(dir)) = (git.change(path), git.dir()) else {
            return;
        };
        let source = Source::working(dir.into(), path.into(), change.old_path.clone());
        self.git.update(cx, |git, cx| git.view(path, cx));
        diff::open(&self.git, Some(cx.weak_entity()), source, cx);
    }

    pub(super) fn rebase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        rebase::open(&self.git, None, window, cx);
    }

    pub(super) fn copy(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Ramène un fichier à HEAD, après confirmation ; un nouveau fichier va à la corbeille.
    pub fn rollback(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.git.read(cx).change(path) else {
            return;
        };
        let paths: Vec<String> = std::iter::once(&change.path)
            .chain(&change.old_path)
            .cloned()
            .collect();
        // Comme pour un bloc : le texte non enregistré ne doit pas survivre à l'annulation, sous
        // l'ancien nom d'un fichier renommé non plus.
        if paths.iter().any(|path| self.has_unsaved_text(path, cx)) {
            return self.refuse(Refusal::Unsaved, window, cx);
        }
        let names = named(paths.iter().map(Path::new)).unwrap_or_default();
        let text = format!("{names}\n\n{}", t("git.rollback.details"));
        let mut question =
            Question::new(t("git.rollback.title"), text.into(), t("git.rollback.ok"));
        question.refuse = t("git.rollback.keep");
        self.git.update(cx, |git, cx| {
            git.ask(question, window, cx, move |git, window, cx| {
                let paths = paths.clone();
                let work = |core, dir: String| async move {
                    git_rollback(&core, &dir, paths).await?;
                    Ok(String::new())
                };
                git.perform(GitOp::Rollback, work, window, cx);
            });
        });
    }

    /// Le fichier a, dans l'éditeur, des modifications que Git ne voit pas.
    fn has_unsaved_text(&self, path: &str, cx: &Context<Self>) -> bool {
        self.editor.read(cx).is_dirty(Path::new(path))
    }

    pub(in crate::ui::git) fn excluded_hunks(&self, path: &str) -> &[Hunk] {
        self.draft.as_ref().map_or(&[], |d| d.excluded_hunks(path))
    }

    /// Inclut ou écarte un bloc du prochain commit.
    pub(in crate::ui::git) fn toggle_hunk(
        &mut self,
        path: &str,
        hunk: Hunk,
        cx: &mut Context<Self>,
    ) {
        self.edit(|draft| draft.toggle_hunk(path, hunk), cx);
    }

    /// Blocs relus d'un fichier : ceux écartés qui n'existent plus sont oubliés.
    pub(in crate::ui::git) fn hunks_read(
        &mut self,
        path: &str,
        current: &[Hunk],
        cx: &mut Context<Self>,
    ) {
        let known = |hunk: &Hunk| current.contains(hunk);
        if !self.excluded_hunks(path).iter().all(known) {
            self.edit(|draft| draft.retain_hunks(path, current), cx);
        }
    }

    /// Annule un bloc dans le fichier, après confirmation ; le reste de ses modifications est gardé.
    pub(in crate::ui::git) fn revert_hunk(
        &mut self,
        path: &str,
        hunk: Hunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_unsaved_text(path, cx) {
            return self.refuse(Refusal::Unsaved, window, cx);
        }
        let line = hunk.new_start.to_string();
        let path = path.to_string();
        let question = Question::new(
            t("git.hunks.revert"),
            t_with("git.hunks.revertConfirm", &[("line", &line)]),
            t("git.hunks.revert"),
        );
        self.git.update(cx, |git, cx| {
            git.ask(question, window, cx, move |git, window, cx| {
                let path = path.clone();
                let work = |core, dir: String| async move {
                    git_revert_hunk(&core, &dir, path, hunk).await?;
                    Ok(String::new())
                };
                git.perform(GitOp::Rollback, work, window, cx);
            });
        });
    }

    /// Ajoute le chemin au `.gitignore` du dépôt, ou à `.git/info/exclude` (`local`).
    pub fn ignore(&mut self, path: &str, local: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (core, path) = (self.git.read(cx).core(cx), path.to_string());
        let work = executor::spawn(async move { git_ignore_path(&core, path, local).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(work.await);
            let _ = this.update_in(cx, |this, window, cx| {
                let note = match result {
                    Ok(ignored) => ignored_notice(&ignored),
                    Err(error) => Notification::error(error),
                };
                window.push_notification(note, cx);
                this.git.update(cx, |git, cx| git.refresh(cx));
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Dépôt distant et mises de côté
    // -----------------------------------------------------------------------

    pub fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.update(cx, |git, cx| {
            let work = |core, dir: String| async move {
                git_fetch(&core, &dir).await?;
                Ok(String::new())
            };
            git.perform(GitOp::Fetch, work, window, cx);
        });
    }

    pub fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.update(cx, |git, cx| {
            git.warned(window, cx, |git, window, cx| {
                let work = |core, dir: String| async move { git_pull(&core, &dir).await };
                git.perform(GitOp::Pull, work, window, cx);
            });
        });
    }

    /// Pousse la branche ; `force` remplace la branche distante (`--force-with-lease`), après
    /// confirmation.
    pub fn push(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let push = move |git: &mut GitProject,
                         window: &mut Window,
                         cx: &mut Context<GitProject>| {
            let work = move |core, dir: String| async move { git_push(&core, &dir, force).await };
            git.perform(GitOp::Push, work, window, cx);
        };
        self.git.update(cx, |git, cx| {
            if !force {
                return push(git, window, cx);
            }
            let question = Question::new(
                t("git.remote.forceTitle"),
                t("git.remote.forceMessage"),
                t("git.remote.forceOk"),
            );
            git.ask(question, window, cx, push);
        });
    }

    /// Met de côté toutes les modifications, fichiers non suivis compris, et montre la liste.
    pub fn stash_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash.is_none() {
            self.toggle_stash(window, cx);
        }
        if let Some(stash) = self.stash.clone() {
            stash.update(cx, |stash, cx| stash.push(window, cx));
        }
    }

    /// Place le curseur dans le message du commit.
    pub fn focus_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    pub fn open_branches(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.branches
            .update(cx, |branches, cx| branches.toggle(true, window, cx));
    }

    pub fn toggle_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stash = match self.stash.take() {
            Some(_) => None,
            None => {
                let git = self.git.clone();
                Some(cx.new(|cx| StashView::new(git, window, cx)))
            }
        };
        cx.notify();
    }
}

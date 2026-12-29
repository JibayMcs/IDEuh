//! Actions du panneau : sur un commit, sur un de ses fichiers, et annotations d'un fichier.

use std::path::Path;

use gpui::{AppContext, ClipboardItem, Context, Focusable, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::git::CommitInfo;
use ideuh_core::platform::Slash;

use super::blame::BlameView;
use super::commit_diff::{CommitDiff, Source};
use super::{Form, HistoryView, New};
use crate::ui::git::GitProject;
use crate::ui::i18n::t;

impl HistoryView {
    pub(super) fn commit(&self, id: &str) -> Option<&CommitInfo> {
        self.commits.iter().find(|c| c.id == id)
    }

    pub(super) fn copy(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Agit sur le dépôt affiché.
    pub(super) fn act(
        &mut self,
        action: impl FnOnce(&mut GitProject, &mut Window, &mut Context<GitProject>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.update(cx, |git, cx| action(git, window, cx));
    }

    pub(super) fn revert(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(commit) = self.commit(id) else {
            return;
        };
        let (id, summary) = (commit.id.clone(), commit.summary.clone());
        self.act(
            move |git, window, cx| git.revert(id, &summary, window, cx),
            window,
            cx,
        );
    }

    pub(super) fn cherry_pick(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(commit) = self.commit(id) else {
            return;
        };
        let (id, summary) = (commit.id.clone(), commit.summary.clone());
        self.act(
            move |git, window, cx| git.cherry_pick(id, &summary, window, cx),
            window,
            cx,
        );
    }

    // -----------------------------------------------------------------------
    // Branche ou tag sur un commit
    // -----------------------------------------------------------------------

    /// Demande le nom de la branche ou du tag à créer sur un commit.
    pub(super) fn start(
        &mut self,
        new: New,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = self.commit(id) else {
            return;
        };
        self.form = Some(Form {
            new,
            commit: commit.id.clone(),
            short: commit.short.clone(),
        });
        let placeholder = t(match new {
            New::Branch => "git.branch.namePlaceholder",
            New::Tag => "history.tagPlaceholder",
        });
        self.name.update(cx, |name, cx| {
            name.set_placeholder(placeholder, window, cx);
            name.set_value("", window, cx);
            name.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn cancel_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Crée la branche, et bascule dessus, ou le tag.
    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let Some(Form { new, commit, .. }) = self.form.take() else {
            return;
        };
        self.focus_handle(cx).focus(window, cx);
        self.act(
            move |git, window, cx| match new {
                New::Branch => git.create_branch(name, Some(commit), true, window, cx),
                New::Tag => git.create_tag(name, commit, window, cx),
            },
            window,
            cx,
        );
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Fichiers
    // -----------------------------------------------------------------------

    /// Montre ce que le commit ouvert change dans son fichier d'indice `index`.
    pub(super) fn show_diff(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let Some(details) = &self.details else {
            return;
        };
        let files = details.files.as_ref().and_then(|files| files.as_ref().ok());
        let (Some(file), Some(dir)) = (files.and_then(|files| files.get(index)), git.dir()) else {
            return;
        };
        let short = self.commit(&details.id).map(|c| c.short.as_str());
        let title = format!("{} · {}", file.rel_path, short.unwrap_or_default());
        let source = Source {
            dir: dir.to_string(),
            commit: details.id.clone(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
        };
        let core = git.core(cx);
        let view = cx.new(|cx| CommitDiff::new(core, source, cx));
        CommitDiff::open(view, title.into(), window, cx);
    }

    /// Montre les annotations d'un fichier.
    pub fn annotate(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.git.read(cx).repo_of(path) else {
            window.push_notification(Notification::warning(t("git.notRepo")), cx);
            return;
        };
        let dir = repo.dir.clone();
        let relative = path.strip_prefix(&dir).unwrap_or(path).slash();
        let title = SharedString::from(relative);
        let editor = self.editor.read(cx);
        let unsaved = editor.path() == Some(path) && editor.is_modified();
        let (git, path) = (self.git.clone(), path.slash());
        let view = cx.new(|cx| BlameView::new(git, dir, path, unsaved, cx));
        BlameView::open(view, title, window, cx);
    }
}

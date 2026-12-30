//! Actions du panneau : sur un commit, sur un de ses fichiers, et annotations d'un fichier.

use std::path::Path;

use gpui::{AppContext, ClipboardItem, Context, ScrollStrategy, Window};
use ideuh_core::git::CommitInfo;

use super::{Form, HistoryView, New};
use crate::ui::git::diff::{self, DiffPage, Source};
use crate::ui::git::{GitProject, rebase};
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

    /// Rebase interactif de la branche courante jusqu'à ce commit compris.
    pub(super) fn rebase(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        rebase::open(&self.git, Some(id.to_string()), window, cx);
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
        self.list_focus.focus(window, cx);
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
        self.list_focus.focus(window, cx);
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

    /// Ce que le commit actif change dans son fichier d'indice `index`.
    fn changed(&self, index: usize, cx: &Context<Self>) -> Option<Source> {
        let details = self.details.as_ref()?;
        let file = details.files.as_ref()?.as_ref().ok()?.get(index)?;
        let short = self.commit(&details.id).map(|c| c.short.as_str());
        Some(Source::commit(
            self.git.read(cx).dir()?.to_string(),
            &details.id,
            short.unwrap_or_default(),
            file.path.clone(),
            file.old_path.clone(),
        ))
    }

    /// Fichier du commit actif à montrer d'abord : celui dont on lit l'historique, sous son nom
    /// d'alors ou d'avant ; sinon le premier.
    pub(super) fn wanted_file(&self) -> usize {
        let files = self.details.as_ref().and_then(|d| d.files.as_ref());
        let (Some(Ok(files)), Some(wanted)) = (files, &self.file) else {
            return 0;
        };
        let renamed = || {
            let mut files = files.iter();
            files.position(|file| file.old_path.as_ref() == Some(wanted))
        };
        let now = files.iter().position(|file| file.path == *wanted);
        now.or_else(renamed).unwrap_or(0)
    }

    /// Montre, sous la liste, le diff d'un fichier du commit actif.
    pub(super) fn show_changed(&mut self, index: usize, cx: &mut Context<Self>) {
        let source = self.changed(index, cx);
        let git = self.git.clone();
        let diff = source.map(|source| cx.new(|cx| DiffPage::new(git, None, source, cx)));
        if let Some(details) = &mut self.details {
            details.file = index;
            details.diff = diff;
        }
        self.files_scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Ouvre le diff du fichier montré dans son propre onglet.
    pub(super) fn open_diff(&mut self, cx: &mut Context<Self>) {
        let shown = self.details.as_ref().map(|details| details.file);
        if let Some(source) = shown.and_then(|index| self.changed(index, cx)) {
            diff::open(&self.git, None, source, cx);
        }
    }

    /// Montre ou masque les annotations d'un fichier ouvert, dans la marge de l'éditeur.
    pub fn annotate(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.blame
            .update(cx, |blame, cx| blame.toggle(path, window, cx));
    }
}

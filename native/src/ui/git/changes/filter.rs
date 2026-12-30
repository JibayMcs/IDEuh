//! Filtre « seulement cette conversation » : le panneau ne montre que les fichiers modifiés par la
//! conversation active. Il est retenu d'une session à l'autre (`ideuh.changesFilter`, clé reprise de
//! la version Tauri). Un fichier coché mais masqué part quand même dans le commit : le panneau le
//! dit.

use std::collections::HashSet;

use gpui::{Context, Entity, SharedString, Subscription, Task, WeakEntity};
use ideuh_core::core::executor;
use ideuh_core::git::{ChangeKind, FileChange};
use ideuh_core::local_store;
use ideuh_core::platform::Slash;

use super::ChangesView;
use crate::ui::conversations::ConversationsView;
use crate::ui::git::diff::{self, Source};
use crate::ui::graph::flatten;

#[derive(Default)]
pub(super) struct Filter {
    conversations: Option<WeakEntity<ConversationsView>>,
    /// `None` tant qu'il n'est ni lu ni choisi.
    on: Option<bool>,
    saving: Option<Task<()>>,
    _changes: Option<Subscription>,
}

/// Ce que le filtre laisse voir.
pub(super) enum Kept {
    All,
    Loading,
    Failed(SharedString),
    Only(HashSet<String>),
}

impl Kept {
    fn keeps(&self, change: &FileChange) -> bool {
        match self {
            Self::All => true,
            Self::Loading | Self::Failed(_) => false,
            Self::Only(paths) => {
                let old = change.old_path.as_ref();
                paths.contains(&change.path) || old.is_some_and(|old| paths.contains(old))
            }
        }
    }
}

impl ChangesView {
    /// Relie le panneau à celui des conversations, et reprend le filtre retenu.
    pub fn set_conversations(
        &mut self,
        conversations: &Entity<ConversationsView>,
        cx: &mut Context<Self>,
    ) {
        self.filter.conversations = Some(conversations.downgrade());
        self.filter._changes = Some(cx.observe(conversations, |_, _, cx| cx.notify()));
        let core = self.git.read(cx).core(cx);
        let reading = executor::spawn_blocking(move || local_store::changes_filter(&core));
        cx.spawn(async move |this, cx| {
            let found = flatten(reading.await).unwrap_or_else(|e| {
                eprintln!("[ideuh] filtre des modifications non retrouvé : {e}");
                None
            });
            let _ = this.update(cx, |this, cx| {
                // Choisi entre-temps : ce choix l'emporte.
                if let (Some(on), None) = (found, this.filter.on) {
                    this.apply_filter(on, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn is_filtered(&self) -> bool {
        self.filter.on.unwrap_or(false)
    }

    pub(super) fn toggle_filter(&mut self, cx: &mut Context<Self>) {
        let on = !self.is_filtered();
        self.apply_filter(on, cx);
        let core = self.git.read(cx).core(cx);
        let previous = self.filter.saving.take();
        // L'une après l'autre : la dernière enregistrée est la plus récente.
        self.filter.saving = Some(cx.background_executor().spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            let save = move || local_store::save_changes_filter(&core, on);
            if let Err(e) = flatten(executor::spawn_blocking(save).await) {
                eprintln!("[ideuh] filtre des modifications non enregistré : {e}");
            }
        }));
    }

    fn apply_filter(&mut self, on: bool, cx: &mut Context<Self>) {
        self.filter.on = Some(on);
        if let Some(conversations) = &self.filter.conversations {
            let _ = conversations.update(cx, |view, cx| view.follow_files(on, cx));
        }
        cx.notify();
    }

    /// Titre de la conversation sur laquelle porte le filtre.
    pub(super) fn filter_title(&self, cx: &Context<Self>) -> Option<String> {
        let view = self.filter.conversations.as_ref()?.upgrade()?;
        Some(view.read(cx).filter_conversation()?.title.clone())
    }

    /// Sans conversation, il n'y a rien à filtrer : tout est montré.
    pub(super) fn kept(&self, cx: &Context<Self>) -> Kept {
        let view = self.filter.conversations.as_ref();
        let Some(view) = view
            // Tout ce que montre une tâche suivie vient d'elle.
            .filter(|_| self.is_filtered() && self.git.read(cx).focused().is_none())
            .and_then(WeakEntity::upgrade)
        else {
            return Kept::All;
        };
        let view = view.read(cx);
        let Some(conversation) = view.filter_conversation() else {
            return Kept::All;
        };
        let files = view.files_of(&conversation.id);
        match files.and_then(|files| files.result.as_ref()) {
            None => Kept::Loading,
            Some(Err(error)) => Kept::Failed(error.clone()),
            Some(Ok(files)) => Kept::Only(files.iter().map(|f| f.path.clone()).collect()),
        }
    }

    /// Fichiers affichés, par leur rang parmi les modifications : ceux en conflit d'abord.
    pub(super) fn shown(&self, cx: &Context<Self>) -> Vec<usize> {
        let kept = self.kept(cx);
        let changes = self.git.read(cx).changes().iter().enumerate();
        let shown = changes.filter(|(_, change)| kept.keeps(change));
        let (mut conflicted, others): (Vec<_>, Vec<_>) =
            shown.partition(|(_, change)| change.kind == ChangeKind::Conflicted);
        conflicted.extend(others);
        conflicted.into_iter().map(|(index, _)| index).collect()
    }

    /// Diff d'un fichier entre le début d'une conversation et maintenant.
    pub(in crate::ui) fn show_conversation_diff(
        &mut self,
        id: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.workspace.read(cx).root().map(|root| root.slash()) else {
            return;
        };
        let repo = self.git.read(cx).repo_of(path.as_ref());
        let dir = repo.map_or_else(|| root.clone(), |repo| repo.dir.clone());
        let source = Source::conversation(dir, root, id.into(), path.into());
        diff::open(&self.git, None, source, cx);
    }
}

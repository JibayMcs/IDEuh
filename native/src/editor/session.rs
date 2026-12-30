//! Onglets de fichiers retrouvés à la réouverture du projet, dans la session qu'écrivait aussi la
//! version Tauri (`ideuh_core::local_store`).

use std::path::PathBuf;

use gpui::{App, Context, Window};
use ideuh_core::core::executor;
use ideuh_core::local_store::{self, EditorTabs};
use ideuh_core::platform::Slash;

use super::area::EditorView;
use crate::app::Status;

impl EditorView {
    /// Racine du projet, telle que la version Tauri la nommait dans ses données.
    fn root(&self, cx: &App) -> Option<String> {
        let workspace = self.workspace.read(cx);
        let root = workspace.root()?.to_string_lossy().into_owned();
        (*workspace.status() == Status::Ready).then_some(root)
    }

    /// Rouvre les onglets de la dernière session, une fois le projet ouvert. Seul le fichier
    /// affiché est lu ; les autres le seront quand on ira les voir.
    pub(super) fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restored || self.restoring.is_some() {
            return;
        }
        let Some(root) = self.root(cx) else { return };
        let core = self.core.clone();
        let reading = executor::spawn_blocking(move || local_store::editor_tabs(&core, &root));
        self.restoring = Some(cx.spawn_in(window, async move |this, cx| {
            let found = match reading.await {
                Ok(Ok(found)) => found,
                Ok(Err(e)) => {
                    eprintln!("[ideuh] onglets de l'éditeur non retrouvés : {e}");
                    EditorTabs::default()
                }
                Err(_) => EditorTabs::default(),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.restoring = None;
                this.restored = true;
                // Un fichier demandé entre-temps reste affiché, après les autres.
                let asked = this.tabs.iter().len() > 0;
                let mut ids = Vec::new();
                for file in &found.files {
                    ids.push(this.tab_for(PathBuf::from(file), window, cx));
                }
                this.tabs.put_first(&ids);
                if !asked {
                    let shown = found.active.as_ref();
                    let index = shown.and_then(|path| found.files.iter().position(|f| f == path));
                    if let Some(id) = ids.get(index.unwrap_or(0)) {
                        this.activate(*id, window, cx);
                    }
                    // Rien n'a changé : rien à écrire.
                    this.saved = this.session();
                }
                this.changed(cx);
            });
        }));
    }

    fn session(&self) -> EditorTabs {
        EditorTabs {
            files: self.tabs.iter().map(|tab| tab.path.slash()).collect(),
            active: self.tabs.active().map(|tab| tab.path.slash()),
        }
    }

    /// Les onglets ont changé : redessine, et enregistre la session si elle est nouvelle.
    pub(super) fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.saving.is_some() || !self.restored || self.session() == self.saved {
            return;
        }
        let Some(root) = self.root(cx) else { return };
        let core = self.core.clone();
        // Une écriture à la fois : la dernière enregistrée est toujours la plus récente.
        self.saving = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let session = this.session();
                    let due = session != this.saved;
                    this.saved = session.clone();
                    if !due {
                        this.saving = None;
                    }
                    due.then_some(session)
                });
                let Ok(Some(session)) = next else { break };
                let (core, root) = (core.clone(), root.clone());
                let save = move || local_store::save_editor_tabs(&core, &root, &session);
                if let Ok(Err(e)) = executor::spawn_blocking(save).await {
                    eprintln!("[ideuh] onglets de l'éditeur non enregistrés : {e}");
                }
            }
        }));
    }
}

//! Derniers fichiers ouverts d'un projet, proposés par Ctrl+P sans saisie. Gardés dans sa session
//! (`recentFiles`), que la version Tauri partage.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Window};
use ideuh_core::core::{Core, executor};
use ideuh_core::local_store;
use ideuh_core::platform::Slash;

use crate::app::saver::Saver;
use crate::app::{Status, Workspace};
use crate::editor::{EditorView, Requested};

/// Fichiers gardés, comme la version Tauri.
const KEPT: usize = 30;

pub struct RecentFiles {
    workspace: Entity<Workspace>,
    /// Chemins complets, le plus récent en tête.
    files: Vec<String>,
    /// La session a été lue : avant, l'enregistrer effacerait ce qu'elle contient.
    read: bool,
    saver: Option<Saver<Vec<String>>>,
}

impl RecentFiles {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: &Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |this, _, cx| this.load(cx)).detach();
        cx.subscribe_in(editor, window, |this, editor, _: &Requested, _, cx| {
            if let Some(path) = editor.read(cx).path().map(Slash::slash) {
                this.opened(path);
            }
        })
        .detach();
        let mut this = Self {
            workspace,
            files: Vec::new(),
            read: false,
            saver: None,
        };
        this.load(cx);
        this
    }

    /// Lit la session, une fois le projet prêt.
    fn load(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        let Some(root) = workspace.root().filter(|_| ready).map(Slash::slash) else {
            return;
        };
        if self.saver.is_some() {
            return;
        }
        let core = workspace.core().clone();
        self.saver = Some(saver(core.clone(), root.clone()));
        let reading = executor::spawn_blocking(move || local_store::recent_files(&core, &root));
        cx.spawn(async move |this, cx| {
            let saved = match reading.await {
                Ok(Ok(saved)) => saved,
                // Illisible : l'écraser perdrait la session.
                Ok(Err(e)) => return eprintln!("[ideuh] fichiers récents non lus : {e}"),
                Err(_) => return,
            };
            let _ = this.update(cx, |this, _| {
                let early = !this.files.is_empty();
                for path in saved {
                    if !this.files.contains(&path) {
                        this.files.push(path);
                    }
                }
                this.files.truncate(KEPT);
                this.read = true;
                if early {
                    this.save();
                }
            });
        })
        .detach();
    }

    fn opened(&mut self, path: String) {
        if self.files.first() == Some(&path) {
            return;
        }
        self.files.retain(|other| *other != path);
        self.files.insert(0, path);
        self.files.truncate(KEPT);
        self.save();
    }

    fn save(&self) {
        if let (true, Some(saver)) = (self.read, &self.saver) {
            saver.save(self.files.clone());
        }
    }

    /// Chemins relatifs à `root` ; un fichier d'ailleurs n'y est pas.
    pub fn relative(&self, root: &Path) -> Vec<String> {
        let inside = |path: &String| Some(PathBuf::from(path).strip_prefix(root).ok()?.slash());
        self.files.iter().filter_map(inside).collect()
    }
}

fn saver(core: Core, root: String) -> Saver<Vec<String>> {
    Saver::new("fichiers récents", move |files: Vec<String>| {
        local_store::save_recent_files(&core, &root, &files)
    })
}

//! Derniers fichiers ouverts d'un projet, proposés par Ctrl+P sans saisie. Gardés dans sa session
//! (`recentFiles`), sous la clé de la version Tauri.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Window};
use ideuh_core::core::{Core, executor};
use ideuh_core::local_store;
use ideuh_core::platform::Slash;

use crate::app::saver::Saver;
use crate::app::{Status, Workspace};
use crate::editor::{EditorView, Requested};
use crate::ui::refactor::Renamed;

/// Fichiers gardés, comme la version Tauri.
const KEPT: usize = 30;

pub struct RecentFiles {
    workspace: Entity<Workspace>,
    /// Chemins complets, le plus récent en tête.
    files: Vec<String>,
    /// La session a été lue : avant, l'enregistrer effacerait ce qu'elle contient.
    read: bool,
    /// Renommages arrivés avant la lecture, à appliquer à ce qu'elle rendra.
    renamed_early: Vec<(PathBuf, PathBuf)>,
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
        cx.subscribe(&workspace, |this, _, renamed: &Renamed, _| {
            this.follow(&renamed.0);
        })
        .detach();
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
            renamed_early: Vec::new(),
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
        let reading = executor::spawn_blocking(move || {
            let saved = local_store::recent_files(&core, &root)?;
            // Regardés ici, hors du fil principal.
            let found = |path: String| {
                let there = Path::new(&path).exists();
                (path, there)
            };
            Ok::<_, ideuh_core::error::Error>(saved.into_iter().map(found).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let saved = match reading.await {
                Ok(Ok(saved)) => saved,
                // Illisible : l'écraser perdrait la session.
                Ok(Err(e)) => return eprintln!("[ideuh] fichiers récents non lus : {e}"),
                Err(_) => return,
            };
            let _ = this.update(cx, |this, _| {
                let mut changed = !this.files.is_empty();
                let renames = std::mem::take(&mut this.renamed_early);
                for (path, there) in saved {
                    let followed = follow(&path, &renames);
                    // Disparu sans avoir été renommé ici.
                    if !there && followed == path {
                        changed = true;
                        continue;
                    }
                    changed |= followed != path;
                    if !this.files.contains(&followed) {
                        this.files.push(followed);
                    }
                }
                this.files.truncate(KEPT);
                this.read = true;
                if changed {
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

    /// Des fichiers ou dossiers ont changé de place.
    fn follow(&mut self, renames: &[(PathBuf, PathBuf)]) {
        if !self.read {
            self.renamed_early.extend_from_slice(renames);
        }
        let mut followed: Vec<String> = Vec::with_capacity(self.files.len());
        for path in &self.files {
            let path = follow(path, renames);
            if !followed.contains(&path) {
                followed.push(path);
            }
        }
        if followed != self.files {
            self.files = followed;
            self.save();
        }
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

/// `path` après ces renommages, faits dans l'ordre.
fn follow(path: &str, renames: &[(PathBuf, PathBuf)]) -> String {
    let mut path = PathBuf::from(path);
    for (old, new) in renames {
        if let Ok(rest) = path.strip_prefix(old) {
            path = match rest.as_os_str().is_empty() {
                true => new.clone(),
                false => new.join(rest),
            };
        }
    }
    path.slash()
}

fn saver(core: Core, root: String) -> Saver<Vec<String>> {
    Saver::new("fichiers récents", move |files: Vec<String>| {
        local_store::save_recent_files(&core, &root, &files)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_files_follow_renames() {
        let renames = [
            (PathBuf::from("/p/a"), PathBuf::from("/p/b")),
            (PathBuf::from("/p/dir"), PathBuf::from("/p/other")),
        ];
        assert_eq!(follow("/p/a", &renames), "/p/b");
        assert_eq!(follow("/p/dir/c", &renames), "/p/other/c");
        assert_eq!(follow("/p/ab", &renames), "/p/ab");
    }
}

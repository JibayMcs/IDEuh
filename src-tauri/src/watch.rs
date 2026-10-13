//! Surveillance de fichiers, en ne gardant que les vraies modifications.
//!
//! Sous Linux, `notify` s'abonne aussi aux *ouvertures* (inotify `IN_OPEN`) : une simple
//! lecture déclenche un événement. Sans filtre, tout outil qui lit le projet (un serveur de
//! langage qui l'indexe, IDEuh qui relit un transcript…) provoque des rafraîchissements en
//! boucle. On écarte donc les événements d'accès, sauf la fermeture après écriture.
//!
//! Un projet se surveille dossier par dossier ([`watch_tree`]) : chaque dossier coûte un watch
//! inotify, et la limite système (souvent 65 536, partagée par toutes les applications) est
//! vite atteinte par les `node_modules` et `target` de chaque worktree d'agent.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use notify::event::{AccessKind, AccessMode, MetadataKind, ModifyKind};
use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::error::{Error, Result};

type Debounced = Debouncer<RecommendedWatcher, RecommendedCache>;

/// Garde de surveillance : la relâcher arrête la surveillance.
pub struct Watcher {
    _tree: Arc<Mutex<Tree>>,
}

/// Dossiers surveillés d'une arborescence et le critère qui écarte les autres.
struct Tree {
    debouncer: Option<Debounced>,
    skip: Box<dyn FnMut(&Path) -> bool + Send>,
    watched: HashSet<PathBuf>,
    /// Limite de watches atteinte : on garde ceux posés, sans en demander d'autres.
    full: bool,
}

impl Tree {
    /// Surveille `dir` et ses sous-dossiers retenus, chacun sans récursion.
    fn add(&mut self, dir: &Path) -> notify::Result<()> {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            if self.full || self.watched.contains(&d) || (self.skip)(&d) {
                continue;
            }
            let Some(debouncer) = self.debouncer.as_mut() else {
                return Ok(());
            };
            match debouncer.watch(&d, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.watched.insert(d.clone());
                }
                Err(e) if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) => {
                    self.full = true;
                    return Err(e);
                }
                // Dossier disparu entre-temps, droits insuffisants… : on passe.
                Err(_) => continue,
            }
            // Liens symboliques non suivis : pas de boucle ni de sortie du projet.
            if let Ok(entries) = std::fs::read_dir(&d) {
                stack.extend(
                    entries
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.path()),
                );
            }
        }
        Ok(())
    }

    /// Suit les dossiers créés ou supprimés parmi `paths`.
    fn update(&mut self, paths: &[PathBuf]) {
        for p in paths {
            if p.is_dir() {
                if let Err(e) = self.add(p) {
                    eprintln!("[ideuh] watcher : {e}, nouveaux dossiers non surveillés");
                }
            } else if self.watched.contains(p) {
                self.watched.retain(|w| !w.starts_with(p));
                if let Some(d) = self.debouncer.as_mut() {
                    let _ = d.unwatch(p);
                }
            }
        }
    }
}

fn debouncer(delay: Duration, mut on_change: impl FnMut(Vec<PathBuf>) + Send + 'static) -> Result<Debounced> {
    new_debouncer(delay, None, move |res: DebounceEventResult| {
        let Ok(events) = res else { return };
        let mut seen = HashSet::new();
        let paths: Vec<PathBuf> = events
            .iter()
            .filter(|e| is_change(&e.event.kind))
            .flat_map(|e| e.event.paths.iter().cloned())
            .filter(|p| seen.insert(p.clone()))
            .collect();
        if !paths.is_empty() {
            on_change(paths);
        }
    })
    .map_err(|e| Error::msg(format!("watcher : {e}")))
}

/// L'événement modifie-t-il réellement le système de fichiers ?
pub fn is_change(kind: &EventKind) -> bool {
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)) => false,
        _ => true,
    }
}

/// Surveille `path` ; `on_change` reçoit, après `delay`, les chemins réellement modifiés.
pub fn watch(
    path: &Path,
    mode: RecursiveMode,
    delay: Duration,
    on_change: impl FnMut(Vec<PathBuf>) + Send + 'static,
) -> Result<Watcher> {
    let mut debouncer = debouncer(delay, on_change)?;
    debouncer
        .watch(path, mode)
        .map_err(|e| Error::msg(format!("watcher : {e}")))?;
    let tree = Tree {
        debouncer: Some(debouncer),
        skip: Box::new(|_| true),
        watched: HashSet::new(),
        full: false,
    };
    Ok(Watcher {
        _tree: Arc::new(Mutex::new(tree)),
    })
}

/// Surveille l'arborescence de `root` sans les dossiers pour lesquels `skip` répond vrai
/// (ni leur contenu) ; les dossiers créés ensuite sont ajoutés à leur apparition. Si la limite
/// de watches du système est atteinte, la surveillance reste partielle plutôt que d'échouer.
pub fn watch_tree(
    root: &Path,
    delay: Duration,
    skip: impl FnMut(&Path) -> bool + Send + 'static,
    mut on_change: impl FnMut(Vec<PathBuf>) + Send + 'static,
) -> Result<Watcher> {
    let tree = Arc::new(Mutex::new(Tree {
        debouncer: None,
        skip: Box::new(skip),
        watched: HashSet::new(),
        full: false,
    }));
    // Référence faible : le debouncer appartient à l'arbre, il ne doit pas le garder en vie.
    let weak: Weak<Mutex<Tree>> = Arc::downgrade(&tree);
    let debouncer = debouncer(delay, move |paths| {
        if let Some(tree) = weak.upgrade() {
            tree.lock().unwrap().update(&paths);
        }
        on_change(paths);
    })?;
    let mut t = tree.lock().unwrap();
    t.debouncer = Some(debouncer);
    if let Err(e) = t.add(root) {
        eprintln!(
            "[ideuh] watcher : {e} ({} dossiers surveillés sous {}) ; augmenter fs.inotify.max_user_watches",
            t.watched.len(),
            root.display()
        );
    }
    if t.watched.is_empty() {
        return Err(Error::msg(format!(
            "watcher : impossible de surveiller {}",
            root.display()
        )));
    }
    drop(t);
    Ok(Watcher { _tree: tree })
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, RemoveKind};

    #[test]
    fn only_real_changes_count() {
        assert!(!is_change(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(!is_change(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(is_change(&EventKind::Access(AccessKind::Close(AccessMode::Write))));
        assert!(!is_change(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
        assert!(is_change(&EventKind::Modify(ModifyKind::Any)));
        assert!(is_change(&EventKind::Create(CreateKind::File)));
        assert!(is_change(&EventKind::Remove(RemoveKind::Any)));
    }

    #[test]
    fn reading_a_file_does_not_trigger() {
        let dir = std::env::temp_dir().join(format!("ideuh-watch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _w = watch(&dir, RecursiveMode::Recursive, Duration::from_millis(100), move |p| {
            let _ = tx.send(p);
        })
        .unwrap();
        // Événements tardifs de la création du fichier (machine chargée) : ignorés.
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}

        // Lectures répétées : aucun événement.
        for _ in 0..5 {
            let _ = std::fs::read_to_string(dir.join("a.txt"));
            let _ = std::fs::read_dir(&dir).map(|r| r.count());
        }
        assert!(
            rx.recv_timeout(Duration::from_millis(600)).is_err(),
            "une lecture a déclenché le watcher"
        );

        // Écriture : un événement.
        std::fs::write(dir.join("a.txt"), "y").unwrap();
        let paths = rx.recv_timeout(Duration::from_secs(3)).expect("écriture non détectée");
        assert!(paths.iter().any(|p| p.ends_with("a.txt")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tree_skips_dirs_and_follows_new_ones() {
        let dir = std::env::temp_dir().join(format!("ideuh-tree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let w = watch_tree(
            &dir,
            Duration::from_millis(100),
            |p| p.ends_with("node_modules"),
            move |p| {
                let _ = tx.send(p);
            },
        )
        .unwrap();
        assert_eq!(w._tree.lock().unwrap().watched, HashSet::from([dir.clone()]));
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}

        // Dossier écarté : rien.
        std::fs::write(dir.join("node_modules/x/a.js"), "x").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());

        // Nouveau dossier : surveillé dès son apparition.
        std::fs::create_dir(dir.join("src")).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).expect("création non détectée");
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}
        std::fs::write(dir.join("src/b.rs"), "y").unwrap();
        let paths = rx.recv_timeout(Duration::from_secs(3)).expect("écriture non détectée");
        assert!(paths.iter().any(|p| p.ends_with("src/b.rs")));
        drop(w);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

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
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use notify::event::{AccessKind, AccessMode, MetadataKind, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::error::{Error, Result};

/// Garde de surveillance : la relâcher arrête la surveillance.
pub struct Watcher {
    _tree: Arc<Mutex<Tree>>,
}

/// Dossiers surveillés d'une arborescence et le critère qui écarte les autres. L'observateur
/// de `notify` est utilisé directement : il range ses dossiers dans une table (coût constant
/// par dossier), quand `notify-debouncer-full` revérifiait toute sa liste à chaque ajout
/// (52 s pour les dizaines de milliers de dossiers d'un projet aux 60 worktrees).
struct Tree {
    watcher: RecommendedWatcher,
    skip: Box<dyn FnMut(&Path) -> bool + Send>,
    watched: HashSet<PathBuf>,
    /// Limite de watches atteinte : on garde ceux posés, sans en demander d'autres.
    full: bool,
    /// Premier parcours de l'arborescence terminé.
    ready: bool,
}

impl Tree {
    /// Surveille `dir` et ses sous-dossiers retenus, chacun sans récursion.
    fn add(&mut self, dir: &Path) -> notify::Result<()> {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            if self.full || self.watched.contains(&d) || (self.skip)(&d) {
                continue;
            }
            match self.watcher.watch(&d, RecursiveMode::NonRecursive) {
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
                let _ = self.watcher.unwatch(p);
            }
        }
    }
}

/// Observateur dont les changements réels partent dans un canal.
fn raw_watcher() -> Result<(RecommendedWatcher, Receiver<Vec<PathBuf>>)> {
    let (tx, rx): (Sender<Vec<PathBuf>>, _) = channel();
    let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(e) = res
            && is_change(&e.kind)
            && !e.paths.is_empty()
        {
            let _ = tx.send(e.paths);
        }
    })
    .map_err(|e| Error::msg(format!("watcher : {e}")))?;
    Ok((watcher, rx))
}

/// Regroupe les chemins reçus : livrés après `delay` sans nouvel événement, et au plus tous
/// les quatre `delay` pendant une rafale. S'arrête avec l'observateur (canal fermé).
fn spawn_debounce(
    rx: Receiver<Vec<PathBuf>>,
    delay: Duration,
    mut on_change: impl FnMut(Vec<PathBuf>) + Send + 'static,
) {
    std::thread::spawn(move || {
        while let Ok(first) = rx.recv() {
            let mut seen = HashSet::new();
            let mut paths: Vec<PathBuf> = first.into_iter().filter(|p| seen.insert(p.clone())).collect();
            let start = Instant::now();
            let mut quiet = start + delay;
            let mut closed = false;
            loop {
                let until = quiet.min(start + delay * 4);
                let now = Instant::now();
                if now >= until {
                    break;
                }
                match rx.recv_timeout(until - now) {
                    Ok(more) => {
                        paths.extend(more.into_iter().filter(|p| seen.insert(p.clone())));
                        quiet = Instant::now() + delay;
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            on_change(paths);
            if closed {
                return;
            }
        }
    });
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
    let (mut watcher, rx) = raw_watcher()?;
    watcher
        .watch(path, mode)
        .map_err(|e| Error::msg(format!("watcher : {e}")))?;
    spawn_debounce(rx, delay, on_change);
    let tree = Tree {
        watcher,
        skip: Box::new(|_| true),
        watched: HashSet::new(),
        full: false,
        ready: true,
    };
    Ok(Watcher {
        _tree: Arc::new(Mutex::new(tree)),
    })
}

/// Surveille l'arborescence de `root` sans les dossiers pour lesquels `skip` répond vrai
/// (ni leur contenu) ; les dossiers créés ensuite sont ajoutés à leur apparition. La racine est
/// surveillée tout de suite, le reste en arrière-plan : l'ouverture du projet n'attend pas le
/// parcours. Si la limite de watches du système est atteinte, la surveillance reste partielle.
pub fn watch_tree(
    root: &Path,
    delay: Duration,
    skip: impl FnMut(&Path) -> bool + Send + 'static,
    mut on_change: impl FnMut(Vec<PathBuf>) + Send + 'static,
) -> Result<Watcher> {
    let (mut watcher, rx) = raw_watcher()?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .map_err(|e| Error::msg(format!("watcher : impossible de surveiller {} ({e})", root.display())))?;
    let tree = Arc::new(Mutex::new(Tree {
        watcher,
        skip: Box::new(skip),
        watched: HashSet::from([root.to_path_buf()]),
        full: false,
        ready: false,
    }));
    // Référence faible : l'arbre appartient à l'appelant, ces fils ne le gardent pas en vie.
    let weak: Weak<Mutex<Tree>> = Arc::downgrade(&tree);
    spawn_debounce(rx, delay, move |paths| {
        if let Some(tree) = weak.upgrade() {
            tree.lock().unwrap().update(&paths);
        }
        on_change(paths);
    });
    let (weak, root) = (Arc::downgrade(&tree), root.to_path_buf());
    std::thread::spawn(move || {
        let Some(tree) = weak.upgrade() else { return };
        let mut t = tree.lock().unwrap();
        let children: Vec<PathBuf> = std::fs::read_dir(&root)
            .map(|r| {
                r.flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default();
        for child in children {
            if let Err(e) = t.add(&child) {
                eprintln!(
                    "[ideuh] watcher : {e} ({} dossiers surveillés sous {}) ; augmenter fs.inotify.max_user_watches",
                    t.watched.len(),
                    root.display()
                );
                break;
            }
        }
        t.ready = true;
    });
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
        crate::test_util::remove_dir(dir);
    }

    /// Un enregistrement remplace le fichier par un autre (renommage) : il est vu à chaque fois.
    #[test]
    fn an_atomic_write_is_seen() {
        let dir = std::env::temp_dir().join(format!("ideuh-watch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _w = watch_tree(
            &dir,
            Duration::from_millis(100),
            |_| false,
            move |p| {
                let _ = tx.send(p);
            },
        )
        .unwrap();
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}
        for text in ["y", "z"] {
            crate::fs::write_text_atomic(&file, text).unwrap();
            // Disque chargé : le `fsync` qui précède le renommage peut durer plus que le regroupement.
            // Le fichier temporaire est alors annoncé seul, et `file` dans un lot suivant.
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut seen = Vec::new();
            while !seen.contains(&file) {
                let left = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left) {
                    Ok(paths) => seen.extend(paths),
                    Err(_) => panic!("écriture de {text:?} non détectée : {seen:?}"),
                }
            }
            while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}
        }
        crate::test_util::remove_dir(dir);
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
        // Parcours en arrière-plan : attendu avant de vérifier.
        while !w._tree.lock().unwrap().ready {
            std::thread::sleep(Duration::from_millis(10));
        }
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
        crate::test_util::remove_dir(dir);
    }
}

//! Surveillance de fichiers, en ne gardant que les vraies modifications.
//!
//! Sous Linux, `notify` s'abonne aussi aux *ouvertures* (inotify `IN_OPEN`) : une simple
//! lecture déclenche un événement. Sans filtre, tout outil qui lit le projet (un serveur de
//! langage qui l'indexe, IDEuh qui relit un transcript…) provoque des rafraîchissements en
//! boucle. On écarte donc les événements d'accès, sauf la fermeture après écriture.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::event::{AccessKind, AccessMode, MetadataKind, ModifyKind};
use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::error::{Error, Result};

pub type Watcher = Debouncer<RecommendedWatcher, RecommendedCache>;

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
    mut on_change: impl FnMut(Vec<PathBuf>) + Send + 'static,
) -> Result<Watcher> {
    let mut debouncer = new_debouncer(delay, None, move |res: DebounceEventResult| {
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
    .map_err(|e| Error::msg(format!("watcher : {e}")))?;
    debouncer
        .watch(path, mode)
        .map_err(|e| Error::msg(format!("watcher : {e}")))?;
    Ok(debouncer)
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
}

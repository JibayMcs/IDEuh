//! Outils partagés des tests.

use std::path::Path;
use std::time::Duration;

/// Supprime le dossier temporaire d'un test. Sous Windows, un fichier encore ouvert (base
/// SQLite, dépôt Git, processus fils qui se termine) empêche la suppression un instant : on
/// réessaie, puis on laisse le dossier (temporaire) plutôt que de faire échouer un test dont ce
/// n'est pas l'objet.
pub(crate) fn remove_dir(path: impl AsRef<Path>) {
    let path = path.as_ref();
    for _ in 0..20 {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

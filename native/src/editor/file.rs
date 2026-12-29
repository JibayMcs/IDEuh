//! Langage d'un fichier édité par le prototype, et liste du dossier courant. La lecture et
//! l'écriture viennent du cœur (`ideuh_core::fs` et `ideuh_core::documents::Format`).

use std::fs;
use std::path::{Path, PathBuf};

/// Nom du langage pour la coloration, d'après l'extension.
pub fn language(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "rs" => "rust",
        // La grammaire JavaScript n'est pas compilée : celles de TypeScript la couvrent.
        "ts" | "mts" | "cts" | "js" | "mjs" | "cjs" => "typescript",
        "tsx" | "jsx" => "tsx",
        "json" => "json",
        "md" | "markdown" => "markdown",
        _ => "plaintext",
    }
}

/// Les fichiers d'un dossier (sans les sous-dossiers), triés par nom.
pub fn list(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

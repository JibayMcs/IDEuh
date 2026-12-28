//! Lecture et écriture des fichiers édités, et liste du dossier courant.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Au-delà, le fichier est refusé : le prototype charge tout en mémoire.
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const BOM: char = '\u{feff}';

/// Forme du fichier sur disque, à restituer à l'enregistrement.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Format {
    pub crlf: bool,
    pub bom: bool,
}

/// Lit un fichier texte UTF-8. Le texte rendu n'a ni BOM ni fins de ligne CRLF.
pub fn load(path: &Path) -> Result<(String, Format)> {
    let metadata = fs::metadata(path).context("lecture impossible")?;
    if !metadata.is_file() {
        bail!("ce n'est pas un fichier");
    }
    if metadata.len() > MAX_BYTES {
        bail!("fichier de plus de 20 Mo");
    }
    let bytes = fs::read(path).context("lecture impossible")?;
    if bytes.contains(&0) {
        bail!("fichier binaire");
    }
    let mut text = String::from_utf8(bytes).context("le fichier n'est pas en UTF-8")?;
    let mut format = Format::default();
    if let Some(rest) = text.strip_prefix(BOM) {
        text = rest.to_string();
        format.bom = true;
    }
    // CRLF seulement si toutes les fins de ligne le sont : un mélange est conservé tel quel.
    let newlines = text.matches('\n').count();
    if newlines > 0 && text.matches("\r\n").count() == newlines {
        text = text.replace("\r\n", "\n");
        format.crlf = true;
    }
    Ok((text, format))
}

/// Écrit le texte dans un fichier voisin puis le renomme : pas de fichier à moitié écrit.
pub fn save(path: &Path, text: &str, format: Format) -> Result<()> {
    // Un lien symbolique reste un lien : on écrit dans sa cible.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target
        .file_name()
        .context("chemin sans nom de fichier")?
        .to_string_lossy();
    let temporary = target.with_file_name(format!(".{name}.ideuh-{}", std::process::id()));

    let mut content = if format.crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_string()
    };
    if format.bom {
        content.insert(0, BOM);
    }

    let written = (|| -> Result<()> {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(content.as_bytes())?;
        if let Ok(metadata) = fs::metadata(&target) {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written.context("écriture impossible")
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enregistre_sans_changer_la_forme_du_fichier() {
        let path = std::env::temp_dir().join(format!("ideuh-editeur-{}.txt", std::process::id()));
        fs::write(&path, "\u{feff}é\r\nà\r\n").unwrap();
        let (text, format) = load(&path).unwrap();
        assert_eq!(text, "é\nà\n");
        assert_eq!(
            format,
            Format {
                crlf: true,
                bom: true
            }
        );
        save(&path, "ê\nà\n", format).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}ê\r\nà\r\n");

        fs::write(&path, "a\r\nb\n").unwrap();
        let (text, format) = load(&path).unwrap();
        assert_eq!((text.as_str(), format), ("a\r\nb\n", Format::default()));
        fs::remove_file(&path).unwrap();
    }
}

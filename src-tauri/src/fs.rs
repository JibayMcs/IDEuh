use std::path::Path;

use serde::Serialize;

use tauri::AppHandle;

use crate::error::{Error, Result};
use crate::guard;

/// Au-delà, on refuse d'ouvrir le fichier dans l'éditeur.
const MAX_EDITABLE_SIZE: u64 = 10 * 1024 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// Ignoré par Git (affiché grisé dans l'explorateur).
    pub ignored: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum FileContent {
    Text { content: String },
    Binary,
    TooLarge { size: u64 },
}

/// Liste un dossier : dossiers d'abord, puis tri alphabétique insensible à la casse.
#[tauri::command]
pub async fn read_dir(path: String, app: AppHandle) -> Result<Vec<DirEntry>> {
    let path = guard::check(&app, &path)?;
    tauri::async_runtime::spawn_blocking(move || list_dir(&path))
        .await
        .map_err(|e| Error::msg(e.to_string()))?
}

fn list_dir(dir: &Path) -> Result<Vec<DirEntry>> {
    let repo = git2::Repository::discover(dir).ok();
    let workdir = repo.as_ref().and_then(|r| r.workdir().map(Path::to_path_buf));

    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        // `file_type` ne suit pas les liens symboliques : on veut savoir si la cible est un dossier.
        let is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        let ignored = match (&repo, &workdir) {
            (Some(repo), Some(wd)) => path
                .strip_prefix(wd)
                .ok()
                // libgit2 n'applique les motifs `dossier/` que si le chemin finit par `/`.
                .map(|rel| if is_dir { rel.join("") } else { rel.to_path_buf() })
                .and_then(|rel| repo.is_path_ignored(rel).ok())
                .unwrap_or(false),
            _ => false,
        };
        entries.push(DirEntry {
            name,
            path: path.to_string_lossy().into_owned(),
            is_dir,
            ignored,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

#[tauri::command]
pub async fn read_file(path: String, app: AppHandle) -> Result<FileContent> {
    let path = guard::check(&app, &path)?;
    let size = std::fs::metadata(&path)?.len();
    if size > MAX_EDITABLE_SIZE {
        return Ok(FileContent::TooLarge { size });
    }
    let bytes = std::fs::read(&path)?;
    Ok(decode_text(bytes))
}

/// Un octet nul dans les 8 premiers Ko signe un binaire (même heuristique que Git).
pub fn decode_text(bytes: Vec<u8>) -> FileContent {
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return FileContent::Binary;
    }
    match String::from_utf8(bytes) {
        Ok(content) => FileContent::Text { content },
        Err(e) => FileContent::Text {
            content: String::from_utf8_lossy(e.as_bytes()).into_owned(),
        },
    }
}

#[tauri::command]
pub async fn write_file(path: String, content: String, app: AppHandle) -> Result<()> {
    std::fs::write(guard::check(&app, &path)?, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_binary() {
        assert!(matches!(decode_text(vec![b'a', 0, b'b']), FileContent::Binary));
        assert!(matches!(decode_text(b"hello".to_vec()), FileContent::Text { .. }));
    }

    #[test]
    fn lists_dirs_first() {
        let tmp = std::env::temp_dir().join(format!("ideuh-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("zdir")).unwrap();
        std::fs::write(tmp.join("a.txt"), "x").unwrap();
        let list = list_dir(&tmp).unwrap();
        assert_eq!(list[0].name, "zdir");
        assert!(list[0].is_dir);
        assert_eq!(list[1].name, "a.txt");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn dir_only_ignore_patterns() {
        let tmp = std::env::temp_dir().join(format!("ideuh-ign-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("build")).unwrap();
        git2::Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join(".gitignore"), "build/\n").unwrap();
        let list = list_dir(&tmp).unwrap();
        assert!(list.iter().find(|e| e.name == "build").unwrap().ignored);
        std::fs::remove_dir_all(tmp).unwrap();
    }
}

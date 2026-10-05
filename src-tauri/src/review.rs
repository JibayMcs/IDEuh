//! Revue des modifications d'une conversation Claude.
//!
//! Claude Code sauvegarde chaque fichier avant de le modifier : le transcript contient
//! des entrées `file-history-delta` (chemin + nom de la sauvegarde) et les copies vivent
//! dans `~/.claude/file-history/<session>/<hash>@v<n>`. La version la plus ancienne est
//! l'état « avant la conversation » ; `backupFileName: null` signifie que le fichier
//! n'existait pas encore (créé par Claude).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::conversations::{claude_home, transcript_path};
use crate::error::{Error, Result};
use crate::fs::{FileContent, decode_text};
use crate::guard;

#[derive(Debug, Clone, PartialEq)]
enum Baseline {
    /// Le fichier n'existait pas avant la conversation.
    Created,
    /// Nom de la sauvegarde dans `file-history/<session>/`.
    Backup(String),
}

#[derive(Debug, Clone)]
struct Tracked {
    path: PathBuf,
    version: u32,
    baseline: Baseline,
}

#[derive(Deserialize)]
struct Delta {
    #[serde(rename = "trackingPath")]
    tracking_path: String,
    backup: DeltaBackup,
}

#[derive(Deserialize)]
struct DeltaBackup {
    #[serde(rename = "backupFileName")]
    backup_file_name: Option<String>,
    version: u32,
    #[serde(rename = "realParentDir")]
    real_parent_dir: Option<String>,
}

/// Fichiers suivis par Claude dans ce transcript, dans l'ordre de première modification,
/// avec leur état le plus ancien connu.
fn tracked_files(transcript: &Path) -> Result<Vec<Tracked>> {
    let reader = BufReader::new(File::open(transcript)?);
    let mut order: Vec<PathBuf> = Vec::new();
    let mut by_path: HashMap<PathBuf, Tracked> = HashMap::new();

    for line in reader.lines().map_while(std::result::Result::ok) {
        if !line.contains("\"file-history-delta\"") {
            continue;
        }
        #[derive(Deserialize)]
        struct Line {
            #[serde(rename = "type")]
            kind: String,
            #[serde(flatten)]
            delta: Option<Delta>,
        }
        let Ok(Line { kind, delta: Some(d) }) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        if kind != "file-history-delta" {
            continue;
        }
        let Some(name) = Path::new(&d.tracking_path).file_name() else {
            continue;
        };
        let path = match &d.backup.real_parent_dir {
            Some(dir) => Path::new(dir).join(name),
            None => continue,
        };
        let baseline = match d.backup.backup_file_name {
            Some(n) => Baseline::Backup(n),
            None => Baseline::Created,
        };
        match by_path.get_mut(&path) {
            Some(t) if d.backup.version < t.version => {
                t.version = d.backup.version;
                t.baseline = baseline;
            }
            Some(_) => {}
            None => {
                order.push(path.clone());
                by_path.insert(
                    path.clone(),
                    Tracked {
                        path,
                        version: d.backup.version,
                        baseline,
                    },
                );
            }
        }
    }
    Ok(order.into_iter().filter_map(|p| by_path.remove(&p)).collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchedFile {
    pub path: String,
    /// Créé par Claude pendant la conversation.
    pub created: bool,
    pub exists: bool,
    pub in_project: bool,
}

/// Fichiers modifiés par une conversation.
#[tauri::command]
pub async fn conversation_files(root: String, id: String, app: AppHandle) -> Result<Vec<TouchedFile>> {
    let root = guard::check(&app, &root)?;
    let Some(transcript) = transcript_path(&root, &id).filter(|p| p.exists()) else {
        return Ok(vec![]);
    };
    let files = tauri::async_runtime::spawn_blocking(move || tracked_files(&transcript))
        .await
        .map_err(|e| Error::msg(e.to_string()))??;
    Ok(files
        .into_iter()
        .map(|t| TouchedFile {
            created: t.baseline == Baseline::Created,
            exists: t.path.exists(),
            in_project: t.path.starts_with(&root),
            path: t.path.to_string_lossy().into_owned(),
        })
        .collect())
}

/// Contenu d'un fichier avant la conversation. `None` si la conversation ne l'a pas touché.
#[tauri::command]
pub async fn conversation_baseline(root: String, id: String, path: String, app: AppHandle) -> Result<Option<FileContent>> {
    let root = guard::check(&app, &root)?;
    uuid::Uuid::parse_str(&id).map_err(|_| Error::msg("identifiant de session invalide"))?;
    let Some(transcript) = transcript_path(&root, &id).filter(|p| p.exists()) else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    let tracked = tauri::async_runtime::spawn_blocking(move || tracked_files(&transcript))
        .await
        .map_err(|e| Error::msg(e.to_string()))??;
    let Some(t) = tracked.into_iter().find(|t| t.path == path) else {
        return Ok(None);
    };
    match t.baseline {
        Baseline::Created => Ok(Some(FileContent::Text { content: String::new() })),
        Baseline::Backup(name) => {
            // Le nom vient du transcript : on refuse tout ce qui ressemble à un chemin.
            if name.contains('/') || name.contains("..") {
                return Err(Error::msg("nom de sauvegarde invalide"));
            }
            let file = claude_home()
                .ok_or_else(|| Error::msg("dossier ~/.claude introuvable"))?
                .join("file-history")
                .join(&id)
                .join(name);
            match std::fs::read(&file) {
                Ok(bytes) => Ok(Some(decode_text(bytes))),
                Err(e) => Err(Error::msg(format!("sauvegarde Claude introuvable ({}) : {e}", file.display()))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_oldest_version_in_first_touch_order() {
        let tmp = std::env::temp_dir().join(format!("ideuh-review-{}.jsonl", uuid::Uuid::new_v4()));
        let line = |path: &str, name: Option<&str>, v: u32| {
            format!(
                r#"{{"type":"file-history-delta","trackingPath":"{path}","backup":{{"backupFileName":{},"version":{v},"realParentDir":"/p/{}"}}}}"#,
                name.map(|n| format!("\"{n}\"")).unwrap_or("null".into()),
                Path::new(path).parent().unwrap().display()
            )
        };
        let content = [
            r#"{"type":"user","message":"file-history-delta dans un prompt ne compte pas"}"#.to_string(),
            line("src/b.rs", Some("bbb@v2"), 2),
            line("src/a.rs", None, 1),
            line("src/b.rs", Some("bbb@v1"), 1),
            line("src/a.rs", Some("aaa@v2"), 2),
        ]
        .join("\n");
        std::fs::write(&tmp, content).unwrap();

        let files = tracked_files(&tmp).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, Path::new("/p/src/b.rs"));
        assert_eq!(files[0].baseline, Baseline::Backup("bbb@v1".into()));
        assert_eq!(files[1].path, Path::new("/p/src/a.rs"));
        assert_eq!(files[1].baseline, Baseline::Created);
        std::fs::remove_file(tmp).unwrap();
    }
}

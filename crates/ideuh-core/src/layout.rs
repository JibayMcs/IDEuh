//! Fichier de disposition des panneaux, `~/.config/ideuh/layout.json`, commun aux deux versions
//! d'IDEuh. Les champs de la version Tauri (`src/lib/layoutModel.ts`) sont à la racine ; ceux de la
//! version native, dont les panneaux s'empilent et se divisent autrement, sous la clé [`NATIVE`].
//! Chaque version laisse intact ce qu'elle ne connaît pas.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::error::Result;
use crate::settings::settings_path;

pub const FILE: &str = "layout.json";
/// Disposition de la version native.
pub const NATIVE: &str = "native";

/// Une écriture à la fois : [`save_native`] relit le fichier avant de le réécrire.
static WRITES: Mutex<()> = Mutex::new(());

/// Le fichier de l'utilisateur, à côté de `settings.toml`.
pub fn path() -> Result<PathBuf> {
    Ok(settings_path()?.with_file_name(FILE))
}

/// Contenu du fichier. Absent ou abîmé : `None`, donc la disposition par défaut plutôt qu'une
/// erreur au démarrage.
pub fn load(path: &Path) -> Result<Option<Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Remplace tout le fichier.
pub fn save(path: &Path, layout: &Value) -> Result<()> {
    let _alone = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    write(path, layout)
}

/// Enregistre la disposition native sans toucher à celle de la version Tauri.
pub fn save_native(path: &Path, native: Value) -> Result<()> {
    let _alone = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut layout = match load(path)? {
        Some(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    layout.insert(NATIVE.into(), native);
    write(path, &Value::Object(layout))
}

/// Écriture atomique : un arrêt brutal ne laisse pas un fichier à moitié écrit.
fn write(path: &Path, layout: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(layout)?)?;
    let renamed = crate::handoff::rename_retrying(&tmp, path);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(renamed?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ideuh-layout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn native_layout_keeps_the_tauri_one() {
        let dir = temp_dir();
        let path = dir.join("ideuh").join(FILE);
        assert_eq!(load(&path).unwrap(), None);

        save(&path, &json!({ "left": 300, "zones": { "left": ["files"] } })).unwrap();
        save_native(&path, json!({ "version": 1 })).unwrap();
        save_native(&path, json!({ "version": 2 })).unwrap();
        assert_eq!(
            load(&path).unwrap(),
            Some(json!({ "left": 300, "zones": { "left": ["files"] }, "native": { "version": 2 } }))
        );
        // Rien ne traîne à côté du fichier.
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        crate::test_util::remove_dir(&dir);
    }

    #[test]
    fn damaged_file_is_replaced() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        std::fs::write(&path, "{ cassé").unwrap();
        assert_eq!(load(&path).unwrap(), None);
        save_native(&path, json!(1)).unwrap();
        assert_eq!(load(&path).unwrap(), Some(json!({ "native": 1 })));
        crate::test_util::remove_dir(&dir);
    }
}

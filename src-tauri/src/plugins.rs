//! Extensions d'IDEuh : un dossier par extension dans `~/.config/ideuh/plugins/<id>/`, avec
//! un manifeste `plugin.json` et un script (`main.js`). Le script s'exécute dans l'interface,
//! isolé dans une iframe sans accès à Tauri ; il n'agit que par l'API `ideuh` (voir
//! src/lib/plugins/), selon les permissions déclarées dans son manifeste.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::error::{Error, Result};
use crate::platform::Canonicalize;
use crate::platform::Slash;
use crate::settings::SettingsState;

const MANIFEST: &str = "plugin.json";
/// Taille maximale du script d'une extension.
const MAX_CODE: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PanelSpec {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Script principal, relatif au dossier de l'extension.
    #[serde(default = "default_main")]
    pub main: String,
    /// `editor`, `fs`, `terminal`, `events`, `browser` (pages web natives, http et https) ; commandes et notifications sont toujours permises.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Panneau affiché dans la vue Extensions (l'extension y dessine son interface).
    #[serde(default)]
    pub panel: Option<PanelSpec>,
}

fn default_main() -> String {
    "main.js".into()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    /// Nom du dossier.
    pub id: String,
    pub path: String,
    pub manifest: Option<Manifest>,
    pub error: Option<String>,
    pub enabled: bool,
}

pub fn plugins_dir() -> Result<PathBuf> {
    let dir = dirs::config_dir()
        .ok_or_else(|| Error::msg("dossier de configuration introuvable"))?
        .join("ideuh")
        .join("plugins");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Identifiant sûr : un nom de dossier, sans séparateur ni `..`.
fn checked_id(id: &str) -> Result<&str> {
    if id.is_empty() || id.starts_with('.') || id.contains(['/', '\\']) {
        return Err(Error::msg(format!("extension invalide : {id}")));
    }
    Ok(id)
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let text = std::fs::read_to_string(dir.join(MANIFEST)).map_err(|_| Error::msg(format!("{MANIFEST} absent")))?;
    let manifest: Manifest = serde_json::from_str(&text).map_err(|e| Error::msg(format!("{MANIFEST} : {e}")))?;
    if manifest.name.trim().is_empty() {
        return Err(Error::msg(format!("{MANIFEST} : nom vide")));
    }
    Ok(manifest)
}

pub fn list(dir: &Path, disabled: &[String]) -> Vec<PluginInfo> {
    let mut out: Vec<PluginInfo> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let id = e.file_name().slash();
            checked_id(&id).ok()?;
            let (manifest, error) = match read_manifest(&e.path()) {
                Ok(m) => (Some(m), None),
                Err(err) => (None, Some(err.to_string())),
            };
            Some(PluginInfo {
                enabled: !disabled.contains(&id),
                id,
                path: e.path().slash(),
                manifest,
                error,
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Script principal d'une extension.
pub fn code(dir: &Path, id: &str) -> Result<String> {
    let base = dir.join(checked_id(id)?);
    let manifest = read_manifest(&base)?;
    let main = base.join(&manifest.main);
    // Le script doit rester dans le dossier de l'extension.
    let main = main
        .canonical()
        .map_err(|_| Error::msg(format!("{} absent", manifest.main)))?;
    if !main.starts_with(base.canonical()?) {
        return Err(Error::msg("script hors du dossier de l'extension"));
    }
    if std::fs::metadata(&main)?.len() > MAX_CODE {
        return Err(Error::msg("script d'extension trop gros"));
    }
    Ok(std::fs::read_to_string(main)?)
}

#[tauri::command]
pub fn plugins_list(settings: State<'_, SettingsState>) -> Result<Vec<PluginInfo>> {
    Ok(list(&plugins_dir()?, &settings.get().plugins.disabled))
}

#[tauri::command]
pub fn plugin_code(id: String) -> Result<String> {
    code(&plugins_dir()?, &id)
}

#[tauri::command]
pub fn plugins_location() -> Result<String> {
    Ok(plugins_dir()?.slash())
}

const SAMPLE_MANIFEST: &str = r#"{
  "name": "Exemple",
  "version": "1.0.0",
  "description": "Extension d'exemple : une commande de palette et un petit panneau.",
  "main": "main.js",
  "permissions": ["editor", "events"],
  "panel": { "title": "Exemple" }
}
"#;

const SAMPLE_MAIN: &str = r#"// Extension d'exemple. Le script s'exécute dans une iframe isolée ; l'objet global
// `ideuh` donne accès à l'IDE selon les permissions de plugin.json.

const list = document.createElement("ul");
document.body.innerHTML = "<h3>Fichiers enregistrés</h3>";
document.body.append(list);

// Commande dans la palette (Ctrl+Maj+P), catégorie Extensions.
ideuh.commands.register({
  id: "exemple.compter",
  title: "Exemple : compter les lignes du fichier actif",
  run: async () => {
    const file = await ideuh.editor.activeFile();
    if (!file) return ideuh.notify("Aucun fichier ouvert");
    const text = await ideuh.editor.text();
    ideuh.notify(`${file.split("/").pop()} : ${text.split("\n").length} lignes`, "info");
  },
});

// Événement de l'IDE : chaque enregistrement s'ajoute au panneau.
ideuh.events.on("fileSaved", (path) => {
  const li = document.createElement("li");
  li.textContent = path.split("/").pop();
  list.prepend(li);
});
"#;

/// Crée l'extension d'exemple (si elle n'existe pas) et renvoie son identifiant.
#[tauri::command]
pub fn plugin_create_sample() -> Result<String> {
    let dir = plugins_dir()?.join("exemple");
    if !dir.exists() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(MANIFEST), SAMPLE_MANIFEST)?;
        std::fs::write(dir.join("main.js"), SAMPLE_MAIN)?;
    }
    Ok("exemple".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_reads_plugins() {
        let dir = std::env::temp_dir().join(format!("ideuh-plugins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("ok")).unwrap();
        std::fs::create_dir_all(dir.join("casse")).unwrap();
        std::fs::create_dir_all(dir.join("evade")).unwrap();
        std::fs::write(dir.join("ok").join(MANIFEST), SAMPLE_MANIFEST).unwrap();
        std::fs::write(dir.join("ok/main.js"), SAMPLE_MAIN).unwrap();
        std::fs::write(dir.join("casse").join(MANIFEST), "{").unwrap();
        std::fs::write(
            dir.join("evade").join(MANIFEST),
            r#"{"name":"x","main":"../ok/main.js"}"#,
        )
        .unwrap();
        let plugins = list(&dir, &["casse".into()]);
        let ids: Vec<(&str, bool, bool)> = plugins
            .iter()
            .map(|p| (p.id.as_str(), p.enabled, p.error.is_none()))
            .collect();
        assert_eq!(
            ids,
            [("casse", false, false), ("evade", true, true), ("ok", true, true)]
        );
        assert_eq!(
            plugins[2].manifest.as_ref().unwrap().panel.as_ref().unwrap().title,
            "Exemple"
        );
        assert!(code(&dir, "ok").unwrap().contains("ideuh.commands.register"));
        assert!(code(&dir, "evade").is_err());
        assert!(code(&dir, "../ok").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

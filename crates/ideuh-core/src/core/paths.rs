//! Dossiers de l'application, résolus une fois au démarrage par l'interface qui héberge le cœur.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Identifiant de l'application, nom de ses dossiers. Le même pour toutes les versions d'IDEuh :
/// celui de `src-tauri/tauri.conf.json` (vérifié par un test).
pub const APP_ID: &str = "fr.jibaymcs.ideuh";

/// Dossiers propres à IDEuh. Absent : le système ne sait pas le dire (HOME manquant…) ; seules
/// les fonctions qui en ont besoin échouent alors, pas le démarrage.
#[derive(Debug, Clone, Default)]
pub struct AppPaths {
    /// Données (plugin Claude intégré, pages web).
    pub data: Option<PathBuf>,
    /// Configuration (onglets, projets récents).
    pub config: Option<PathBuf>,
    pub cache: Option<PathBuf>,
    /// Journaux.
    pub log: Option<PathBuf>,
    /// Ressources livrées avec l'application.
    pub resources: Option<PathBuf>,
}

impl AppPaths {
    /// Dossiers du système pour [`APP_ID`], les mêmes que ceux que Tauri donne à sa version : une
    /// interface sans Tauri retrouve les onglets, les projets récents et les données existants.
    pub fn system() -> Self {
        let app = |dir: Option<PathBuf>| dir.map(|d| d.join(APP_ID));
        Self {
            data: app(dirs::data_dir()),
            config: app(dirs::config_dir()),
            cache: app(dirs::cache_dir()),
            #[cfg(target_os = "macos")]
            log: app(dirs::home_dir().map(|d| d.join("Library/Logs"))),
            #[cfg(not(target_os = "macos"))]
            log: app(dirs::data_local_dir()).map(|d| d.join("logs")),
            resources: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        }
    }

    /// Tous les dossiers sous `base` (tests, instance isolée).
    pub fn under(base: &Path) -> Self {
        let dir = |name: &str| Some(base.join(name));
        Self {
            data: dir("data"),
            config: dir("config"),
            cache: dir("cache"),
            log: dir("log"),
            resources: dir("resources"),
        }
    }

    pub fn data_dir(&self) -> Result<&Path> {
        known(&self.data, "données")
    }

    pub fn config_dir(&self) -> Result<&Path> {
        known(&self.config, "configuration")
    }

    pub fn cache_dir(&self) -> Result<&Path> {
        known(&self.cache, "cache")
    }

    pub fn log_dir(&self) -> Result<&Path> {
        known(&self.log, "journaux")
    }

    pub fn resource_dir(&self) -> Result<&Path> {
        known(&self.resources, "ressources")
    }
}

fn known<'a>(dir: &'a Option<PathBuf>, what: &str) -> Result<&'a Path> {
    dir.as_deref()
        .ok_or_else(|| Error::msg(format!("dossier introuvable : {what}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un identifiant différent donnerait d'autres dossiers à la version native.
    #[test]
    fn app_id_is_the_one_of_tauri() {
        let conf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/tauri.conf.json");
        let conf: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(conf).unwrap()).unwrap();
        assert_eq!(conf["identifier"], APP_ID);
        let paths = AppPaths::system();
        for dir in [&paths.data, &paths.config, &paths.cache].into_iter().flatten() {
            assert!(dir.ends_with(APP_ID), "{}", dir.display());
        }
    }
}

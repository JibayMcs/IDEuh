//! Dossiers de l'application, résolus une fois au démarrage par l'interface qui héberge le cœur.

use std::path::{Path, PathBuf};

use crate::assistants::claude::sessions::claude_home;
use crate::error::{Error, Result};

/// Identifiant de l'application, nom de ses dossiers. Le même pour toutes les versions d'IDEuh :
/// l'identifiant de la version Tauri, dont la version native retrouve ainsi les données (figé par
/// le test `system_dirs_are_named_after_the_app`, ci-dessous).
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
    /// Dossier de Claude Code (`~/.claude`, ou `CLAUDE_CONFIG_DIR`) : celui où lire ses skills et
    /// ses plugins.
    pub claude: Option<PathBuf>,
}

impl AppPaths {
    /// Dossiers du système pour [`APP_ID`], ceux qu'utilisait la version Tauri (0.4.x) : ses
    /// onglets, projets récents et données sont retrouvés.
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
            claude: claude_home(),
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
            claude: dir("claude"),
        }
    }

    pub fn data_dir(&self) -> Result<&Path> {
        known(&self.data, "données")
    }

    pub fn config_dir(&self) -> Result<&Path> {
        known(&self.config, "configuration")
    }
}

fn known<'a>(dir: &'a Option<PathBuf>, what: &str) -> Result<&'a Path> {
    dir.as_deref()
        .ok_or_else(|| Error::msg(format!("dossier introuvable : {what}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un autre identifiant, ou d'autres dossiers, et la version native ne retrouverait plus les
    /// données d'une installation Tauri. Les chemins sont calculés, jamais lus ni créés.
    #[test]
    fn system_dirs_are_named_after_the_app() {
        assert_eq!(APP_ID, "fr.jibaymcs.ideuh");
        let app = |dir: Option<PathBuf>| dir.map(|d| d.join("fr.jibaymcs.ideuh"));
        let paths = AppPaths::system();
        assert_eq!(paths.data, app(dirs::data_dir()));
        assert_eq!(paths.config, app(dirs::config_dir()));
        assert_eq!(paths.cache, app(dirs::cache_dir()));
        #[cfg(target_os = "macos")]
        let log = app(dirs::home_dir().map(|d| d.join("Library/Logs")));
        #[cfg(not(target_os = "macos"))]
        let log = app(dirs::data_local_dir()).map(|d| d.join("logs"));
        assert_eq!(paths.log, log);
        assert_eq!(paths.claude, claude_home());
    }
}

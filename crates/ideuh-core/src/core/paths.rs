//! Dossiers de l'application, résolus une fois au démarrage par l'interface qui héberge le cœur.

use std::path::{Path, PathBuf};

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
            resources: std::env::current_exe().ok().and_then(|exe| {
                let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
                resources_for(std::env::consts::OS, &exe, appdir.as_deref(), |dir| dir.is_dir())
            }),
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

/// Nom du paquet, sous lequel les versions Tauri (0.4.x) rangeaient les ressources.
const BUNDLE_NAME: &str = "ideuh";

/// Dossier des ressources livrées, résolu comme Tauri le fait pour ses paquets. `os` : système
/// (`std::env::consts::OS`) ; `exists` : présence d'un dossier (injectée pour les tests).
/// - Windows : dossier de l'exécutable ;
/// - macOS : `Resources` du bundle ;
/// - Linux : `../lib/<nom>` à côté du binaire (paquet portable), sinon `$APPDIR/usr/lib/<nom>`
///   (AppImage), sinon `/usr/lib/<nom>` (paquet deb ou rpm).
fn resources_for(os: &str, exe: &Path, appdir: Option<&Path>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    match os {
        "macos" => Some(dir.join("../Resources")),
        "linux" => {
            let beside = dir.join("../lib").join(BUNDLE_NAME);
            if exists(&beside) {
                return Some(beside);
            }
            Some(match appdir {
                Some(appdir) => appdir.join("usr/lib").join(BUNDLE_NAME),
                None => Path::new("/usr/lib").join(BUNDLE_NAME),
            })
        }
        _ => Some(dir.to_path_buf()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque système et chaque paquet Linux trouve ses ressources là où Tauri les range.
    #[test]
    fn resources_follow_the_bundle_layout() {
        let absent = |_: &Path| false;
        // Paquet deb : binaire dans /usr/bin, ressources dans /usr/lib/ideuh.
        let deb = resources_for("linux", Path::new("/usr/bin/ideuh"), None, absent);
        assert_eq!(deb, Some(PathBuf::from("/usr/lib/ideuh")));
        // AppImage : ressources sous APPDIR, quel que soit l'endroit où elle est montée.
        let appimage = resources_for(
            "linux",
            Path::new("/tmp/.mount_IDEuh/usr/bin/ideuh"),
            Some(Path::new("/tmp/.mount_IDEuh")),
            absent,
        );
        assert_eq!(appimage, Some(PathBuf::from("/tmp/.mount_IDEuh/usr/lib/ideuh")));
        // Paquet portable : ressources à côté du binaire, qui l'emporte sur APPDIR.
        let beside = resources_for("linux", Path::new("/opt/ideuh/bin/ideuh"), None, |_| true);
        assert_eq!(beside, Some(PathBuf::from("/opt/ideuh/bin/../lib/ideuh")));
        // Windows : dossier de l'exécutable ; macOS : Resources du bundle.
        let windows = resources_for("windows", Path::new("C:/IDEuh/ideuh.exe"), None, absent);
        assert_eq!(windows, Some(PathBuf::from("C:/IDEuh")));
        let macos = resources_for(
            "macos",
            Path::new("/Applications/IDEuh.app/Contents/MacOS/ideuh"),
            None,
            absent,
        );
        assert_eq!(
            macos,
            Some(PathBuf::from("/Applications/IDEuh.app/Contents/MacOS/../Resources"))
        );
    }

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
    }
}

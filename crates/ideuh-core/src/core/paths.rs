//! Dossiers de l'application, résolus une fois au démarrage par l'interface qui héberge le cœur.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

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

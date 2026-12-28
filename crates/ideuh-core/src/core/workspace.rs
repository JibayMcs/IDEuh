//! Identifiant d'un espace de travail : un onglet de projet, ou une fenêtre détachée.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Propriétaire d'un onglet, d'un terminal, d'un serveur de langage ou d'une session de
/// débogage. Pour Tauri, c'est le nom (label) de la vue web ; pour le cœur, une valeur opaque.
/// En JSON, une simple chaîne, comme le label qu'il remplace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(String);

impl WorkspaceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Onglet de projet numéro `n`.
    pub fn tab(n: u32) -> Self {
        Self(format!("tab-{n}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for WorkspaceId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

use serde::{Serialize, Serializer};

/// Erreur unique remontée au frontend : elle est sérialisée en simple chaîne,
/// ce qui suffit pour l'afficher dans l'UI.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("git : {0}")]
    Git(#[from] git2::Error),
    #[error("json : {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Msg(String),
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Self {
        Self::Msg(m.into())
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Exécute un travail bloquant (disque, git, processus) hors du thread asynchrone.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    crate::core::executor::spawn_blocking(f)
        .await
        .map_err(|e| Error::msg(e.to_string()))?
}

use serde::{Serialize, Serializer};

use crate::i18n::{Lang, catalog};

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
    /// Erreur de la base d'un projet : le code SQLite reste lisible ([`Error::is_busy`]).
    #[error("base des tâches : {0}")]
    Db(rusqlite::Error),
    /// Arrêt demandé par l'utilisateur : rien à signaler ([`Error::is_cancelled`]). L'interface web
    /// reconnaît ce texte.
    #[error("annulé")]
    Cancelled,
    #[error("{0}")]
    Msg(String),
    /// Fichier changé ou disparu depuis sa lecture : rien n'a été écrit ([`Error::is_stale`]).
    #[error("{0}")]
    Stale(String),
    /// Base d'un projet au schéma plus récent que celui de cette version d'IDEuh.
    #[error("{}", newer_database(crate::i18n::ui_lang(), *.version, *.known))]
    NewerDatabase { version: usize, known: usize },
}

/// Texte d'une base trop récente : `app.newerDatabase` dans la langue de l'interface. Sans langue
/// déclarée, le détail en français, où les versions Tauri reconnaissaient « version plus
/// récente d'IDEuh ».
fn newer_database(lang: Option<Lang>, version: usize, known: usize) -> String {
    match lang {
        Some(lang) => catalog().translate(lang, "app.newerDatabase", &[]).into_owned(),
        None => format!(
            "base créée par une version plus récente d'IDEuh, mettez IDEuh à jour \
             (schéma {version}, schéma connu {known})"
        ),
    }
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Self {
        Self::Msg(m.into())
    }

    /// Travail arrêté à la demande de l'utilisateur, et non un échec.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// Écriture refusée parce que le fichier a changé ou disparu : à relire avant de réécrire.
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale(_))
    }

    /// Base occupée par une autre écriture (`SQLITE_BUSY`, `SQLITE_LOCKED`) : à refaire plus tard.
    pub fn is_busy(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        matches!(self, Self::Db(e) if matches!(e.sqlite_error_code(), Some(DatabaseBusy | DatabaseLocked)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::sql;

    #[test]
    fn a_cancellation_is_known_by_its_variant() {
        assert!(Error::Cancelled.is_cancelled());
        assert!(!Error::msg("annulé").is_cancelled());
        // Texte attendu par l'interface web.
        assert_eq!(serde_json::to_string(&Error::Cancelled).unwrap(), "\"annulé\"");
    }

    /// Le code SQLite décide, pas le texte ; le texte affiché ne change pas.
    #[test]
    fn a_busy_database_is_known_by_its_sqlite_code() {
        let failure = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some("texte".into()));
        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
            assert!(sql(failure(code)).is_busy());
        }
        assert!(!sql(failure(rusqlite::ffi::SQLITE_CONSTRAINT)).is_busy());
        assert!(!sql(rusqlite::Error::QueryReturnedNoRows).is_busy());
        assert!(!Error::msg("database is locked").is_busy());
        let shown = sql(failure(rusqlite::ffi::SQLITE_BUSY)).to_string();
        assert_eq!(shown, "base des tâches : texte");
    }
}

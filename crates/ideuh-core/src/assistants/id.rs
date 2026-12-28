//! Identifiant d'un assistant, tel qu'il est écrit en base, dans les réglages et par les outils
//! MCP (« claude », « codex », « local »).

use std::fmt;
use std::sync::Arc;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Assistant, AssistantRegistry};

/// Assistant connu du registre : hors des constantes, un identifiant ne s'obtient que par
/// [`AssistantId::parse`] (donc par serde et SQLite), qui refuse un nom inconnu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssistantId(&'static str);

impl AssistantId {
    /// Claude Code (`claude -p`).
    pub const CLAUDE: Self = Self("claude");
    /// Codex CLI (`codex exec`), modèles d'OpenAI.
    pub const CODEX: Self = Self("codex");
    /// Modèle local servi par Ollama, piloté par Codex CLI.
    pub const LOCAL: Self = Self("local");

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// Identifiant nommé `text`, si le registre le connaît.
    pub fn parse(text: &str) -> Option<Self> {
        AssistantRegistry::shared().get(text).map(|a| a.id())
    }

    /// L'assistant lui-même, pour le code qui n'a pas de `Core` sous la main.
    pub fn assistant(self) -> Arc<dyn Assistant> {
        AssistantRegistry::shared().of(self)
    }
}

/// Assistant d'une tâche ou d'un graphe qui n'en précise pas.
impl Default for AssistantId {
    fn default() -> Self {
        Self::CLAUDE
    }
}

impl fmt::Display for AssistantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Serialize for AssistantId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for AssistantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| {
            // Même message que serde pour une énumération.
            let known: Vec<String> = AssistantRegistry::shared()
                .iter()
                .map(|a| format!("`{}`", a.id()))
                .collect();
            serde::de::Error::custom(format!(
                "unknown variant `{text}`, expected one of {}",
                known.join(", ")
            ))
        })
    }
}

impl ToSql for AssistantId {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.0.into())
    }
}

impl FromSql for AssistantId {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        Self::parse(text).ok_or_else(|| FromSqlError::Other(format!("assistant inconnu : {text}").into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_stored_values() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        for (id, text) in [
            (AssistantId::CLAUDE, "claude"),
            (AssistantId::CODEX, "codex"),
            (AssistantId::LOCAL, "local"),
        ] {
            assert_eq!(serde_json::to_value(id).unwrap(), text);
            assert_eq!(serde_json::from_value::<AssistantId>(text.into()).unwrap(), id);
            let stored: String = db.query_row("SELECT ?1", [id], |r| r.get(0)).unwrap();
            assert_eq!(stored, text);
            assert_eq!(
                db.query_row("SELECT ?1", [text], |r| r.get::<_, AssistantId>(0)),
                Ok(id)
            );
        }
    }

    #[test]
    fn refuses_unknown_assistants() {
        let err = serde_json::from_str::<AssistantId>("\"gpt\"").unwrap_err().to_string();
        assert!(
            err.starts_with("unknown variant `gpt`, expected one of `claude`, `codex`, `local`"),
            "{err}"
        );
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(
            db.query_row("SELECT 'gpt'", [], |r| r.get::<_, AssistantId>(0))
                .is_err()
        );
    }
}

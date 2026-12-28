//! Identifiant d'un assistant, tel qu'il est écrit en base, dans les réglages et par les outils
//! MCP (« claude », « codex », « local »).

use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex};

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Assistant, AssistantRegistry, declared};

/// Noms des assistants déclarés déjà vus : un identifiant reste une `&'static str` copiable.
static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Default::default);

/// Identifiant d'un assistant. Une demande (outil MCP, interface) passe par
/// [`AssistantId::parse`], qui refuse un nom inconnu du registre ; une valeur enregistrée
/// (base, réglages, graphe) est relue même si sa déclaration a été retirée
/// ([`AssistantId::stored`]), pour ne rien perdre.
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

    /// Identifiant nommé `text`, si le registre le connaît et qu'on peut le choisir.
    pub fn parse(text: &str) -> Option<Self> {
        AssistantRegistry::shared()
            .get(text)
            .filter(|a| a.problem().is_none())
            .map(|a| a.id())
    }

    /// Identifiant d'une valeur enregistrée : tout nom bien formé.
    pub fn stored(text: &str) -> Option<Self> {
        if let Some(builtin) = [Self::CLAUDE, Self::CODEX, Self::LOCAL]
            .into_iter()
            .find(|b| b.0 == text)
        {
            return Some(builtin);
        }
        if !declared::valid_id(text) {
            return None;
        }
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let name = match names.get(text) {
            Some(name) => *name,
            None => {
                let name: &'static str = Box::leak(text.to_string().into_boxed_str());
                names.insert(name);
                name
            }
        };
        Some(Self(name))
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
                .filter(|a| a.problem().is_none())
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
        Self::stored(text).ok_or_else(|| FromSqlError::Other(format!("assistant inconnu : {text}").into()))
    }
}

/// `deserialize_with` d'un champ enregistré (réglages, configuration d'un graphe).
pub fn stored_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AssistantId, D::Error> {
    let text = String::deserialize(deserializer)?;
    AssistantId::stored(&text).ok_or_else(|| serde::de::Error::custom(format!("assistant inconnu : `{text}`")))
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
        let _registry = crate::assistants::registry_lock();
        let err = serde_json::from_str::<AssistantId>("\"gpt\"").unwrap_err().to_string();
        assert!(
            err.starts_with("unknown variant `gpt`, expected one of `claude`, `codex`, `local`"),
            "{err}"
        );
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(
            db.query_row("SELECT 'Pas un nom'", [], |r| r.get::<_, AssistantId>(0))
                .is_err()
        );
    }

    /// Une valeur enregistrée reste lisible après le retrait de sa déclaration ; le lancement
    /// le dit.
    #[test]
    fn keeps_removed_assistants_readable() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let id: AssistantId = db.query_row("SELECT 'retire'", [], |r| r.get(0)).unwrap();
        assert_eq!(id.as_str(), "retire");
        assert_eq!(AssistantId::parse("retire"), None);
        assert!(id.assistant().problem().unwrap().contains("pas déclaré"));
    }
}

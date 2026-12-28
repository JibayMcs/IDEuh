//! Registre des assistants : un par identifiant, le même pour tout le processus.

use std::sync::{Arc, LazyLock};

use super::{Assistant, AssistantId, Claude, Codex, Local, LogEntry};

/// Assistants disponibles, à cloner librement (un `Arc`). Dans le contexte : `core.assistants`.
#[derive(Clone)]
pub struct AssistantRegistry(Arc<[Arc<dyn Assistant>]>);

static SHARED: LazyLock<AssistantRegistry> =
    LazyLock::new(|| AssistantRegistry(Arc::new([Arc::new(Claude), Arc::new(Codex), Arc::new(Local)])));

impl AssistantRegistry {
    /// Le registre du processus. serde et SQLite valident les identifiants sans contexte : il n'y
    /// en a donc qu'un, que `Core` partage.
    pub fn shared() -> &'static Self {
        &SHARED
    }

    /// Assistant nommé `id`.
    pub fn get(&self, id: &str) -> Option<Arc<dyn Assistant>> {
        self.iter().find(|a| a.id().as_str() == id).cloned()
    }

    /// Assistant d'un identifiant déjà validé.
    pub fn of(&self, id: AssistantId) -> Arc<dyn Assistant> {
        self.get(id.as_str()).expect("identifiant validé par le registre")
    }

    /// Tous les assistants, dans l'ordre d'affichage.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Assistant>> {
        self.0.iter()
    }

    /// Étapes d'une ligne de journal, lues par le premier assistant qui la reconnaît : un journal
    /// ne dit pas qui l'a écrit.
    pub fn log_entries(&self, line: &serde_json::Value) -> Vec<LogEntry> {
        self.iter()
            .map(|a| a.log_entries(line))
            .find(|e| !e.is_empty())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_assistants_by_id() {
        let registry = AssistantRegistry::shared();
        let ids: Vec<&str> = registry.iter().map(|a| a.id().as_str()).collect();
        assert_eq!(ids, ["claude", "codex", "local"]);
        for id in [AssistantId::CLAUDE, AssistantId::CODEX, AssistantId::LOCAL] {
            assert_eq!(registry.of(id).id(), id);
        }
        assert!(registry.get("gpt").is_none());
    }

    #[test]
    fn reads_logs_of_any_assistant() {
        let registry = AssistantRegistry::shared();
        let claude = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Fait."}]}});
        assert_eq!(registry.log_entries(&claude)[0].text, "Fait.");
        let codex = json!({"type": "item.completed", "item": {"type": "agent_message", "text": "Corrigé"}});
        // Codex et le modèle local ont le même format : une seule étape, pas deux.
        assert_eq!(registry.log_entries(&codex).len(), 1);
        assert!(registry.log_entries(&json!({"type": "autre"})).is_empty());
    }
}

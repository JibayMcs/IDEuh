//! Modèle local servi par Ollama, piloté par Codex CLI : mêmes commandes et même flux que Codex,
//! avec Ollama comme fournisseur (`codex_cli::exec_command`), sans quota.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::{Assistant, AssistantId, Capabilities, HeadlessTurn, LogEntry, TurnReader, codex};
use crate::claude_cli::Oneshot;
use crate::error::Result;
use crate::settings::Settings;
use crate::tasks::Autonomy;

pub struct Local;

impl Assistant for Local {
    fn id(&self) -> AssistantId {
        AssistantId::LOCAL
    }

    fn name(&self) -> &str {
        "Modèle local"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            mcp: true,
            effort: true,
            ..Default::default()
        }
    }

    fn autonomy_args(&self, _settings: &Settings, autonomy: Autonomy, shared: Option<&Path>) -> Result<Vec<String>> {
        codex::sandbox_args(autonomy, shared)
    }

    /// Erreur claire si Ollama ne répond pas.
    fn turn_command(&self, turn: &HeadlessTurn) -> Result<Command> {
        codex::exec_turn(self, turn)
    }

    fn reader(&self) -> Box<dyn TurnReader> {
        Box::new(codex::Reader::default())
    }

    fn log_entries(&self, line: &Value) -> Vec<LogEntry> {
        codex::log_entries(line)
    }

    fn session_started(&self, _cwd: &Path, _session: &str, own: Option<&str>) -> bool {
        own.is_some()
    }

    fn oneshot_exec(
        &self,
        call: &Oneshot,
        settings: &Settings,
        cwd: &Path,
        prompt: &str,
        model: Option<&str>,
    ) -> Result<String> {
        codex::exec_oneshot(self.id(), call, settings, cwd, prompt, model)
    }

    fn agent_model(&self, model: &str) -> Option<String> {
        codex::agent_model(model)
    }

    fn oneshot_model(&self, model: &str, default: &str) -> Option<String> {
        codex::oneshot_model(model, default)
    }
}

#[cfg(test)]
mod tests {
    use super::super::TurnEvent;
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_codex_stream() {
        let events = Local
            .reader()
            .feed(&json!({"type": "thread.started", "thread_id": "th-1"}));
        assert_eq!(events, [TurnEvent::Session("th-1".into())]);
    }

    #[test]
    fn has_no_ladder_nor_quota() {
        let settings = Settings::default();
        assert!(Local.ladder(&settings.assistants).is_empty());
        assert!(Local.models(&settings.assistants).is_empty());
        assert!(Local.quota(&settings).is_none());
    }
}

//! Modèle local servi par Ollama, piloté par Codex CLI : mêmes commandes et même flux que Codex,
//! avec Ollama comme fournisseur (`codex_cli::exec_command`), sans quota.
//! Sans conversation propre : une conversation demandée en local est menée par Codex.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::{
    Assistant, AssistantId, Capabilities, ConversationSession, HeadlessTurn, LogEntry, SessionCommand, TaskSession,
    TurnReader, codex,
};
use crate::claude_cli::Oneshot;
use crate::codex_cli::ollama_ready;
use crate::core::Core;
use crate::error::Result;
use crate::settings::Settings;
use crate::tasks::Autonomy;

pub struct Local;

/// Fournisseur de modèles de Codex pour le modèle local.
const PROVIDER: &str = "ollama";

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
        ollama_ready()?;
        codex::exec_turn(self, Some(PROVIDER), turn)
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

    fn agent_model(&self, model: &str) -> Option<String> {
        codex::agent_model(model)
    }

    fn oneshot_model(&self, model: &str, default: &str) -> Option<String> {
        codex::oneshot_model(model, default)
    }

    fn run_oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String> {
        ollama_ready()?;
        codex::oneshot(self, Some(PROVIDER), call, settings, cwd, prompt)
    }

    fn conversation_engine(&self) -> AssistantId {
        AssistantId::CODEX
    }

    /// Pas encore de modèle local en interactif : Codex, avec son modèle par défaut.
    fn interactive_command(&self, core: &Core, session: &ConversationSession) -> Result<SessionCommand> {
        codex::conversation(self, core, session)
    }

    /// Comme les tours sans interface : erreur claire si Ollama ne répond pas.
    fn task_command(&self, session: &TaskSession) -> Result<SessionCommand> {
        ollama_ready()?;
        codex::task(session, Some(PROVIDER))
    }

    fn follow_session(&self, core: &Core, id: &str, cwd: &Path, known: Option<String>, bind: Box<dyn Fn(&str) + Send>) {
        crate::codex_sessions::follow(core, id, cwd, known, bind);
    }

    fn mcp_args(&self, core: &Core, root: &Path) -> Result<Vec<String>> {
        codex::Codex.mcp_args(core, root)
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
    fn task_session_uses_ollama() {
        let mut fixture = super::super::testing::TaskFixture::new("Corrige le test");
        fixture.settings.tasks.codex_binary = "/opt/codex".into();
        // Sans écrire dans la configuration de Codex de la machine.
        fixture.settings.claude.trust_projects = false;
        let provider = |args: &[String]| args.windows(2).any(|w| w == ["-c", r#"model_provider="ollama""#]);
        // Session neuve puis reprise.
        for thread in [None, Some("th-1".to_string())] {
            fixture.row.executor_session = thread;
            let command = codex::task(&fixture.session(), Some(PROVIDER)).unwrap();
            assert!(provider(&command.args), "{:?}", command.args);
            let cloud = codex::task(&fixture.session(), None).unwrap();
            assert!(!provider(&cloud.args), "{:?}", cloud.args);
        }
    }

    #[test]
    fn has_no_ladder_nor_quota() {
        let settings = Settings::default();
        assert!(Local.ladder(&settings.assistants).is_empty());
        assert!(Local.models(&settings.assistants).is_empty());
        assert!(Local.quota(&settings).is_none());
    }
}

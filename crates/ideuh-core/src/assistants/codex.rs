//! Codex CLI : `codex exec --json`. Le modèle local (local.rs) passe par le même outil et
//! reprend ce qui est commun ici.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::{
    Assistant, AssistantId, Capabilities, HeadlessTurn, LogEntry, TurnEvent, TurnReader, claude, first_line, some_model,
};
use crate::claude_cli::Oneshot;
use crate::error::Result;
use crate::platform::Slash;
use crate::settings::{Assistants, Rung, Settings};
use crate::tasks::Autonomy;
use crate::turns::Usage;

pub struct Codex;

impl Assistant for Codex {
    fn id(&self) -> AssistantId {
        AssistantId::CODEX
    }

    fn name(&self) -> &str {
        "Codex"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            mcp: true,
            quotas: true,
            effort: true,
            ..Default::default()
        }
    }

    fn autonomy_args(&self, _settings: &Settings, autonomy: Autonomy, shared: Option<&Path>) -> Result<Vec<String>> {
        sandbox_args(autonomy, shared)
    }

    fn turn_command(&self, turn: &HeadlessTurn) -> Result<Command> {
        exec_turn(self, turn)
    }

    fn reader(&self) -> Box<dyn TurnReader> {
        Box::new(Reader::default())
    }

    fn log_entries(&self, line: &Value) -> Vec<LogEntry> {
        log_entries(line)
    }

    /// Codex choisit l'identifiant de son fil et l'annonce au premier tour.
    fn session_started(&self, _cwd: &Path, _session: &str, own: Option<&str>) -> bool {
        own.is_some()
    }

    fn agent_model(&self, model: &str) -> Option<String> {
        agent_model(model)
    }

    fn oneshot_model(&self, model: &str, default: &str) -> Option<String> {
        oneshot_model(model, default)
    }

    fn oneshot_exec(
        &self,
        call: &Oneshot,
        settings: &Settings,
        cwd: &Path,
        prompt: &str,
        model: Option<&str>,
    ) -> Result<String> {
        exec_oneshot(self.id(), call, settings, cwd, prompt, model)
    }

    fn ladder<'a>(&'a self, settings: &'a Assistants) -> &'a [Rung] {
        &settings.codex_ladder
    }

    fn has_ladder(&self, _settings: &Assistants) -> bool {
        true
    }

    /// Ceux du compte : saisie libre, aucune proposition.
    fn models(&self, _settings: &Assistants) -> Vec<String> {
        vec![]
    }

    fn quota(&self, _settings: &Settings) -> Option<Result<crate::claude_cli::Usage>> {
        Some(crate::codex_sessions::usage())
    }
}

/// Un alias de Claude ne veut rien dire pour Codex : modèle par défaut de l'outil.
pub(super) fn agent_model(model: &str) -> Option<String> {
    some_model(model).filter(|m| !claude::is_alias(m))
}

/// Un modèle de Claude, même complet (`claude-…`), laisse la place à celui des réglages.
pub(super) fn oneshot_model(model: &str, default: &str) -> Option<String> {
    agent_model(model)
        .filter(|m| !m.starts_with("claude-"))
        .or_else(|| some_model(default))
}

/// Bac à sable de Codex selon l'autonomie. Écritures limitées au worktree (et au dossier de build
/// partagé), réseau permis pour les gestionnaires de paquets, comme le bac à sable de Claude. Les
/// dossiers en lecture seule sont hors de ces racines, donc refusés en écriture par ce bac à sable
/// (comportement attendu de workspace-write, non vérifié ici : Codex ne tourne pas dans les tests).
pub(super) fn sandbox_args(autonomy: Autonomy, shared: Option<&Path>) -> Result<Vec<String>> {
    if autonomy == Autonomy::Bypass {
        return Ok(vec!["--dangerously-bypass-approvals-and-sandbox".into()]);
    }
    let mut args: Vec<String> = [
        "-c",
        "sandbox_mode=\"workspace-write\"",
        "-c",
        "sandbox_workspace_write.network_access=true",
    ]
    .map(String::from)
    .into();
    if let Some(dir) = shared {
        let roots = serde_json::to_string(&[dir])?;
        args.extend(["-c".into(), format!("sandbox_workspace_write.writable_roots={roots}")]);
    }
    Ok(args)
}

/// Appel ponctuel par `codex exec`, pour Codex ou le modèle local.
pub(super) fn exec_oneshot(
    engine: AssistantId,
    call: &Oneshot,
    settings: &Settings,
    cwd: &Path,
    prompt: &str,
    model: Option<&str>,
) -> Result<String> {
    crate::codex_cli::oneshot(
        settings,
        engine,
        call.what,
        model,
        call.effort,
        call.schema,
        call.timeout,
        call.cancel,
        cwd,
        prompt,
    )
}

/// Tour de `codex exec` pour `assistant` (Codex ou modèle local).
pub(super) fn exec_turn(assistant: &dyn Assistant, turn: &HeadlessTurn) -> Result<Command> {
    let row = turn.row;
    let shared = crate::tasks::storage::shared_target_for(turn.root, &turn.settings.tasks);
    let model = row.model.as_deref().unwrap_or(&turn.settings.assistants.codex_model);
    let mut cmd =
        crate::codex_cli::exec_command(turn.settings, assistant.id(), Path::new(&turn.task.cwd), Some(model))?;
    if let Some(session) = &row.executor_session {
        cmd.args(["resume", session]);
    }
    if let Some(e) = turn.effort {
        cmd.args([
            "-c",
            &format!("model_reasoning_effort={}", toml::Value::String(e.to_string())),
        ]);
    }
    cmd.args(assistant.autonomy_args(turn.settings, row.autonomy, shared.as_deref())?);
    // Pas de consigne système avec Codex : elle ouvre le premier message.
    if row.executor_session.is_some() {
        cmd.arg(turn.prompt);
    } else {
        let system =
            crate::tasks::agent_system_prompt(row, turn.task, shared.as_deref(), turn.system_extra, turn.read_only);
        cmd.arg(format!("{system}\n\n---\n\n{}", turn.prompt));
    }
    Ok(cmd)
}

/// Lecteur de `codex exec --json`.
#[derive(Default)]
pub(super) struct Reader {
    last_message: String,
    last_error: Option<String>,
}

impl TurnReader for Reader {
    fn feed(&mut self, v: &Value) -> Vec<TurnEvent> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or("") {
            "thread.started" => out.extend(v["thread_id"].as_str().map(|id| TurnEvent::Session(id.to_string()))),
            "item.started" => out.extend(started_step(&v["item"]).map(TurnEvent::Activity)),
            "item.completed" if v["item"]["type"] == "agent_message" => {
                let text = v["item"]["text"].as_str().unwrap_or("").to_string();
                let line = first_line(&text, 120);
                if !line.is_empty() {
                    out.push(TurnEvent::Activity(line));
                }
                self.last_message = text;
            }
            "turn.completed" => out.push(TurnEvent::Done {
                ok: true,
                text: std::mem::take(&mut self.last_message),
                usage: usage(&v["usage"]),
            }),
            "turn.failed" => out.push(TurnEvent::Done {
                ok: false,
                text: v["error"]["message"].as_str().unwrap_or("échec de Codex").to_string(),
                usage: Usage::default(),
            }),
            "error" => self.last_error = v["message"].as_str().map(String::from),
            _ => {}
        }
        out
    }

    fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

/// Résumé d'une étape qui commence : commande lancée ou fichiers modifiés.
fn started_step(item: &Value) -> Option<String> {
    match item["type"].as_str()? {
        "command_execution" => {
            let cmd = shell_command(item["command"].as_str().unwrap_or(""));
            Some(format!("Bash {}", first_line(&cmd, 80)))
        }
        "file_change" => {
            let files: Vec<String> = item["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["path"].as_str())
                .map(|p| Path::new(p).file_name().map_or(p.into(), |f| f.slash()))
                .collect();
            Some(format!("Edit {}", files.join(", ")))
        }
        _ => None,
    }
}

fn usage(u: &Value) -> Usage {
    Usage {
        cost_usd: None,
        input_tokens: u["input_tokens"].as_i64(),
        output_tokens: u["output_tokens"].as_i64(),
        num_turns: None,
    }
}

/// Commande lancée par Codex, sans l'enveloppe du shell (`/usr/bin/zsh -lc "npm test"`).
fn shell_command(cmd: &str) -> String {
    match cmd.split_once(" -lc ").or_else(|| cmd.split_once(" -c ")) {
        Some((_, inner)) => inner.trim().trim_matches(['"', '\'']).to_string(),
        None => cmd.to_string(),
    }
}

pub(super) fn log_entries(v: &Value) -> Vec<LogEntry> {
    match v["type"].as_str().unwrap_or("") {
        "item.started" => started_step(&v["item"])
            .map(|t| LogEntry::new("tool", t))
            .into_iter()
            .collect(),
        "item.completed" if v["item"]["type"] == "agent_message" => {
            let t = v["item"]["text"].as_str().unwrap_or("").trim();
            if t.is_empty() {
                vec![]
            } else {
                vec![LogEntry::new("text", t.chars().take(600).collect())]
            }
        }
        "turn.completed" => {
            let u = usage(&v["usage"]);
            vec![LogEntry::new(
                "result",
                format!(
                    "Fin du tour : {} jetons en entrée, {} en sortie",
                    u.input_tokens.unwrap_or(0),
                    u.output_tokens.unwrap_or(0)
                ),
            )]
        }
        "turn.failed" => vec![LogEntry::new(
            "error",
            v["error"]["message"].as_str().unwrap_or("").to_string(),
        )],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_codex_stream() {
        let mut p = Codex.reader();
        let lines = [
            json!({"type": "thread.started", "thread_id": "th-1"}),
            json!({"type": "item.started", "item": {"type": "command_execution", "command": "/usr/bin/zsh -lc \"sed -n '1,200p' m.py\""}}),
            json!({"type": "item.started", "item": {"type": "file_change", "changes": [{"path": "/tmp/x/m.py", "kind": "update"}]}}),
            json!({"type": "item.completed", "item": {"type": "agent_message", "text": "Corrigé m.py"}}),
            json!({"type": "turn.completed", "usage": {"input_tokens": 100, "output_tokens": 7}}),
        ];
        let events: Vec<TurnEvent> = lines.iter().flat_map(|l| p.feed(l)).collect();
        assert_eq!(events[0], TurnEvent::Session("th-1".into()));
        assert_eq!(events[1], TurnEvent::Activity("Bash sed -n '1,200p' m.py".into()));
        assert_eq!(events[2], TurnEvent::Activity("Edit m.py".into()));
        assert!(matches!(&events[4], TurnEvent::Done { ok: true, text, usage }
            if text == "Corrigé m.py" && usage.input_tokens == Some(100) && usage.cost_usd.is_none()));
        let failed = json!({"type": "turn.failed", "error": {"message": "model 'x' not found"}});
        assert!(
            matches!(&p.feed(&failed)[..], [TurnEvent::Done { ok: false, text, .. }] if text.contains("not found"))
        );
        assert_eq!(p.last_error(), None);
        assert!(p.feed(&json!({"type": "error", "message": "flux coupé"})).is_empty());
        assert_eq!(p.last_error(), Some("flux coupé"));
        // Journal : mêmes étapes, lisibles.
        assert_eq!(log_entries(&lines[2])[0].text, "Edit m.py");
        assert_eq!(log_entries(&lines[4])[0].kind, "result");
    }

    #[test]
    fn translates_autonomy() {
        assert_eq!(
            sandbox_args(Autonomy::Bypass, Some(Path::new("/b"))).unwrap(),
            ["--dangerously-bypass-approvals-and-sandbox"]
        );
        let auto = sandbox_args(Autonomy::Auto, Some(Path::new("/b"))).unwrap();
        assert_eq!(
            auto,
            [
                "-c",
                "sandbox_mode=\"workspace-write\"",
                "-c",
                "sandbox_workspace_write.network_access=true",
                "-c",
                "sandbox_workspace_write.writable_roots=[\"/b\"]"
            ]
        );
        assert_eq!(sandbox_args(Autonomy::Edits, None).unwrap(), auto[..4]);
    }

    #[test]
    fn replaces_claude_models() {
        assert_eq!(Codex.agent_model("opus"), None);
        assert_eq!(Codex.agent_model("gpt-6").as_deref(), Some("gpt-6"));
        assert_eq!(Codex.oneshot_model("opus", "gpt-6").as_deref(), Some("gpt-6"));
        assert_eq!(Codex.oneshot_model("claude-opus", " "), None);
        assert_eq!(Codex.oneshot_model("", "gpt-6").as_deref(), Some("gpt-6"));
        assert_eq!(Codex.oneshot_model("gpt-7", "gpt-6").as_deref(), Some("gpt-7"));
    }
}

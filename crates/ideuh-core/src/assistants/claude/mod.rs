//! Claude Code : `claude -p --output-format stream-json`, sessions dans un terminal
//! (`launch`), transcripts (`sessions`), hooks (`hooks`) et conversation d'un nœud (`chat`).

mod chat;
pub(crate) mod hooks;
pub(crate) mod launch;
pub(crate) mod sessions;

pub(crate) use chat::tool_output;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::{
    Assistant, AssistantId, Capabilities, Chat, ConversationSession, HeadlessTurn, LogEntry, SessionCommand,
    StoredSession, TaskSession, Trash, TurnEvent, TurnReader, first_line,
};
use crate::claude_cli::Oneshot;
use crate::context;
use crate::conversations::TailMessage;
use crate::core::Core;
use crate::error::Result;
use crate::hooks::HookOutcome;
use crate::platform::Slash;
use crate::settings::{Assistants, Rung, Settings};
use crate::tasks::Autonomy;
use crate::turns::Usage;

/// Alias de modèles de Claude : sans objet pour un autre assistant.
const ALIASES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

/// `model` est un alias de Claude (`opus`, `sonnet`…).
pub(super) fn is_alias(model: &str) -> bool {
    ALIASES.contains(&model)
}

pub struct Claude;

impl Assistant for Claude {
    fn id(&self) -> AssistantId {
        AssistantId::CLAUDE
    }

    fn name(&self) -> &str {
        "Claude"
    }

    fn process_name(&self) -> Option<String> {
        Some("claude".into())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            hooks: true,
            mcp: true,
            quotas: true,
            effort: true,
            bubblewrap: true,
            reports_cost: true,
            write_locks: true,
            slash_commands: true,
        }
    }

    /// Le bac à sable de l'autonomie « auto », dossier partagé compris, est dans les réglages
    /// passés par `launch::agent_options`.
    fn autonomy_args(&self, settings: &Settings, autonomy: Autonomy, _shared: Option<&Path>) -> Result<Vec<String>> {
        permission_args(settings, autonomy, true)
    }

    fn turn_command(&self, turn: &HeadlessTurn) -> Result<Command> {
        let binary = &turn.settings.claude.binary;
        let (options, _) = launch::agent_options(
            turn.row,
            turn.task,
            turn.settings,
            turn.system_extra,
            true,
            turn.read_only,
        )?;
        sessions::claude_program(binary)?;
        let mut cmd = crate::claude_cli::claude_command(binary, Path::new(&turn.task.cwd));
        let session = if turn.task.started { "--resume" } else { "--session-id" };
        cmd.args(["-p", session, &turn.row.session_id]);
        cmd.args(options);
        if let Some(e) = turn.effort {
            cmd.args(["--effort", e]);
        }
        cmd.args(["--output-format", "stream-json", "--verbose"])
            .arg(turn.prompt)
            .env(crate::hooks::DENY_ENV, serde_json::to_string(turn.denied)?);
        if let Some(socket) = turn.hook_socket {
            cmd.env(crate::hooks::SOCKET_ENV, socket);
        }
        if turn.settings.tasks.allow_mcp {
            cmd.env(crate::hooks::ALLOW_MCP_ENV, "1");
        }
        Ok(cmd)
    }

    fn reader(&self) -> Box<dyn TurnReader> {
        Box::new(Reader)
    }

    fn log_entries(&self, v: &Value) -> Vec<LogEntry> {
        match v["type"].as_str().unwrap_or("") {
            "assistant" => v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| match item["type"].as_str() {
                    Some("tool_use") => describe_tool(item).map(|t| LogEntry::new("tool", t)),
                    Some("text") => {
                        let t = item["text"].as_str().unwrap_or("").trim();
                        (!t.is_empty()).then(|| LogEntry::new("text", t.chars().take(600).collect()))
                    }
                    _ => None,
                })
                .collect(),
            "result" => vec![LogEntry::new(
                if v["is_error"].as_bool() == Some(true) {
                    "error"
                } else {
                    "result"
                },
                format!(
                    "Fin du tour : {} échange(s){}",
                    v["num_turns"].as_u64().unwrap_or(0),
                    v["total_cost_usd"]
                        .as_f64()
                        .map(|c| format!(", {c:.2} $ (équivalent API)"))
                        .unwrap_or_default()
                ),
            )],
            _ => vec![],
        }
    }

    fn read_chat(&self, line: &Value, chat: &mut Chat) -> bool {
        chat::read(line, chat)
    }

    /// Claude a déjà enregistré un transcript sous l'identifiant choisi par IDEuh.
    fn session_started(&self, cwd: &Path, session: &str, _own: Option<&str>) -> bool {
        sessions::transcript_path(cwd, session).is_some_and(|p| p.exists())
    }

    fn ladder<'a>(&'a self, settings: &'a Assistants) -> &'a [Rung] {
        &settings.claude_ladder
    }

    fn has_ladder(&self, _settings: &Assistants) -> bool {
        true
    }

    /// Les alias, que Claude Code résout lui-même.
    fn models(&self, _settings: &Assistants) -> Vec<String> {
        ALIASES.map(String::from).to_vec()
    }

    /// Le modèle par défaut des réglages est celui de Codex : jamais pour Claude.
    fn oneshot_model(&self, model: &str, _default: &str) -> Option<String> {
        self.agent_model(model)
    }

    fn installed(&self, settings: &Settings) -> bool {
        sessions::claude_program(&settings.claude.binary).is_ok()
    }

    fn quota(&self, settings: &Settings) -> Option<Result<crate::claude_cli::Usage>> {
        Some(crate::claude_cli::read_usage(&settings.claude.binary))
    }

    fn run_oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String> {
        call.run_print(settings, cwd, prompt)
    }

    /// Sans modèle demandé, l'historique garde celui que l'appelant a noté.
    fn recorded_model(&self, used: Option<String>, noted: Option<String>) -> Option<String> {
        used.or(noted)
    }

    fn interactive_command(&self, core: &Core, session: &ConversationSession) -> Result<SessionCommand> {
        let mcp = self.mcp_args(core, session.root)?;
        launch::conversation(core, session, mcp, self.install_hooks()?)
    }

    fn task_command(&self, session: &TaskSession) -> Result<SessionCommand> {
        launch::task(session)
    }

    fn stored_sessions(&self, root: &Path) -> Vec<StoredSession> {
        self.sessions_dir(root)
            .map(|d| sessions::sessions_from(&d))
            .unwrap_or_default()
    }

    fn sessions_dir(&self, root: &Path) -> Option<PathBuf> {
        sessions::claude_sessions_dir(root)
    }

    fn session_journal(&self, root: &Path, id: &str) -> Option<PathBuf> {
        sessions::transcript_path(root, id)
    }

    fn session_title(&self, path: &Path) -> Option<String> {
        sessions::transcript_title(path)
    }

    fn session_messages(&self, path: &Path, limit: usize) -> Vec<TailMessage> {
        sessions::tail_messages(path, limit)
    }

    fn session_context(&self, path: &Path) -> Option<context::Turn> {
        context::claude_context(path)
    }

    /// Le dossier compagnon d'un transcript (`<id>/`) porte les sous-agents et résultats d'outils.
    fn session_companion(&self, path: &Path) -> Option<PathBuf> {
        Some(path.with_extension(""))
    }

    fn delete_session(&self, root: &Path, id: Option<&str>, trash: &Trash) -> Result<()> {
        match id.zip(self.sessions_dir(root)) {
            Some((id, dir)) => sessions::delete_from(&dir, id, trash),
            None => Ok(()),
        }
    }

    fn install_hooks(&self) -> Result<Vec<String>> {
        Ok(match hooks::settings_value() {
            Some(value) => vec![
                "--settings".into(),
                hooks::settings_arg(&hooks::settings_name(), &value),
            ],
            None => vec![],
        })
    }

    fn hook(&self, input: &str, deny: Option<&str>, allow_mcp: bool) -> HookOutcome {
        hooks::outcome(input, deny, allow_mcp)
    }

    fn mcp_args(&self, core: &Core, root: &Path) -> Result<Vec<String>> {
        Ok(match crate::mcp::conversation_server(core, root) {
            Some(server) => vec!["--mcp-config".into(), mcp_config(&server)],
            None => vec![],
        })
    }
}

/// Valeur de `--mcp-config` : le serveur `ideuh` (figée par contracts).
pub(crate) fn mcp_config(server: &Value) -> String {
    serde_json::json!({ "mcpServers": { "ideuh": server } }).to_string()
}

/// Options des réglages (celles du mode Bypass comprises) et mode de permission.
pub(crate) fn permission_args(settings: &Settings, autonomy: Autonomy, headless: bool) -> Result<Vec<String>> {
    let mut args = settings.claude.launch_args(autonomy == Autonomy::Bypass)?;
    let mode = match autonomy {
        // Sans interface, le mode auto refuse les écritures qu'il ne sait pas juger : les
        // modifications sont acceptées (dans le worktree), les commandes passent par le bac à sable.
        Autonomy::Auto if headless => "acceptEdits",
        Autonomy::Auto => "auto",
        Autonomy::Edits => "acceptEdits",
        Autonomy::Bypass => return Ok(args),
    };
    args.extend(["--permission-mode".into(), mode.into()]);
    Ok(args)
}

/// Lecteur de `--output-format stream-json`.
struct Reader;

impl TurnReader for Reader {
    fn feed(&mut self, v: &Value) -> Vec<TurnEvent> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or("") {
            "assistant" => {
                for item in v["message"]["content"].as_array().into_iter().flatten() {
                    match item["type"].as_str() {
                        Some("tool_use") => out.extend(describe_tool(item).map(TurnEvent::Activity)),
                        Some("text") => {
                            let text = first_line(item["text"].as_str().unwrap_or(""), 120);
                            if !text.is_empty() {
                                out.push(TurnEvent::Activity(text));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "user" => out.extend(sandbox_failure(v).map(TurnEvent::SandboxFailure)),
            "result" => out.push(TurnEvent::Done {
                ok: v["is_error"].as_bool() != Some(true),
                text: v["result"].as_str().unwrap_or("").to_string(),
                usage: Usage::from_reply(v),
            }),
            _ => {}
        }
        out
    }
}

/// Résultat d'outil montrant l'échec du bac à sable (`bwrap: …`) : sa première ligne.
fn sandbox_failure(v: &Value) -> Option<String> {
    v["message"]["content"].as_array()?.iter().find_map(|c| {
        if c["type"] != "tool_result" {
            return None;
        }
        tool_output(&c["content"])
            .lines()
            .find(|l| l.trim_start().starts_with("bwrap:"))
            .map(|l| l.trim().chars().take(160).collect())
    })
}

/// Résumé lisible d'un appel d'outil (`Edit math.ts`, `Bash npm test`…).
fn describe_tool(item: &Value) -> Option<String> {
    let name = item["name"].as_str()?;
    let input = &item["input"];
    let detail = [
        "file_path",
        "notebook_path",
        "command",
        "pattern",
        "path",
        "url",
        "description",
    ]
    .iter()
    .find_map(|k| input[*k].as_str())
    .map(|d| {
        let d = d.lines().next().unwrap_or("");
        let base = if d.starts_with('/') {
            Path::new(d).file_name().map(|f| f.slash()).unwrap_or_default()
        } else {
            d.to_string()
        };
        base.chars().take(80).collect::<String>()
    })
    .unwrap_or_default();
    Some(format!("{name} {detail}").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_claude_stream() {
        let mut p = Claude.reader();
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Edit", "input": {"file_path": "/wt/src/math.ts"}},
            {"type": "text", "text": "Fait.\nDétails"}]}});
        assert_eq!(
            p.feed(&tool),
            [
                TurnEvent::Activity("Edit math.ts".into()),
                TurnEvent::Activity("Fait.".into())
            ]
        );
        let done = json!({"type": "result", "is_error": false, "result": "ok", "total_cost_usd": 0.1});
        assert!(
            matches!(&p.feed(&done)[..], [TurnEvent::Done { ok: true, text, usage }] if text == "ok" && usage.cost_usd == Some(0.1))
        );
        // Les lignes de Codex ne sont pas les siennes.
        assert!(p.feed(&json!({"type": "turn.completed", "usage": {}})).is_empty());
    }

    #[test]
    fn describes_tools() {
        let edit = json!({"name": "Edit", "input": {"file_path": "/wt/src/math.ts"}});
        assert_eq!(describe_tool(&edit).unwrap(), "Edit math.ts");
        let bash = json!({"name": "Bash", "input": {"command": "npm test\nsuite"}});
        assert_eq!(describe_tool(&bash).unwrap(), "Bash npm test");
    }

    #[test]
    fn spots_sandbox_failures() {
        let events = |content: Value| {
            Claude.reader().feed(&json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": content }
            ] } }))
        };
        assert_eq!(
            events(json!("bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted")),
            [TurnEvent::SandboxFailure(
                "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted".into()
            )]
        );
        let blocks = json!([{ "type": "text", "text": "Exit code 1\nbwrap: setting up uid map: Permission denied" }]);
        assert_eq!(events(blocks).len(), 1);
        assert!(events(json!("FAILED tests/unit")).is_empty());
    }

    #[test]
    fn translates_autonomy() {
        let mut settings = Settings::default();
        settings.claude.args = vec![];
        settings.claude.bypass_args = vec!["--sans-limite".into()];
        let args = |a| Claude.autonomy_args(&settings, a, None).unwrap();
        assert_eq!(args(Autonomy::Auto), ["--permission-mode", "acceptEdits"]);
        assert_eq!(args(Autonomy::Edits), ["--permission-mode", "acceptEdits"]);
        assert_eq!(args(Autonomy::Bypass), ["--sans-limite"]);
        assert_eq!(
            permission_args(&settings, Autonomy::Auto, false).unwrap(),
            ["--permission-mode", "auto"]
        );
    }

    #[test]
    fn keeps_its_models() {
        assert_eq!(Claude.oneshot_model(" opus ", "gpt-6").as_deref(), Some("opus"));
        assert_eq!(Claude.oneshot_model("", "gpt-6"), None);
        assert_eq!(Claude.agent_model("haiku").as_deref(), Some("haiku"));
        assert_eq!(Claude.agent_model(" "), None);
    }
}

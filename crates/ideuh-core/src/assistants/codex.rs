//! Codex CLI : `codex exec --json`. Le modèle local (local.rs) passe par le même outil et
//! reprend ce qui est commun ici.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::{
    Assistant, AssistantId, Capabilities, ConversationSession, HeadlessTurn, LogEntry, SessionCommand, StoredSession,
    TaskSession, Trash, TurnEvent, TurnReader, claude, first_line, some_model, valid_session,
};
use crate::claude_cli::Oneshot;
use crate::context;
use crate::conversations::TailMessage;
use crate::core::Core;
use crate::error::{Error, Result};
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
        exec_turn(self, None, turn)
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

    fn installed(&self, settings: &Settings) -> bool {
        let program = crate::codex_cli::program(&settings.tasks.codex_binary);
        // Un chemin des réglages est rendu tel quel, ou un nom à chercher dans le PATH.
        program.is_ok_and(|path| path.is_file() || crate::tasks::find_in_path(&path.to_string_lossy()).is_some())
    }

    fn quota(&self, _settings: &Settings) -> Option<Result<crate::claude_cli::Usage>> {
        Some(crate::codex_sessions::usage())
    }

    fn run_oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String> {
        oneshot(self, None, call, settings, cwd, prompt)
    }

    fn interactive_command(&self, core: &Core, session: &ConversationSession) -> Result<SessionCommand> {
        conversation(self, core, session)
    }

    fn task_command(&self, session: &TaskSession) -> Result<SessionCommand> {
        task(session, None)
    }

    fn follow_session(&self, core: &Core, id: &str, cwd: &Path, known: Option<String>, bind: Box<dyn Fn(&str) + Send>) {
        crate::codex_sessions::follow(core, id, cwd, known, bind);
    }

    /// Codex choisit l'identifiant : seul celui rattaché à la conversation compte.
    fn tool_session<'a>(&self, _id: &'a str, recorded: Option<&'a str>) -> Option<&'a str> {
        recorded
    }

    fn claim_session(&self, id: &str) {
        crate::codex_sessions::claim(id);
    }

    fn stored_sessions(&self, root: &Path) -> Vec<StoredSession> {
        crate::codex_sessions::sessions_in(root)
            .into_iter()
            .map(|s| StoredSession {
                id: s.id,
                path: s.path,
                started: Some(s.started),
            })
            .collect()
    }

    fn session_journal(&self, _root: &Path, id: &str) -> Option<PathBuf> {
        crate::codex_sessions::journal_of(id)
    }

    fn session_title(&self, path: &Path) -> Option<String> {
        crate::codex_sessions::title(path)
    }

    fn session_messages(&self, path: &Path, limit: usize) -> Vec<TailMessage> {
        crate::codex_sessions::tail_messages(path, limit)
    }

    fn session_context(&self, path: &Path) -> Option<context::Turn> {
        crate::codex_sessions::context_of(path)
    }

    fn delete_session(&self, _root: &Path, id: Option<&str>, trash: &Trash) -> Result<()> {
        let Some(id) = id else {
            return Ok(());
        };
        // Même règle que pour Claude : un identifiant vide ou malformé n'atteint jamais la recherche.
        if !valid_session(id) {
            return Err(Error::msg(format!("identifiant de session invalide : « {id} »")));
        }
        match crate::codex_sessions::codex_home() {
            Some(home) => crate::codex_sessions::delete_from(&home, id, trash),
            None => Ok(()),
        }
    }

    fn mcp_args(&self, core: &Core, root: &Path) -> Result<Vec<String>> {
        Ok(crate::mcp::conversation_server(core, root)
            .map(|server| mcp_options(&server))
            .unwrap_or_default())
    }
}

/// Appel ponctuel par `codex exec`, pour `assistant` (Codex ou modèle local).
pub(super) fn oneshot(
    assistant: &dyn Assistant,
    provider: Option<&str>,
    call: &Oneshot,
    settings: &Settings,
    cwd: &Path,
    prompt: &str,
) -> Result<String> {
    let model = assistant.oneshot_model(call.model, &settings.assistants.codex_model);
    crate::codex_cli::oneshot(
        settings,
        provider,
        call.what,
        model.as_deref(),
        call.effort,
        call.schema,
        call.timeout,
        call.cancel,
        cwd,
        prompt,
    )
}

/// Conversation : `codex resume <id>` une fois la session connue, sinon `codex`.
pub(super) fn conversation(
    assistant: &dyn Assistant,
    core: &Core,
    session: &ConversationSession,
) -> Result<SessionCommand> {
    let settings = session.settings;
    crate::codex_cli::ensure_trusted(session.root, settings);
    let mut args = Vec::new();
    if let Some(codex_id) = session.resume {
        args.extend(["resume".to_string(), codex_id.to_string()]);
    }
    let model = settings.assistants.codex_model.trim();
    if !model.is_empty() {
        args.extend(["-m".to_string(), model.to_string()]);
    }
    if session.bypass {
        args.push("--dangerously-bypass-approvals-and-sandbox".into());
    }
    // Serveur MCP d'IDEuh : orchestrateur pilotable depuis la conversation.
    args.extend(assistant.mcp_args(core, session.root)?);
    Ok(SessionCommand {
        program: crate::codex_cli::program(&settings.tasks.codex_binary)?.slash(),
        args,
        env: Vec::new(),
        plugin: false,
    })
}

/// Session interactive pour la tâche : reprise de son fil s'il existe (agent de graphe
/// compris), sinon nouvelle session avec la consigne. L'autonomie devient le bac à sable et les
/// approbations de Codex.
pub(super) fn task(session: &TaskSession, provider: Option<&str>) -> Result<SessionCommand> {
    let (row, task, settings) = (session.row, session.task, session.settings);
    crate::codex_cli::ensure_trusted(Path::new(&task.worktree), settings);
    let mut args = Vec::new();
    if let Some(thread) = &row.executor_session {
        args.extend(["resume".to_string(), thread.clone()]);
    }
    let model = row
        .model
        .as_deref()
        .filter(|m| oneshot_model(m, "").as_deref() == Some(*m));
    if let Some(m) = model
        .or(Some(settings.assistants.codex_model.as_str()))
        .filter(|m| !m.trim().is_empty())
    {
        args.extend(["-m".to_string(), m.trim().to_string()]);
    }
    if let Some(provider) = provider {
        args.extend(["-c".to_string(), crate::codex_cli::provider_option(provider)]);
    }
    match row.autonomy {
        Autonomy::Bypass => args.push("--dangerously-bypass-approvals-and-sandbox".into()),
        // Écritures dans le worktree, réseau permis (gestionnaires de paquets), questions
        // seulement quand Codex sort du bac à sable.
        Autonomy::Auto => args.extend(
            [
                "-s",
                "workspace-write",
                "-a",
                "on-request",
                "-c",
                "sandbox_workspace_write.network_access=true",
            ]
            .map(String::from),
        ),
        // Sans réseau, contrairement à un tour sans interface (`sandbox_args`) : quelqu'un est là
        // pour répondre, une installation de paquets passe par une question.
        Autonomy::Edits => args.extend(["-s", "workspace-write", "-a", "on-request"].map(String::from)),
    }
    let shared = crate::tasks::storage::shared_target_for(session.root, &settings.tasks);
    if let Some(dir) = &shared
        && row.autonomy != Autonomy::Bypass
    {
        let roots = serde_json::to_string(&[dir])?;
        args.extend(["-c".into(), format!("sandbox_workspace_write.writable_roots={roots}")]);
    }
    // Première ouverture : consigne de la tâche (et règles du worktree) en premier message.
    if row.executor_session.is_none() && !row.prompt.is_empty() {
        let system = crate::tasks::agent_system_prompt(row, task, shared.as_deref(), "", session.read_only);
        args.push(format!("{system}\n\n---\n\n{}", row.prompt));
    }
    Ok(SessionCommand {
        program: crate::codex_cli::program(&settings.tasks.codex_binary)?.slash(),
        args,
        env: Vec::new(),
        plugin: false,
    })
}

/// Le serveur `ideuh` pour Codex : options `-c mcp_servers.ideuh.*` (valeurs TOML).
pub(crate) fn mcp_options(server: &Value) -> Vec<String> {
    let toml_of = |v: &Value| -> Option<String> {
        let t: toml::Value = serde_json::from_value(v.clone()).ok()?;
        Some(match t {
            toml::Value::Table(table) => {
                let fields: Vec<String> = table.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                format!("{{ {} }}", fields.join(", "))
            }
            other => other.to_string(),
        })
    };
    ["command", "args", "env"]
        .iter()
        .filter_map(|k| {
            Some([
                "-c".to_string(),
                format!("mcp_servers.ideuh.{k}={}", toml_of(&server[*k])?),
            ])
        })
        .flatten()
        .collect()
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
/// partagé), réseau permis pour les gestionnaires de paquets, comme le bac à sable de Claude, et
/// aussi en autonomie « edits » : personne ne peut répondre à une demande d'accès au réseau. Les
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

/// Tour de `codex exec` pour `assistant` (Codex ou modèle local, servi par `provider`).
pub(super) fn exec_turn(assistant: &dyn Assistant, provider: Option<&str>, turn: &HeadlessTurn) -> Result<Command> {
    let row = turn.row;
    let shared = crate::tasks::storage::shared_target_for(turn.root, &turn.settings.tasks);
    let model = row.model.as_deref().unwrap_or(&turn.settings.assistants.codex_model);
    let mut cmd = crate::codex_cli::exec_command(turn.settings, provider, Path::new(&turn.task.cwd), Some(model))?;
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
    fn refuses_a_malformed_session_id_before_searching() {
        let trashed = std::cell::Cell::new(false);
        let trash = |_: &Path| {
            trashed.set(true);
            Ok(())
        };
        for id in ["", "../x", "a b"] {
            assert!(
                Codex.delete_session(Path::new("/p"), Some(id), &trash).is_err(),
                "{id:?}"
            );
        }
        assert!(!trashed.get());
        assert!(Codex.delete_session(Path::new("/p"), None, &trash).is_ok());
    }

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

    /// Réseau en autonomie « edits » : permis sans interface, sur demande dans un terminal.
    #[test]
    fn network_depends_on_someone_answering() {
        let network = |args: &[String]| args.iter().any(|a| a == "sandbox_workspace_write.network_access=true");
        let mut fixture = super::super::testing::TaskFixture::new("Corrige le test");
        fixture.settings.tasks.codex_binary = "/opt/codex".into();
        fixture.settings.claude.trust_projects = false;
        for (autonomy, terminal) in [(Autonomy::Edits, false), (Autonomy::Auto, true)] {
            fixture.row.autonomy = autonomy;
            assert!(network(&sandbox_args(autonomy, None).unwrap()));
            assert_eq!(network(&task(&fixture.session(), None).unwrap().args), terminal);
        }
    }

    #[test]
    fn mcp_server_for_codex() {
        let server =
            json!({"type": "stdio", "command": "/opt/ideuh", "args": ["--mcp"], "env": {"IDEUH_PROJECT": "/p"}});
        assert_eq!(
            mcp_options(&server),
            [
                "-c",
                "mcp_servers.ideuh.command=\"/opt/ideuh\"",
                "-c",
                "mcp_servers.ideuh.args=[\"--mcp\"]",
                "-c",
                "mcp_servers.ideuh.env={ IDEUH_PROJECT = \"/p\" }"
            ]
        );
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

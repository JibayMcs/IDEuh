//! Exécuteurs des agents sans interface : commande d'un tour (Claude Code, Codex CLI, ou un
//! modèle local servi par Ollama et piloté par Codex CLI) et lecture de leur flux
//! d'événements JSON (une ligne par événement), pour l'activité, le journal et l'historique.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use tauri::Manager;

use super::*;
use crate::orchestrator::Executor;
use crate::tasks::{TaskInfo, TaskRow};
use crate::turns::Usage;

/// Ce qu'un tour d'agent produit, lu ligne à ligne.
#[derive(Debug, PartialEq)]
pub(super) enum Event {
    /// Outil appelé ou message de l'agent (activité affichée sur le nœud).
    Activity(String),
    /// Session à reprendre au tour suivant (Codex : identifiant du fil).
    Session(String),
    /// Fin du tour : réussite, dernier message, consommation.
    Done { ok: bool, text: String, usage: Usage },
}

/// Lecteur du flux d'un tour.
#[derive(Default)]
pub(super) struct Parser {
    last_message: String,
    /// Dernière erreur signalée en cours de route (Codex), si le tour s'arrête sans fin propre.
    pub last_error: Option<String>,
}

fn first_line(text: &str, max: usize) -> String {
    text.trim().lines().next().unwrap_or("").chars().take(max).collect()
}

impl Parser {
    pub fn feed(&mut self, v: &Value) -> Vec<Event> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or("") {
            // Claude Code (`--output-format stream-json`).
            "assistant" => {
                for item in v["message"]["content"].as_array().into_iter().flatten() {
                    match item["type"].as_str() {
                        Some("tool_use") => out.extend(describe_tool(item).map(Event::Activity)),
                        Some("text") => {
                            let text = first_line(item["text"].as_str().unwrap_or(""), 120);
                            if !text.is_empty() {
                                out.push(Event::Activity(text));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "result" => out.push(Event::Done {
                ok: v["is_error"].as_bool() != Some(true),
                text: v["result"].as_str().unwrap_or("").to_string(),
                usage: Usage::from_claude(v),
            }),
            // Codex CLI (`codex exec --json`).
            "thread.started" => out.extend(v["thread_id"].as_str().map(|id| Event::Session(id.to_string()))),
            "item.started" | "item.completed" => {
                let item = &v["item"];
                let started = v["type"] == "item.started";
                match item["type"].as_str() {
                    Some("command_execution") if started => {
                        let cmd = shell_command(item["command"].as_str().unwrap_or(""));
                        out.push(Event::Activity(format!("Bash {}", first_line(&cmd, 80))));
                    }
                    Some("file_change") if started => {
                        let files: Vec<String> = item["changes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|c| c["path"].as_str())
                            .map(|p| {
                                Path::new(p)
                                    .file_name()
                                    .map_or(p.into(), |f| f.to_string_lossy().into_owned())
                            })
                            .collect();
                        out.push(Event::Activity(format!("Edit {}", files.join(", "))));
                    }
                    Some("agent_message") if !started => {
                        let text = item["text"].as_str().unwrap_or("").to_string();
                        let line = first_line(&text, 120);
                        if !line.is_empty() {
                            out.push(Event::Activity(line));
                        }
                        self.last_message = text;
                    }
                    _ => {}
                }
            }
            "turn.completed" => out.push(Event::Done {
                ok: true,
                text: std::mem::take(&mut self.last_message),
                usage: codex_usage(&v["usage"]),
            }),
            "turn.failed" => out.push(Event::Done {
                ok: false,
                text: v["error"]["message"].as_str().unwrap_or("échec de Codex").to_string(),
                usage: Usage::default(),
            }),
            "error" => self.last_error = v["message"].as_str().map(String::from),
            _ => {}
        }
        out
    }
}

fn codex_usage(u: &Value) -> Usage {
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

/// Résumé lisible d'un appel d'outil de Claude (`Edit math.ts`, `Bash npm test`…).
pub(super) fn describe_tool(item: &Value) -> Option<String> {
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
            Path::new(d)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            d.to_string()
        };
        base.chars().take(80).collect::<String>()
    })
    .unwrap_or_default();
    Some(format!("{name} {detail}").trim().to_string())
}

/// Étapes d'une ligne du journal d'un tour, pour le détail du nœud.
pub(super) fn log_entries(v: &Value) -> Vec<agent::LogEntry> {
    let entry = |kind: &str, text: String| agent::LogEntry {
        kind: kind.into(),
        text,
    };
    match v["type"].as_str().unwrap_or("") {
        "assistant" => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| match item["type"].as_str() {
                Some("tool_use") => describe_tool(item).map(|t| entry("tool", t)),
                Some("text") => {
                    let t = item["text"].as_str().unwrap_or("").trim();
                    (!t.is_empty()).then(|| entry("text", t.chars().take(600).collect()))
                }
                _ => None,
            })
            .collect(),
        "result" => vec![entry(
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
        "item.started" => {
            let events = Parser::default().feed(v);
            events
                .into_iter()
                .filter_map(|e| match e {
                    Event::Activity(t) => Some(entry("tool", t)),
                    _ => None,
                })
                .collect()
        }
        "item.completed" if v["item"]["type"] == "agent_message" => {
            let t = v["item"]["text"].as_str().unwrap_or("").trim();
            if t.is_empty() {
                vec![]
            } else {
                vec![entry("text", t.chars().take(600).collect())]
            }
        }
        "turn.completed" => {
            let u = codex_usage(&v["usage"]);
            vec![entry(
                "result",
                format!(
                    "Fin du tour : {} jetons en entrée, {} en sortie",
                    u.input_tokens.unwrap_or(0),
                    u.output_tokens.unwrap_or(0)
                ),
            )]
        }
        "turn.failed" => vec![entry("error", v["error"]["message"].as_str().unwrap_or("").to_string())],
        _ => vec![],
    }
}

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

/// Commande d'un tour d'agent. `started` : l'agent a déjà une session à reprendre.
#[allow(clippy::too_many_arguments)]
pub(super) fn command(
    ctx: &Ctx,
    graph: &Graph,
    node: &str,
    row: &TaskRow,
    task: &TaskInfo,
    prompt: &str,
    started: bool,
    extra: &str,
) -> Result<Command> {
    let cwd = Path::new(&task.cwd);
    let mut cmd = match row.executor {
        Executor::Claude => {
            let (options, _) = crate::tasks::agent_options(row, task, &ctx.settings, extra, true)?;
            crate::conversations::claude_program(&ctx.settings.claude.binary)?;
            let mut cmd = crate::claude_cli::claude_command(&ctx.settings.claude.binary, cwd);
            cmd.arg("-p");
            if started {
                cmd.args(["--resume", &row.session_id]);
            } else {
                cmd.args(["--session-id", &row.session_id]);
            }
            cmd.args(options)
                .args(["--output-format", "stream-json", "--verbose"])
                .arg(prompt)
                .env(
                    crate::hooks::DENY_ENV,
                    serde_json::to_string(&denied_paths(graph, node))?,
                );
            if let Some(socket) = ctx.app.as_ref().and_then(|a| a.try_state::<crate::hooks::HookSocket>()) {
                cmd.env(crate::hooks::SOCKET_ENV, &socket.0);
            }
            if ctx.settings.tasks.allow_mcp {
                cmd.env(crate::hooks::ALLOW_MCP_ENV, "1");
            }
            cmd
        }
        Executor::Codex | Executor::Local => {
            if row.executor == Executor::Local {
                ollama_ready()?;
            }
            let shared = crate::tasks::storage::shared_target_for(&ctx.root, &ctx.settings.tasks);
            let mut cmd = Command::new(codex_program(&ctx.settings.tasks.codex_binary)?);
            cmd.current_dir(cwd);
            crate::process::child_env(&mut cmd);
            cmd.arg("exec");
            let resume = row.executor_session.as_deref().filter(|_| started);
            if let Some(session) = resume {
                cmd.args(["resume", session]);
            }
            cmd.args(["--json", "--skip-git-repo-check"]);
            if let Some(model) = row.model.as_deref() {
                cmd.args(["-m", model]);
            }
            if row.executor == Executor::Local {
                cmd.args(["-c", "model_provider=\"ollama\""]);
            }
            if row.autonomy == crate::tasks::Autonomy::Bypass {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            } else {
                // Écritures limitées au worktree (et au dossier de build partagé), réseau permis
                // pour les gestionnaires de paquets, comme le bac à sable de Claude.
                cmd.args(["-c", "sandbox_mode=\"workspace-write\""])
                    .args(["-c", "sandbox_workspace_write.network_access=true"]);
                if let Some(dir) = &shared {
                    let roots = serde_json::to_string(&[dir])?;
                    cmd.args(["-c", &format!("sandbox_workspace_write.writable_roots={roots}")]);
                }
            }
            // Pas de consigne système avec Codex : elle ouvre le premier message.
            if resume.is_some() {
                cmd.arg(prompt);
            } else {
                let system = crate::tasks::agent_system_prompt(row, task, shared.as_deref(), extra);
                cmd.arg(format!("{system}\n\n---\n\n{prompt}"));
            }
            cmd
        }
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let vars = crate::tasks::task_vars(&ctx.root, row, task);
    for (k, v) in crate::tasks::worktree_env(&ctx.root, &ctx.settings.tasks, &vars) {
        // Dans le bac à sable (autonomie auto), le serveur de sccache ne démarre pas toujours
        // et ses échecs cassent les builds de l'agent : compilation directe.
        if k == "RUSTC_WRAPPER" && row.autonomy == crate::tasks::Autonomy::Auto {
            continue;
        }
        cmd.env(k, v);
    }
    Ok(cmd)
}

/// Codex CLI : chemin des réglages, sinon recherché dans le PATH et les dossiers d'outils.
fn codex_program(configured: &str) -> Result<std::path::PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        return Ok(configured.into());
    }
    crate::tasks::find_in_path("codex").ok_or_else(|| {
        Error::msg(
            "Codex CLI introuvable : installez-le (npm install -g @openai/codex) ou indiquez son \
             chemin dans Préférences > Tâches",
        )
    })
}

/// Serveur Ollama joignable (adresse de `OLLAMA_HOST`, sinon locale par défaut).
fn ollama_ready() -> Result<()> {
    let host = std::env::var("OLLAMA_HOST").unwrap_or_default();
    let host = host.trim().trim_start_matches("http://");
    let addr = if host.is_empty() { "127.0.0.1:11434" } else { host };
    let reachable = std::net::ToSocketAddrs::to_socket_addrs(addr)
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok());
    if reachable {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "Ollama ne répond pas ({addr}) : lancez « ollama serve » (ou le service ollama), puis relancez le nœud"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_claude_stream() {
        let mut p = Parser::default();
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Edit", "input": {"file_path": "/wt/src/math.ts"}},
            {"type": "text", "text": "Fait.\nDétails"}]}});
        assert_eq!(
            p.feed(&tool),
            [Event::Activity("Edit math.ts".into()), Event::Activity("Fait.".into())]
        );
        let done = json!({"type": "result", "is_error": false, "result": "ok", "total_cost_usd": 0.1});
        assert!(
            matches!(&p.feed(&done)[..], [Event::Done { ok: true, text, usage }] if text == "ok" && usage.cost_usd == Some(0.1))
        );
    }

    #[test]
    fn reads_codex_stream() {
        let mut p = Parser::default();
        let lines = [
            json!({"type": "thread.started", "thread_id": "th-1"}),
            json!({"type": "item.started", "item": {"type": "command_execution", "command": "/usr/bin/zsh -lc \"sed -n '1,200p' m.py\""}}),
            json!({"type": "item.started", "item": {"type": "file_change", "changes": [{"path": "/tmp/x/m.py", "kind": "update"}]}}),
            json!({"type": "item.completed", "item": {"type": "agent_message", "text": "Corrigé m.py"}}),
            json!({"type": "turn.completed", "usage": {"input_tokens": 100, "output_tokens": 7}}),
        ];
        let events: Vec<Event> = lines.iter().flat_map(|l| p.feed(l)).collect();
        assert_eq!(events[0], Event::Session("th-1".into()));
        assert_eq!(events[1], Event::Activity("Bash sed -n '1,200p' m.py".into()));
        assert_eq!(events[2], Event::Activity("Edit m.py".into()));
        assert!(matches!(&events[4], Event::Done { ok: true, text, usage }
            if text == "Corrigé m.py" && usage.input_tokens == Some(100) && usage.cost_usd.is_none()));
        let failed = json!({"type": "turn.failed", "error": {"message": "model 'x' not found"}});
        assert!(matches!(&p.feed(&failed)[..], [Event::Done { ok: false, text, .. }] if text.contains("not found")));
        // Journal : mêmes étapes, lisibles.
        assert_eq!(log_entries(&lines[2])[0].text, "Edit m.py");
        assert_eq!(log_entries(&lines[4])[0].kind, "result");
    }

    #[test]
    fn describes_tools() {
        let edit = serde_json::json!({"name": "Edit", "input": {"file_path": "/wt/src/math.ts"}});
        assert_eq!(describe_tool(&edit).unwrap(), "Edit math.ts");
        let bash = serde_json::json!({"name": "Bash", "input": {"command": "npm test\nsuite"}});
        assert_eq!(describe_tool(&bash).unwrap(), "Bash npm test");
    }
}

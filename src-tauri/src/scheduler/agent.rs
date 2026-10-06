//! Nœud agent : tâche parallèle, tours de Claude sans interface (`claude -p --output-format
//! stream-json`), gates, relecture, file d'intégration et réparations ; journal des tours.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::atomic::AtomicU32;

use tauri::Manager;

use super::nodes::explorations;
use super::*;
use crate::gates::Gate;
use crate::settings::ReviewMode;
use crate::tasks::{NewTask, TaskInfo, find, info, repo_paths};
use crate::turns::{Outcome, Turn, TurnKind, Usage};

const TURN_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Consigne complète de l'agent : objectif, critères, fichiers prévus, vérifications, et les
/// rapports d'exploration qui le précèdent.
fn first_prompt(graph: &Graph, node: &GraphNode) -> String {
    let mut p = node.goal.trim().to_string();
    for (title, report) in explorations(graph, node) {
        p += &format!("\n\n## Exploration préalable : {title}\n{report}");
    }
    if !node.acceptance.is_empty() {
        p += &format!("\n\nCritères d'acceptation :\n- {}", node.acceptance.join("\n- "));
    }
    if !node.paths.is_empty() {
        p += &format!("\n\nFichiers prévus : {}", node.paths.join(", "));
    }
    if !node.checks.is_empty() {
        p += &format!("\n\nVérifications propres à la tâche : {}", node.checks.join(" ; "));
    }
    p
}

fn system_extra(graph: &Graph) -> String {
    format!(
        "Cette tâche fait partie du graphe « {} », exécuté par l'orchestrateur d'IDEuh sans \
         interface : personne ne répondra à tes questions pendant ton tour, avance seul. Les \
         vérifications du projet sont lancées après ton tour ; en cas d'échec, tu recevras leur \
         rapport. Les fichiers verrouillés par d'autres tâches en cours te sont interdits en \
         écriture. Ne committe pas : IDEuh committe lui-même ton travail avant de l'intégrer.",
        graph.title
    )
}

fn task_of(ctx: &Ctx, task_id: &str) -> Result<(crate::tasks::TaskRow, TaskInfo)> {
    let (workdir, sub) = repo_paths(&ctx.root)?;
    let db = ctx.db()?;
    let row = find(&db, task_id)?;
    let info = info(&db, &ctx.root, (&workdir, &sub), &row);
    Ok((row, info))
}

pub(super) fn run_agent(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    let model = node.model.clone().unwrap_or_else(|| graph.config.agent_model.clone());
    // Tâche du nœud : créée au premier lancement, depuis l'état intégré de ses dépendances.
    let task_id = match &node.task_id {
        Some(t) if task_of(ctx, t).is_ok_and(|(_, i)| i.exists) => t.clone(),
        _ => {
            let (branch, _) = crate::integration::open_or_create(&ctx.root)?;
            let created = crate::tasks::create(
                &ctx.root,
                NewTask {
                    title: node.title.clone(),
                    prompt: first_prompt(graph, node),
                    base: Some(branch),
                    model: Some(model.clone()),
                    autonomy: graph.config.autonomy,
                },
            )?;
            ctx.db()?
                .execute(
                    "UPDATE graph_nodes SET task_id = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                    params![created.task.id, ctx.graph, node.id],
                )
                .map_err(sql)?;
            created.task.id
        }
    };

    let (_, task) = task_of(ctx, &task_id)?;
    if !task.started {
        ctx.set(&node.id, NodeState::Running, None)?;
        agent_turn(ctx, &node.id, &task_id, &first_prompt(graph, node), TurnKind::Agent)?;
    } else if crate::turns::last_agent_interrupted(&ctx.db()?, ctx.graph, &node.id)? {
        // Tour coupé par la fermeture d'IDEuh : l'agent reprend sa session et termine.
        ctx.set(&node.id, NodeState::Running, Some("Reprise du tour interrompu"))?;
        agent_turn(ctx, &node.id, &task_id, RESUME_PROMPT, TurnKind::Agent)?;
    }
    let checks: Vec<Gate> = node
        .checks
        .iter()
        .enumerate()
        .map(|(i, c)| Gate::new(&format!("{} : vérification {}", node.id, i + 1), c, ""))
        .collect();
    let review = ctx.settings.tasks.review;

    loop {
        // Gates (et vérifications propres au nœud) dans le worktree de la tâche.
        ctx.set(&node.id, NodeState::Verifying, None)?;
        let opts = crate::tasks::VerifyOptions {
            auto: false,
            repair: true,
        };
        let id = node.id.clone();
        let out = crate::tasks::verify_with(&ctx.root, &task_id, &opts, &ctx.settings.tasks, &checks, |g| {
            ctx.activity(&id, format!("gate : {g}"))
        })?;
        if !out.passed {
            match out.repair {
                Some(message) => {
                    repair(ctx, &node.id, &task_id, &message)?;
                    continue;
                }
                None => {
                    let failed: Vec<&str> = out
                        .results
                        .iter()
                        .filter(|r| !r.passed)
                        .map(|r| r.name.as_str())
                        .collect();
                    let msg = format!("Vérifications toujours en échec : {}", failed.join(", "));
                    return ctx.block(&node.id, AlertKind::Error, &msg);
                }
            }
        }

        // Relecture.
        if matches!(review, ReviewMode::Advisory | ReviewMode::Blocking) {
            ctx.set(&node.id, NodeState::Reviewing, None)?;
            let opts = crate::reviewer::ReviewOptions {
                auto: true,
                repair: review == ReviewMode::Blocking,
            };
            let rv = crate::reviewer::review(&ctx.root, &task_id, &opts, &ctx.settings)?;
            if review == ReviewMode::Blocking && !rv.approved {
                match rv.repair {
                    Some(message) => {
                        repair(ctx, &node.id, &task_id, &message)?;
                        continue;
                    }
                    None => return ctx.block(&node.id, AlertKind::Error, "Relecture : points bloquants non résolus"),
                }
            }
        }

        // File d'intégration.
        ctx.set(&node.id, NodeState::Queued, None)?;
        crate::integration::enqueue(&ctx.root, &task_id)?;
        if let Some(app) = &ctx.app {
            crate::integration::spawn_worker(app.clone(), ctx.root.clone(), ctx.settings.clone());
        } else {
            // Sans interface (tests) : traitement direct.
            crate::integration::process(&ctx.root, &ctx.settings, &Default::default(), &|| {})?;
        }
        let outcome = loop {
            if ctx.runner.cancelled.load(Ordering::SeqCst) {
                return Err(Error::msg("annulé"));
            }
            use crate::integration::ItemStatus;
            match crate::integration::item_status(&ctx.root, &task_id)? {
                Some(ItemStatus::Integrated) => break None,
                Some(ItemStatus::Merging | ItemStatus::Verifying) => {
                    let state: NodeState = ctx
                        .db()?
                        .query_row(
                            "SELECT state FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                            params![ctx.graph, node.id],
                            |r| r.get(0),
                        )
                        .map_err(sql)?;
                    if state != NodeState::Integrating {
                        ctx.set(&node.id, NodeState::Integrating, None)?;
                    }
                }
                Some(ItemStatus::Queued) => {}
                Some(_) => break Some(crate::integration::item_message(&ctx.root, &task_id)?),
                None => return ctx.block(&node.id, AlertKind::Error, "Tâche absente de la file d'intégration"),
            }
            std::thread::sleep(TICK);
        };
        match outcome {
            None => return ctx.set(&node.id, NodeState::Merged, None),
            Some(message) => {
                // Conflit ou échec sur l'état intégré : l'agent intègre le run et corrige.
                let (row, _) = task_of(ctx, &task_id)?;
                match crate::tasks::next_attempt(&row, ctx.settings.tasks.max_attempts) {
                    Some(_) => {
                        crate::tasks::set_attempts(&ctx.db()?, &task_id, row.attempts + 1, false)?;
                        repair(ctx, &node.id, &task_id, &message)?;
                    }
                    None => {
                        return ctx.block(
                            &node.id,
                            AlertKind::Error,
                            "Intégration impossible après plusieurs tentatives (conflit ou vérifications)",
                        );
                    }
                }
            }
        }
    }
}

/// Tour de réparation : l'agent reprend sa session avec le rapport.
fn repair(ctx: &Ctx, node: &str, task_id: &str, message: &str) -> Result<()> {
    let (row, _) = task_of(ctx, task_id)?;
    ctx.db()?
        .execute(
            "UPDATE graph_nodes SET attempts = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![row.attempts, ctx.graph, node],
        )
        .map_err(sql)?;
    ctx.set(node, NodeState::Repairing, Some(message))?;
    agent_turn(ctx, node, task_id, message, TurnKind::Repair).map(|_| ())
}

/// Résumé lisible d'un appel d'outil (`Edit src/a.ts`, `Bash npm test`…).
fn describe_tool(item: &serde_json::Value) -> Option<String> {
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

/// Tour d'agent sans interface : `claude -p` dans le worktree de la tâche, suivi en direct
/// (`stream-json`), journal dans `.ideuh/logs/`. La session (`--session-id` puis `--resume`)
/// peut ensuite être reprise dans un onglet Claude.
/// Consigne de reprise d'un tour interrompu.
const RESUME_PROMPT: &str = "Ton tour précédent a été interrompu (IDEuh a été fermé pendant que tu \
travaillais). Vérifie l'état du worktree, puis termine le travail demandé.";

fn agent_turn(ctx: &Ctx, node: &str, task_id: &str, prompt: &str, kind: TurnKind) -> Result<String> {
    ctx.wait_running()?;
    let graph = ctx.graph()?;
    let (row, task) = task_of(ctx, task_id)?;
    let (options, _) = crate::tasks::agent_options(&row, &task, &ctx.settings, &system_extra(&graph), true)?;
    crate::conversations::claude_program(&ctx.settings.claude.binary)?;
    let mut cmd = crate::claude_cli::claude_command(&ctx.settings.claude.binary, Path::new(&task.cwd));
    cmd.arg("-p");
    if task.started {
        cmd.args(["--resume", &row.session_id]);
    } else {
        cmd.args(["--session-id", &row.session_id]);
    }
    cmd.args(options)
        .args(["--output-format", "stream-json", "--verbose"])
        .arg(prompt)
        .env(
            crate::hooks::DENY_ENV,
            serde_json::to_string(&denied_paths(&graph, node))?,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in crate::tasks::build_env(&ctx.root, &ctx.settings.tasks) {
        cmd.env(k, v);
    }
    if let Some(socket) = ctx.app.as_ref().and_then(|a| a.try_state::<crate::hooks::HookSocket>()) {
        cmd.env(crate::hooks::SOCKET_ENV, &socket.0);
    }
    // SAFETY: setsid entre fork et exec, sans allocation ; le groupe sera tué d'un coup.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::msg(format!("claude : lancement impossible ({e})")))?;
    let pid = child.id();
    ctx.runner.pids.lock().unwrap().insert(node.to_string(), pid);
    // Groupe de l'agent noté en base : après un plantage d'IDEuh, la reprise l'arrête.
    let db = ctx.db()?;
    db.execute(
        "UPDATE graph_nodes SET pid = ?1 WHERE graph_id = ?2 AND node_id = ?3",
        params![pid, ctx.graph, node],
    )
    .map_err(sql)?;
    let mut turn = Turn::claude(row.model.as_deref().unwrap_or(""))
        .graph(ctx.graph, Some(node))
        .task(task_id);
    turn.model = row.model.clone();
    let turn_id = crate::turns::begin(&db, kind, &turn)?;

    // Veille : annulation du graphe ou délai dépassé.
    let done = Arc::new(AtomicBool::new(false));
    let killed = Arc::new(AtomicU32::new(0));
    {
        let (done, killed, runner) = (done.clone(), killed.clone(), ctx.runner.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            while !done.load(Ordering::SeqCst) {
                let timeout = start.elapsed() > TURN_TIMEOUT;
                if runner.cancelled.load(Ordering::SeqCst) || timeout {
                    killed.store(if timeout { 2 } else { 1 }, Ordering::SeqCst);
                    // SAFETY: simple appel système sur le groupe créé par setsid.
                    unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }

    let mut stderr = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let log_dir = logs_dir(&ctx.root);
    let _ = std::fs::create_dir_all(&log_dir);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join(format!("graph-{}-{node}.jsonl", ctx.graph)))
        .ok();
    let mut result: Option<(bool, String)> = None;
    let mut usage = Usage::default();
    for line in BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(|l| l.ok())
    {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("assistant") => {
                for item in v["message"]["content"].as_array().into_iter().flatten() {
                    match item["type"].as_str() {
                        Some("tool_use") => {
                            if let Some(text) = describe_tool(item) {
                                ctx.activity(node, text);
                            }
                        }
                        Some("text") => {
                            let text = item["text"].as_str().unwrap_or("").trim();
                            if !text.is_empty() {
                                ctx.activity(node, text.lines().next().unwrap_or("").chars().take(120).collect());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("result") => {
                let is_error = v["is_error"].as_bool().unwrap_or(false);
                result = Some((is_error, v["result"].as_str().unwrap_or("").to_string()));
                usage = Usage::from_claude(&v);
            }
            _ => {}
        }
    }
    let status = child.wait()?;
    done.store(true, Ordering::SeqCst);
    ctx.runner.pids.lock().unwrap().remove(node);
    let _ = db.execute(
        "UPDATE graph_nodes SET pid = NULL WHERE graph_id = ?1 AND node_id = ?2",
        params![ctx.graph, node],
    );
    let outcome = match (killed.load(Ordering::SeqCst), &result) {
        (1, _) if ctx.runner.closing.load(Ordering::SeqCst) => Outcome::Interrupted,
        (1, _) => Outcome::Cancelled,
        (0, Some((false, _))) if status.success() => Outcome::Done,
        _ => Outcome::Error,
    };
    crate::turns::end(&db, turn_id, outcome, &usage)?;
    let stderr = err_reader.join().unwrap_or_default();
    match killed.load(Ordering::SeqCst) {
        1 => return Err(Error::msg("annulé")),
        2 => return Err(Error::msg("tour de l'agent trop long : arrêté")),
        _ => {}
    }
    match result {
        Some((false, text)) if status.success() => Ok(text),
        Some((_, text)) => Err(Error::msg(format!(
            "agent : {}",
            text.chars().take(400).collect::<String>()
        ))),
        None => {
            let tail: Vec<&str> = stderr.trim().lines().rev().take(8).collect();
            Err(Error::msg(format!(
                "agent : arrêt inattendu ({status}) {}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )))
        }
    }
}

/// Journaux gardés au plus ce temps après leur dernière écriture.
const LOG_RETENTION: Duration = Duration::from_secs(30 * 24 * 3600);

fn logs_dir(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join("logs")
}

/// Graphe d'un journal `graph-<id>-<nœud>.jsonl`.
fn log_graph(name: &str) -> Option<i64> {
    name.strip_prefix("graph-")?.split('-').next()?.parse().ok()
}

/// Supprime les journaux des graphes supprimés, et ceux qui n'ont pas bougé depuis
/// `LOG_RETENTION` (sauf graphe en cours). Renvoie le nombre de fichiers supprimés.
pub fn cleanup_logs(root: &Path) -> Result<usize> {
    let Ok(entries) = std::fs::read_dir(logs_dir(root)) else {
        return Ok(0);
    };
    let db = open_db(root)?;
    let live: HashMap<i64, GraphStatus> = db
        .prepare("SELECT id, status FROM graphs WHERE status != 'deleted'")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(sql)?;
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(graph) = log_graph(&name) else { continue };
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() > LOG_RETENTION);
        let stale = match live.get(&graph) {
            None => true,
            Some(GraphStatus::Running) => false,
            Some(_) => old,
        };
        if stale && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Une étape du journal d'un agent, pour le détail du nœud.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// `tool`, `text`, `result` ou `error`.
    pub kind: String,
    pub text: String,
}

/// Journal des tours d'agent d'un nœud (`.ideuh/logs/graph-<id>-<nœud>.jsonl`), résumé :
/// appels d'outils, messages, fins de tour. Les `limit` dernières étapes.
pub fn node_log(root: &Path, graph: i64, node: &str, limit: usize) -> Result<Vec<LogEntry>> {
    let path = logs_dir(root).join(format!("graph-{graph}-{node}.jsonl"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("assistant") => {
                for item in v["message"]["content"].as_array().into_iter().flatten() {
                    match item["type"].as_str() {
                        Some("tool_use") => {
                            if let Some(t) = describe_tool(item) {
                                out.push(LogEntry {
                                    kind: "tool".into(),
                                    text: t,
                                });
                            }
                        }
                        Some("text") => {
                            let t = item["text"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                out.push(LogEntry {
                                    kind: "text".into(),
                                    text: t.chars().take(600).collect(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("result") => out.push(LogEntry {
                kind: if v["is_error"].as_bool() == Some(true) {
                    "error"
                } else {
                    "result"
                }
                .into(),
                text: format!(
                    "Fin du tour : {} échange(s){}",
                    v["num_turns"].as_u64().unwrap_or(0),
                    v["total_cost_usd"]
                        .as_f64()
                        .map(|c| format!(", {c:.2} $ (équivalent API)"))
                        .unwrap_or_default()
                ),
            }),
            _ => {}
        }
    }
    let skip = out.len().saturating_sub(limit);
    Ok(out.into_iter().skip(skip).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::{Lock, PlannedTask, Risk};

    fn node(id: &str, locks: &[(&str, LockMode)]) -> GraphNode {
        GraphNode {
            task: PlannedTask {
                id: id.into(),
                title: id.into(),
                goal: String::new(),
                kind: NodeKind::Agent,
                command: None,
                depends: vec![],
                paths: vec![],
                locks: locks
                    .iter()
                    .map(|(p, m)| Lock {
                        pattern: p.to_string(),
                        mode: *m,
                    })
                    .collect(),
                acceptance: vec![],
                checks: vec![],
                risk: Risk::Low,
            },
            model: None,
            state: NodeState::Ready,
            attempts: 0,
            message: None,
            task_id: None,
            output: None,
            x: None,
            y: None,
        }
    }

    #[test]
    fn collects_explorations_of_ancestors() {
        let mut ex = node("ex", &[]);
        ex.task.kind = NodeKind::Explore;
        ex.output = Some("rapport".into());
        let mut mid = node("mid", &[]);
        mid.task.depends = vec!["ex".into()];
        let mut leaf = node("leaf", &[]);
        leaf.task.depends = vec!["mid".into()];
        let graph = Graph {
            id: 1,
            title: String::new(),
            objective: String::new(),
            summary: String::new(),
            status: GraphStatus::Running,
            config: Default::default(),
            created_at: 0,
            message: None,
            nodes: vec![ex, mid, leaf.clone()],
        };
        assert_eq!(explorations(&graph, &leaf), [("ex".to_string(), "rapport".to_string())]);
        assert!(first_prompt(&graph, &leaf).contains("## Exploration préalable : ex\nrapport"));
    }

    #[test]
    fn cleans_logs_of_deleted_graphs() {
        let root = std::env::temp_dir().join(format!("ideuh-logs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(logs_dir(&root)).unwrap();
        let db = open_db(&root).unwrap();
        for status in ["paused", "deleted"] {
            db.execute(
                "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', '', '', ?1, '{}', 0)",
                [status],
            )
            .unwrap();
        }
        for name in ["graph-1-t1.jsonl", "graph-2-t1.jsonl", "graph-9-t1.jsonl", "notes.txt"] {
            std::fs::write(logs_dir(&root).join(name), "{}").unwrap();
        }
        assert_eq!(cleanup_logs(&root).unwrap(), 2);
        let mut left: Vec<String> = std::fs::read_dir(logs_dir(&root))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["graph-1-t1.jsonl", "notes.txt"]);
        assert_eq!(log_graph("graph-12-a-b.jsonl"), Some(12));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn describes_tools() {
        let edit = serde_json::json!({"name": "Edit", "input": {"file_path": "/wt/src/math.ts"}});
        assert_eq!(describe_tool(&edit).unwrap(), "Edit math.ts");
        let bash = serde_json::json!({"name": "Bash", "input": {"command": "npm test\nsuite"}});
        assert_eq!(describe_tool(&bash).unwrap(), "Bash npm test");
    }
}

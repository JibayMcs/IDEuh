//! Ordonnanceur de l'orchestrateur (palier 3) : exécute un graphe approuvé.
//!
//! Une boucle par graphe décide quoi lancer : nœuds dont les dépendances sont intégrées,
//! dans la limite du parallélisme, jamais deux nœuds dont les verrous exclusifs se
//! recouvrent, et pause automatique au seuil de quota. Chaque nœud lancé suit son propre
//! fil, séquentiel : agent Claude sans interface (`claude -p --output-format stream-json`)
//! dans le worktree d'une tâche partie de la branche d'intégration, gates, réparation,
//! relecture, file d'intégration (`ideuh/run-N`), réparation des conflits. Les tentatives
//! épuisées rendent la main à l'utilisateur (nœud « à vous »).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::alerts::AlertKind;
use crate::error::{Error, Result, blocking};
use crate::gates::Gate;
use crate::guard;
use crate::orchestrator::{Graph, GraphNode, GraphStatus, LockMode, NodeKind, NodeState, Plan, load_graph, validate};
use crate::settings::{ReviewMode, Settings, SettingsState};
use crate::tasks::{NewTask, TaskInfo, find, info, open_db, repo_paths, sql};

const TURN_TIMEOUT: Duration = Duration::from_secs(3 * 3600);
const SHELL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const TICK: Duration = Duration::from_secs(2);

/// Exécution d'un graphe : partagée entre la boucle d'ordonnancement et les fils des nœuds.
#[derive(Default)]
pub struct Runner {
    /// La boucle d'ordonnancement tourne.
    scheduling: AtomicBool,
    /// Arrêt demandé (pause manuelle ou annulation) : la boucle s'arrête.
    stop: AtomicBool,
    /// Annulation : les agents en cours sont tués.
    cancelled: AtomicBool,
    /// Pause automatique (quota).
    quota_paused: AtomicBool,
    /// Nœuds dont le fil est en cours.
    active: Mutex<HashSet<String>>,
    /// Groupes de processus des agents en cours, par nœud.
    pids: Mutex<HashMap<String, u32>>,
}

/// Exécutions en cours, par projet et graphe.
type Runners = HashMap<(PathBuf, i64), Arc<Runner>>;
static RUNNERS: LazyLock<Mutex<Runners>> = LazyLock::new(Default::default);

fn runner(root: &Path, id: i64) -> Arc<Runner> {
    RUNNERS
        .lock()
        .unwrap()
        .entry((root.to_path_buf(), id))
        .or_default()
        .clone()
}

fn existing_runner(root: &Path, id: i64) -> Option<Arc<Runner>> {
    RUNNERS.lock().unwrap().get(&(root.to_path_buf(), id)).cloned()
}

/// Libère l'exécution quand plus rien ne tourne.
fn release(root: &Path, id: i64) {
    let mut runners = RUNNERS.lock().unwrap();
    if let Some(r) = runners.get(&(root.to_path_buf(), id))
        && !r.scheduling.load(Ordering::SeqCst)
        && r.active.lock().unwrap().is_empty()
    {
        runners.remove(&(root.to_path_buf(), id));
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Changed {
    graph_id: i64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    graph_id: i64,
    node_id: String,
    text: String,
}

/// Contexte d'un graphe en exécution.
#[derive(Clone)]
struct Ctx {
    app: Option<AppHandle>,
    root: PathBuf,
    graph: i64,
    settings: Settings,
    runner: Arc<Runner>,
}

impl Ctx {
    fn db(&self) -> Result<Connection> {
        open_db(&self.root)
    }

    fn changed(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit("graph:changed", Changed { graph_id: self.graph });
            let _ = app.emit("tasks:queue", ());
        }
    }

    fn activity(&self, node: &str, text: String) {
        if let Some(app) = &self.app {
            let _ = app.emit(
                "graph:activity",
                Activity {
                    graph_id: self.graph,
                    node_id: node.to_string(),
                    text,
                },
            );
        }
    }

    fn set(&self, node: &str, state: NodeState, message: Option<&str>) -> Result<()> {
        let db = self.db()?;
        db.execute(
            "UPDATE graph_nodes SET state = ?1, message = ?2 WHERE graph_id = ?3 AND node_id = ?4",
            params![state, message, self.graph, node],
        )
        .map_err(sql)?;
        log_event(&db, self.graph, Some(node), state.as_str(), message.unwrap_or(""))?;
        self.changed();
        Ok(())
    }

    fn graph(&self) -> Result<Graph> {
        load_graph(&self.db()?, self.graph)
    }

    fn alert(&self, kind: AlertKind, title: &str, body: &str) {
        if let Some(app) = &self.app {
            crate::alerts::alert(app, kind, title, body);
        }
    }

    /// Nœud arrêté en attente de l'utilisateur (décision, validation, ou échec) : alerte.
    fn block(&self, node: &str, kind: AlertKind, message: &str) -> Result<()> {
        self.set(node, NodeState::Blocked, Some(message))?;
        let graph = self.graph()?;
        let title = graph
            .nodes
            .iter()
            .find(|n| n.id == node)
            .map_or(node.to_string(), |n| n.title.clone());
        let head = match kind {
            AlertKind::Error => "Échec",
            _ => "Action attendue",
        };
        let first = message.lines().next().unwrap_or("");
        self.alert(
            kind,
            &format!("IDEuh : {head} ({})", graph.title),
            &format!("{title} : {first}"),
        );
        Ok(())
    }

    /// Résultat d'un nœud (rapport d'exploration, de relecture, de vérification).
    fn set_output(&self, node: &str, output: &str) -> Result<()> {
        self.db()?
            .execute(
                "UPDATE graph_nodes SET output = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                params![output, self.graph, node],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Avant un tour d'agent : attend la fin d'une pause, échoue si le graphe est annulé.
    fn wait_running(&self) -> Result<()> {
        loop {
            if self.runner.cancelled.load(Ordering::SeqCst) {
                return Err(Error::msg("annulé"));
            }
            let status: GraphStatus = self
                .db()?
                .query_row("SELECT status FROM graphs WHERE id = ?1", [self.graph], |r| r.get(0))
                .map_err(sql)?;
            match status {
                GraphStatus::Running if !self.runner.quota_paused.load(Ordering::SeqCst) => return Ok(()),
                GraphStatus::Running | GraphStatus::Paused => std::thread::sleep(TICK),
                _ => return Err(Error::msg("annulé")),
            }
        }
    }
}

fn log_event(db: &Connection, graph: i64, node: Option<&str>, kind: &str, text: &str) -> Result<()> {
    db.execute(
        "INSERT INTO graph_events (graph_id, node_id, at, kind, text) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![graph, node, chrono::Utc::now().timestamp(), kind, text],
    )
    .map_err(sql)?;
    Ok(())
}

fn set_status(db: &Connection, graph: i64, status: GraphStatus, message: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE graphs SET status = ?1, message = ?2 WHERE id = ?3",
        params![status, message, graph],
    )
    .map_err(sql)?;
    log_event(db, graph, None, status.as_str(), message.unwrap_or(""))
}

// ---------------------------------------------------------------------------
// Verrous
// ---------------------------------------------------------------------------

/// Préfixe littéral d'un motif (avant le premier caractère spécial).
fn literal_prefix(pattern: &str) -> &str {
    let end = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    &pattern[..end]
}

/// Deux motifs peuvent-ils désigner un même fichier ? Approximation prudente : l'un des
/// préfixes littéraux prolonge l'autre.
fn overlap(a: &str, b: &str) -> bool {
    let (pa, pb) = (
        literal_prefix(a.trim_start_matches("./")),
        literal_prefix(b.trim_start_matches("./")),
    );
    pa.starts_with(pb) || pb.starts_with(pa)
}

/// Les verrous de `a` et `b` sont-ils incompatibles (au moins un exclusif sur une même zone) ?
fn conflicts(a: &GraphNode, b: &GraphNode) -> bool {
    a.locks.iter().any(|la| {
        b.locks.iter().any(|lb| {
            (la.mode == LockMode::Exclusive || lb.mode == LockMode::Exclusive) && overlap(&la.pattern, &lb.pattern)
        })
    })
}

/// Zones verrouillées en exclusif par les autres nœuds en cours : l'agent de `node` ne doit
/// pas y écrire (le hook refuse). Jamais une zone que le nœud verrouille lui-même : les
/// nœuds en attente ou intégrés ne gênent personne.
fn denied_paths(graph: &Graph, node: &str) -> Vec<String> {
    let own: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| n.id == node)
        .flat_map(|n| n.locks.iter().map(|l| l.pattern.as_str()))
        .collect();
    graph
        .nodes
        .iter()
        .filter(|n| n.id != node && n.state.is_active())
        .flat_map(|n| n.locks.iter())
        .filter(|l| l.mode == LockMode::Exclusive && !own.iter().any(|o| overlap(o, &l.pattern)))
        .map(|l| l.pattern.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Boucle d'ordonnancement
// ---------------------------------------------------------------------------

/// Lance (ou reprend) l'exécution d'un graphe valide.
pub fn start(app: Option<AppHandle>, root: &Path, id: i64, settings: &Settings) -> Result<()> {
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    if matches!(
        graph.status,
        GraphStatus::Done | GraphStatus::Cancelled | GraphStatus::Deleted
    ) {
        return Err(Error::msg("ce graphe est terminé"));
    }
    let errors = validate(&Plan {
        title: graph.title.clone(),
        summary: graph.summary.clone(),
        tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
    });
    if !errors.is_empty() {
        return Err(Error::msg(format!("plan invalide : {}", errors.join(" ; "))));
    }
    // Branche d'intégration : les tâches partent de son état (et donc du travail de leurs dépendances).
    crate::integration::open_or_create(root)?;
    set_status(&db, id, GraphStatus::Running, None)?;
    let runner = runner(root, id);
    runner.stop.store(false, Ordering::SeqCst);
    runner.cancelled.store(false, Ordering::SeqCst);
    if runner.scheduling.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let ctx = Ctx {
        app,
        root: root.to_path_buf(),
        graph: id,
        settings: settings.clone(),
        runner,
    };
    std::thread::Builder::new()
        .name(format!("graphe-{id}"))
        .spawn(move || {
            if let Err(e) = schedule(&ctx) {
                eprintln!("[ideuh] graphe {} : {e}", ctx.graph);
                if let Ok(db) = ctx.db() {
                    let _ = set_status(&db, ctx.graph, GraphStatus::Paused, Some(&e.to_string()));
                }
            }
            ctx.runner.scheduling.store(false, Ordering::SeqCst);
            release(&ctx.root, ctx.graph);
            ctx.changed();
        })
        .map_err(|e| Error::msg(format!("ordonnanceur : {e}")))?;
    Ok(())
}

fn schedule(ctx: &Ctx) -> Result<()> {
    let mut last_quota: Option<Instant> = None;
    loop {
        if ctx.runner.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let db = ctx.db()?;
        let graph = load_graph(&db, ctx.graph)?;
        if graph.status != GraphStatus::Running
            && !(graph.status == GraphStatus::Paused && ctx.runner.quota_paused.load(Ordering::SeqCst))
        {
            return Ok(());
        }

        // Dépendances intégrées : le nœud est prêt.
        let done: HashSet<&str> = graph
            .nodes
            .iter()
            .filter(|n| n.state.is_done())
            .map(|n| n.id.as_str())
            .collect();
        let mut changed = false;
        for n in &graph.nodes {
            if n.state == NodeState::Pending && n.depends.iter().all(|d| done.contains(d.as_str())) {
                db.execute(
                    "UPDATE graph_nodes SET state = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                    params![NodeState::Ready, ctx.graph, n.id],
                )
                .map_err(sql)?;
                changed = true;
            }
        }
        if changed {
            ctx.changed();
            continue;
        }
        if graph.nodes.iter().all(|n| n.state.is_done()) {
            set_status(
                &db,
                ctx.graph,
                GraphStatus::Done,
                Some("Toutes les tâches sont intégrées : relisez puis fusionnez le run."),
            )?;
            ctx.changed();
            ctx.alert(
                AlertKind::Done,
                &format!("IDEuh : graphe terminé ({})", graph.title),
                "Toutes les tâches sont intégrées : relisez puis fusionnez le run.",
            );
            return Ok(());
        }

        // Pause automatique au seuil de quota (vérifié toutes les 2 min, 5 min en pause).
        let busy = graph
            .nodes
            .iter()
            .any(|n| n.state == NodeState::Ready || n.state.is_active());
        let every = if ctx.runner.quota_paused.load(Ordering::SeqCst) {
            300
        } else {
            120
        };
        if graph.config.pause_at > 0 && busy && last_quota.is_none_or(|t| t.elapsed().as_secs() >= every) {
            last_quota = Some(Instant::now());
            if let Ok(usage) = crate::claude_cli::read_usage(&ctx.settings.claude.binary) {
                let worst = usage.limits.iter().map(|l| l.percent).max().unwrap_or(0);
                let paused = ctx.runner.quota_paused.load(Ordering::SeqCst);
                if worst >= graph.config.pause_at && !paused {
                    ctx.runner.quota_paused.store(true, Ordering::SeqCst);
                    let msg = format!(
                        "Quota Claude à {worst} % (seuil {} %) : pause, reprise automatique quand il redescend.",
                        graph.config.pause_at
                    );
                    set_status(&db, ctx.graph, GraphStatus::Paused, Some(&msg))?;
                    ctx.changed();
                    ctx.alert(AlertKind::Action, &format!("IDEuh : pause ({})", graph.title), &msg);
                } else if worst < graph.config.pause_at && paused {
                    ctx.runner.quota_paused.store(false, Ordering::SeqCst);
                    set_status(&db, ctx.graph, GraphStatus::Running, None)?;
                    ctx.changed();
                }
            }
        }
        if ctx.runner.quota_paused.load(Ordering::SeqCst) {
            std::thread::sleep(TICK);
            continue;
        }

        // Lancement des nœuds prêts : parallélisme et verrous.
        let active: Vec<&GraphNode> = {
            let running = ctx.runner.active.lock().unwrap();
            graph.nodes.iter().filter(|n| running.contains(&n.id)).collect()
        };
        let mut slots = (graph.config.parallelism.max(1) as usize).saturating_sub(active.len());
        let mut started: Vec<&GraphNode> = Vec::new();
        for n in graph.nodes.iter().filter(|n| n.state == NodeState::Ready) {
            if slots == 0 {
                break;
            }
            if ctx.runner.active.lock().unwrap().contains(&n.id) {
                continue;
            }
            if active.iter().chain(started.iter()).any(|a| conflicts(a, n)) {
                continue;
            }
            spawn_node(ctx, n.id.clone());
            started.push(n);
            slots -= 1;
        }
        std::thread::sleep(TICK);
    }
}

fn spawn_node(ctx: &Ctx, node: String) {
    ctx.runner.active.lock().unwrap().insert(node.clone());
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name(format!("noeud-{node}"))
        .spawn(move || {
            let result = run_node(&ctx, &node);
            if let Err(e) = result {
                let msg = e.to_string();
                if msg != "annulé" {
                    let _ = ctx.block(&node, AlertKind::Error, &msg);
                }
            }
            ctx.runner.pids.lock().unwrap().remove(&node);
            ctx.runner.active.lock().unwrap().remove(&node);
            release(&ctx.root, ctx.graph);
            ctx.changed();
        });
}

// ---------------------------------------------------------------------------
// Fil d'un nœud
// ---------------------------------------------------------------------------

fn node_of(graph: &Graph, id: &str) -> Result<GraphNode> {
    graph
        .nodes
        .iter()
        .find(|n| n.id == id)
        .cloned()
        .ok_or_else(|| Error::msg(format!("nœud {id} introuvable")))
}

fn run_node(ctx: &Ctx, id: &str) -> Result<()> {
    let graph = ctx.graph()?;
    let node = node_of(&graph, id)?;
    match node.kind {
        NodeKind::Human => ctx.block(
            id,
            AlertKind::Action,
            &if node.goal.trim().is_empty() {
                "En attente de votre action : marquez le nœud comme fait une fois l'action réalisée.".to_string()
            } else {
                format!("À faire : {}", node.goal.trim())
            },
        ),
        NodeKind::Approval => ctx.block(
            id,
            AlertKind::Action,
            "En attente de votre validation : relisez les changements du run, puis validez ou refusez.",
        ),
        NodeKind::Notify => {
            let message = if node.goal.trim().is_empty() {
                &node.title
            } else {
                node.goal.trim()
            };
            ctx.alert(AlertKind::Action, &format!("IDEuh : {}", graph.title), message);
            ctx.set_output(id, message)?;
            ctx.set(id, NodeState::Merged, None)
        }
        NodeKind::Shell => run_shell(ctx, &node),
        NodeKind::Check => run_check(ctx, &node),
        NodeKind::Review => run_review(ctx, &graph, &node),
        NodeKind::Explore => run_explore(ctx, &graph, &node),
        NodeKind::Agent => run_agent(ctx, &graph, &node),
    }
}

/// Jalon de vérification : commandes du nœud (sinon gates du projet) sur l'état intégré.
fn run_check(ctx: &Ctx, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Verifying, None)?;
    let (_, cwd) = crate::integration::open_or_create(&ctx.root)?;
    let gates: Vec<Gate> = if node.checks.is_empty() {
        crate::gates::load(&ctx.root)?.gates
    } else {
        node.checks
            .iter()
            .enumerate()
            .map(|(i, c)| Gate::new(&format!("vérification {}", i + 1), c, ""))
            .collect()
    };
    let results = {
        let lock = crate::integration::run_lock(&ctx.root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _slot = crate::tasks::SLOTS.acquire(ctx.settings.tasks.parallel_gates as usize);
        crate::gates::run_all(
            &cwd,
            &gates,
            &crate::tasks::build_env(),
            &crate::process::Cancel::new(),
            |g| ctx.activity(&node.id, format!("gate : {g}")),
        )?
    };
    ctx.set_output(&node.id, &crate::gates::report(&node.title, &results))?;
    let failed: Vec<&str> = results.iter().filter(|r| !r.passed).map(|r| r.name.as_str()).collect();
    if failed.is_empty() {
        ctx.set(&node.id, NodeState::Merged, None)
    } else {
        ctx.block(
            &node.id,
            AlertKind::Error,
            &format!("Vérifications en échec sur l'état intégré : {}", failed.join(", ")),
        )
    }
}

/// Relecture de tout le travail intégré (diff du run depuis sa base), en lecture seule.
fn run_review(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Reviewing, None)?;
    crate::integration::open_or_create(&ctx.root)?;
    let run = crate::integration::run_info(&ctx.root)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    let (diff, truncated) = crate::reviewer::task_diff(Path::new(&run.worktree), &run.base_sha)?;
    if diff.trim().is_empty() {
        ctx.set_output(&node.id, "Rien à relire : aucun changement intégré pour l'instant.")?;
        return ctx.set(&node.id, NodeState::Merged, None);
    }
    let cwd = Path::new(&run.cwd);
    let consigne = if node.goal.trim().is_empty() {
        format!(
            "Relis l'ensemble du travail intégré pour « {} ».",
            graph.objective.trim()
        )
    } else {
        node.goal.trim().to_string()
    };
    let input = crate::reviewer::prompt_for(
        &run.branch,
        &node.title,
        &consigne,
        &diff,
        truncated,
        "",
        &crate::reviewer::project_rules(cwd),
    );
    let model = node
        .model
        .clone()
        .unwrap_or_else(|| ctx.settings.tasks.review_model.clone());
    ctx.activity(&node.id, format!("relecture de {}", run.branch));
    let key = format!("graphe-{}-{}", ctx.graph, node.id);
    let review = crate::reviewer::run_reviewer(cwd, &input, &model, &ctx.settings, &key)?;
    ctx.set_output(&node.id, &crate::reviewer::report_text(&node.title, &review))?;
    if review.approved() {
        ctx.set(&node.id, NodeState::Merged, None)
    } else {
        let n = review
            .findings
            .iter()
            .filter(|f| f.severity != crate::reviewer::Severity::Minor)
            .count();
        ctx.block(
            &node.id,
            AlertKind::Action,
            &format!("Relecture : {n} point(s) bloquant(s) ou majeur(s). Validez tel quel, ou corrigez puis relancez."),
        )
    }
}

const EXPLORE_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Exploration en lecture seule de l'état intégré : rapport transmis aux nœuds dépendants.
fn run_explore(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Running, None)?;
    let (_, cwd) = crate::integration::open_or_create(&ctx.root)?;
    let question = if node.goal.trim().is_empty() {
        node.title.as_str()
    } else {
        node.goal.trim()
    };
    let prompt = format!(
        "Tu es un explorateur en lecture seule (Read, Grep, Glob) dans ce dépôt, pour le graphe de \
tâches « {} ». D'autres agents feront le travail ensuite : ton rapport leur servira de contexte.

Réponds par un rapport Markdown concis et factuel : fichiers et fonctions concernés (chemins \
relatifs), comportements actuels, contraintes, pièges, et ce qu'il faudra modifier. Pas de code \
complet, pas de spéculation.

## Question
{question}
",
        graph.title
    );
    let model = node.model.clone().unwrap_or_else(|| graph.config.agent_model.clone());
    ctx.activity(&node.id, "exploration".into());
    let out = crate::claude_cli::Oneshot {
        what: "exploration",
        model: &model,
        tools: crate::claude_cli::Tools::ReadOnly,
        schema: Some(""),
        timeout: EXPLORE_TIMEOUT,
        cancel: None,
    }
    .run(&ctx.settings, &cwd, &prompt)?;
    let text = match crate::claude_cli::reply_text(&out, "exploration") {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => return ctx.block(&node.id, AlertKind::Error, "Exploration en échec : réponse vide"),
        Err(e) => return ctx.block(&node.id, AlertKind::Error, &format!("Exploration en échec : {e}")),
    };
    ctx.set_output(&node.id, &text)?;
    ctx.set(&node.id, NodeState::Merged, None)
}

/// Rapports d'exploration des ancêtres du nœud, à joindre à la consigne de son agent.
fn explorations(graph: &Graph, node: &GraphNode) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut stack: Vec<&str> = node.depends.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(n) = graph.nodes.iter().find(|n| n.id == id) {
            if n.kind == NodeKind::Explore
                && let Some(o) = &n.output
            {
                out.push((n.title.clone(), o.clone()));
            }
            stack.extend(n.depends.iter().map(String::as_str));
        }
    }
    out.reverse();
    out
}

/// Nœud shell : commande dans le worktree du run, résultat commité sur la branche d'intégration.
fn run_shell(ctx: &Ctx, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Running, None)?;
    let (_, cwd) = crate::integration::open_or_create(&ctx.root)?;
    let lock = crate::integration::run_lock(&ctx.root);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let command = node.command.clone().unwrap_or_default();
    let gate = Gate::new(&node.title, &command, "");
    let gate = Gate {
        timeout: SHELL_TIMEOUT.as_secs(),
        ..gate
    };
    let results = crate::gates::run_all(
        &cwd,
        &[gate],
        &crate::tasks::build_env(),
        &crate::process::Cancel::new(),
        |_| {},
    )?;
    let r = &results[0];
    if !r.passed {
        let tail: Vec<&str> = r.output.lines().rev().take(15).collect();
        let msg = format!(
            "La commande a échoué (code {}) :\n{}",
            r.code.map_or("?".into(), |c| c.to_string()),
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
        return ctx.block(&node.id, AlertKind::Error, &msg);
    }
    let lc = crate::git_cli::LOCAL_TIMEOUT;
    if !crate::git_cli::git(&cwd, &["status", "--porcelain"], lc)?
        .trim()
        .is_empty()
    {
        crate::git_cli::git(&cwd, &["add", "-A"], lc)?;
        let msg = format!("Commande : {}", node.title);
        crate::git_cli::git(&cwd, &["commit", "-q", "-m", &msg], lc)?;
    }
    ctx.set(&node.id, NodeState::Merged, None)
}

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

fn run_agent(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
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
        agent_turn(ctx, &node.id, &task_id, &first_prompt(graph, node))?;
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
    agent_turn(ctx, node, task_id, message).map(|_| ())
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
fn agent_turn(ctx: &Ctx, node: &str, task_id: &str, prompt: &str) -> Result<String> {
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
    for (k, v) in crate::tasks::build_env() {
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
    let log_dir = ctx.root.join(crate::tasks::STATE_DIR).join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join(format!("graph-{}-{node}.jsonl", ctx.graph)))
        .ok();
    let mut result: Option<(bool, String)> = None;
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
            }
            _ => {}
        }
    }
    let status = child.wait()?;
    done.store(true, Ordering::SeqCst);
    ctx.runner.pids.lock().unwrap().remove(node);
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

/// Fermeture d'IDEuh : les agents en cours sont arrêtés (leur travail reste dans les
/// worktrees ; les graphes reprendront par une vérification).
pub fn shutdown() {
    for runner in RUNNERS.lock().unwrap().values() {
        runner.stop.store(true, Ordering::SeqCst);
        runner.cancelled.store(true, Ordering::SeqCst);
        for pid in runner.pids.lock().unwrap().values() {
            // SAFETY: groupe de processus de l'agent (setsid).
            unsafe { libc::kill(-(*pid as i32), libc::SIGTERM) };
        }
    }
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
    let path = root
        .join(crate::tasks::STATE_DIR)
        .join("logs")
        .join(format!("graph-{graph}-{node}.jsonl"));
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

#[tauri::command]
pub async fn graph_node_log(root: String, id: i64, node: String, app: AppHandle) -> Result<Vec<LogEntry>> {
    let root = guard::check(&app, &root)?;
    blocking(move || node_log(&root, id, &node, 300)).await
}

// ---------------------------------------------------------------------------
// Reprise après fermeture d'IDEuh, commandes
// ---------------------------------------------------------------------------

/// Requête remettant à « prête » les nœuds d'un graphe (`?1`) dont le fil a été interrompu.
fn interrupt_sql() -> String {
    format!(
        "UPDATE graph_nodes SET state = 'ready' WHERE graph_id = ?1 AND state IN ({})",
        NodeState::ACTIVE
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Graphes « en cours » sans exécution (IDEuh fermé entre-temps) : mis en pause, leurs nœuds
/// interrompus reviennent à « prête » (ils reprendront par une vérification de leur travail).
pub fn recover(root: &Path) -> Result<()> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(());
    }
    let db = open_db(root)?;
    let ids: Vec<i64> = db
        .prepare("SELECT id FROM graphs WHERE status IN ('running', 'paused')")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    for id in ids {
        if existing_runner(root, id).is_some() {
            continue;
        }
        let interrupted = db.execute(&interrupt_sql(), [id]).map_err(sql)?;
        let status: GraphStatus = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)?;
        if status == GraphStatus::Running || interrupted > 0 {
            set_status(
                &db,
                id,
                GraphStatus::Paused,
                Some("Exécution interrompue (IDEuh fermé) : reprenez quand vous voulez."),
            )?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn graph_run(root: String, id: i64, app: AppHandle, settings: State<'_, SettingsState>) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    let a = app.clone();
    blocking(move || start(Some(a), &root, id, &settings)).await?;
    let _ = app.emit("graph:changed", Changed { graph_id: id });
    Ok(())
}

/// Pause : plus aucun nœud ne démarre ; les agents en cours finissent leur tour.
#[tauri::command]
pub async fn graph_pause(root: String, id: i64, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let r = root.clone();
    blocking(move || {
        if let Some(runner) = existing_runner(&r, id) {
            runner.stop.store(true, Ordering::SeqCst);
            runner.quota_paused.store(false, Ordering::SeqCst);
        }
        set_status(
            &open_db(&r)?,
            id,
            GraphStatus::Paused,
            Some("En pause : aucun nouveau tour d'agent ne démarre."),
        )
    })
    .await?;
    let _ = app.emit("graph:changed", Changed { graph_id: id });
    Ok(())
}

/// Annulation : les agents en cours sont arrêtés ; tâches et branche d'intégration restent.
#[tauri::command]
pub async fn graph_cancel(root: String, id: i64, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let r = root.clone();
    blocking(move || {
        if let Some(runner) = existing_runner(&r, id) {
            runner.stop.store(true, Ordering::SeqCst);
            runner.cancelled.store(true, Ordering::SeqCst);
            for pid in runner.pids.lock().unwrap().values() {
                // SAFETY: groupe de processus de l'agent (setsid).
                unsafe { libc::kill(-(*pid as i32), libc::SIGTERM) };
            }
        }
        let db = open_db(&r)?;
        db.execute(&interrupt_sql(), [id]).map_err(sql)?;
        set_status(&db, id, GraphStatus::Cancelled, Some("Exécution annulée."))
    })
    .await?;
    let _ = app.emit("graph:changed", Changed { graph_id: id });
    Ok(())
}

crate::sql_enum::sql_enum! {
    /// Décision de l'utilisateur sur un nœud arrêté.
    pub enum NodeAction {
        /// Nouvelle série de tentatives.
        Retry = "retry",
        /// Action humaine faite, ou travail validé à la main.
        Done = "done",
        /// Ignoré : ses dépendants peuvent partir.
        Skip = "skip",
        /// Refusé : ses dépendants restent bloqués.
        Reject = "reject",
    }
}

#[tauri::command]
pub async fn graph_node_action(root: String, id: i64, node: String, action: NodeAction, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let r = root.clone();
    blocking(move || {
        if existing_runner(&r, id).is_some_and(|run| run.active.lock().unwrap().contains(&node)) {
            return Err(Error::msg("ce nœud est en cours d'exécution"));
        }
        let db = open_db(&r)?;
        let graph = load_graph(&db, id)?;
        let n = node_of(&graph, &node)?;
        let state = match action {
            NodeAction::Retry => {
                if let Some(t) = &n.task_id {
                    crate::tasks::set_attempts(&db, t, 0, false)?;
                }
                db.execute(
                    "UPDATE graph_nodes SET attempts = 0 WHERE graph_id = ?1 AND node_id = ?2",
                    params![id, node],
                )
                .map_err(sql)?;
                NodeState::Ready
            }
            NodeAction::Done => NodeState::Merged,
            NodeAction::Skip => NodeState::Skipped,
            NodeAction::Reject => NodeState::Failed,
        };
        db.execute(
            "UPDATE graph_nodes SET state = ?1, message = NULL WHERE graph_id = ?2 AND node_id = ?3",
            params![state, id, node],
        )
        .map_err(sql)?;
        log_event(&db, id, Some(&node), action.as_str(), "décision de l'utilisateur")
    })
    .await?;
    let _ = app.emit("graph:changed", Changed { graph_id: id });
    Ok(())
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
    fn lock_conflicts() {
        use LockMode::*;
        let a = node("a", &[("src/api/**", Exclusive)]);
        let b = node("b", &[("src/api/user.ts", Shared)]);
        let c = node("c", &[("src/ui/**", Exclusive)]);
        let d = node("d", &[("src/api/user.ts", Shared), ("package.json", Shared)]);
        assert!(conflicts(&a, &b));
        assert!(!conflicts(&a, &c));
        // Deux lectures ne se gênent pas.
        assert!(!conflicts(&b, &d));
        assert!(overlap("./package.json", "package.json"));
        assert!(!overlap("src/a.ts", "src/b.ts"));
    }

    #[test]
    fn denies_only_zones_of_running_nodes() {
        use LockMode::*;
        use NodeState::*;
        let graph = |states: [NodeState; 3]| Graph {
            id: 1,
            title: String::new(),
            objective: String::new(),
            summary: String::new(),
            status: GraphStatus::Running,
            config: Default::default(),
            created_at: 0,
            message: None,
            nodes: vec![
                GraphNode {
                    state: states[0],
                    ..node("t1", &[("src/math.js", Exclusive)])
                },
                GraphNode {
                    state: states[1],
                    ..node("t2", &[("src/math.js", Exclusive)])
                },
                GraphNode {
                    state: states[2],
                    ..node("t3", &[("README.md", Exclusive)])
                },
            ],
        };
        // t2 attend t1 sur le même fichier : t1 n'est pas bloqué par t2.
        assert_eq!(denied_paths(&graph([Running, Pending, Running]), "t1"), ["README.md"]);
        // t3 intégré : plus de verrou.
        assert!(denied_paths(&graph([Running, Pending, Merged]), "t1").is_empty());
    }

    #[test]
    fn runs_non_agent_nodes() {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-kinds-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
        ] {
            crate::git_cli::git(&root, a, lc).unwrap();
        }
        std::fs::write(root.join("a.txt"), "a").unwrap();
        crate::git_cli::git(&root, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&root, &["commit", "-qm", "init"], lc).unwrap();
        let t = |id: &str, kind: NodeKind, deps: &[&str], command: Option<&str>, checks: &[&str]| PlannedTask {
            id: id.into(),
            title: format!("Nœud {id}"),
            goal: format!("Message {id}"),
            kind,
            command: command.map(String::from),
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: checks.iter().map(|c| c.to_string()).collect(),
            risk: crate::orchestrator::Risk::Low,
        };
        let nodes = [
            t("gen", NodeKind::Shell, &[], Some("echo produit > gen.txt"), &[]),
            t("ok", NodeKind::Check, &["gen"], None, &["test -f gen.txt"]),
            t("info", NodeKind::Notify, &["ok"], None, &[]),
            t("go", NodeKind::Approval, &["info"], None, &[]),
        ];
        let db = open_db(&root).unwrap();
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            ..Default::default()
        };
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        for (i, n) in nodes.iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
                params![id, n.id, i as i64, serde_json::to_string(n).unwrap()],
            )
            .unwrap();
        }
        start(None, &root, id, &Settings::default()).unwrap();
        let state = |node: &str| -> (String, Option<String>) {
            open_db(&root)
                .unwrap()
                .query_row(
                    "SELECT state, output FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                    params![id, node],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        let t0 = Instant::now();
        while state("go").0 != "blocked" && t0.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(200));
        }
        // Commande commitée sur la branche d'intégration, vérification réussie, notification passée.
        let (_, cwd) = crate::integration::open_or_create(&root).unwrap();
        assert_eq!(std::fs::read_to_string(cwd.join("gen.txt")).unwrap().trim(), "produit");
        assert_eq!(state("gen").0, "merged");
        let (ok, report) = state("ok");
        assert_eq!(ok, "merged");
        assert!(report.unwrap().contains("OK : vérification 1"));
        assert_eq!(state("info"), ("merged".into(), Some("Message info".into())));
        // Validation : attend l'utilisateur ; acceptée, le graphe se termine.
        assert_eq!(state("go").0, "blocked");
        open_db(&root)
            .unwrap()
            .execute(
                "UPDATE graph_nodes SET state = 'merged' WHERE graph_id = ?1 AND node_id = 'go'",
                [id],
            )
            .unwrap();
        let status = || -> String {
            open_db(&root)
                .unwrap()
                .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        while status() != "done" && t0.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(status(), "done");
        std::fs::remove_dir_all(root).unwrap();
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
    fn describes_tools() {
        let edit = serde_json::json!({"name": "Edit", "input": {"file_path": "/wt/src/math.ts"}});
        assert_eq!(describe_tool(&edit).unwrap(), "Edit math.ts");
        let bash = serde_json::json!({"name": "Bash", "input": {"command": "npm test\nsuite"}});
        assert_eq!(describe_tool(&bash).unwrap(), "Bash npm test");
    }
}

//! Historique des appels aux agents (tours d'agent, réparations, explorations, relectures,
//! planifications) : durée, issue, coût et jetons. Sert aux statistiques des graphes et à la
//! reprise après une fermeture d'IDEuh (tour resté ouvert = interrompu).

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::core::Core;
use crate::error::{Result, blocking};
use crate::guard;
use crate::orchestrator::NodeState;
use crate::tasks::{open_db, sql};

crate::sql_enum::sql_enum! {
    /// Nature d'un appel à un agent.
    pub enum TurnKind {
        Agent = "agent",
        Repair = "repair",
        Explore = "explore",
        Review = "review",
        Planner = "planner",
    }
}

crate::sql_enum::sql_enum! {
    /// Issue d'un appel.
    pub enum Outcome {
        Done = "done",
        Error = "error",
        /// IDEuh fermé pendant l'appel.
        Interrupted = "interrupted",
        Cancelled = "cancelled",
    }
}

/// Ce que l'appel a consommé, quand l'outil le dit (Claude : coût équivalent API et jetons).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub cost_usd: Option<f64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub num_turns: Option<i64>,
}

impl Usage {
    /// Réponse au format commun des appels ponctuels : la ligne `result` de `claude -p`
    /// (`--output-format json` ou `stream-json`).
    pub fn from_reply(v: &serde_json::Value) -> Self {
        let u = &v["usage"];
        let input = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
            .iter()
            .filter_map(|k| u[*k].as_i64())
            .reduce(|a, b| a + b);
        Usage {
            cost_usd: v["total_cost_usd"].as_f64(),
            input_tokens: input,
            output_tokens: u["output_tokens"].as_i64(),
            num_turns: v["num_turns"].as_i64(),
        }
    }

    /// [`Usage::from_reply`] sur une réponse complète (vide si illisible).
    pub fn from_reply_text(stdout: &str) -> Self {
        serde_json::from_str::<serde_json::Value>(stdout.trim())
            .map(|v| Self::from_reply(&v))
            .unwrap_or_default()
    }
}

/// Un appel à enregistrer : à quoi il se rattache.
#[derive(Debug, Clone, Default)]
pub struct Turn {
    pub graph: Option<i64>,
    pub node: Option<String>,
    pub task: Option<String>,
    pub executor: String,
    pub model: Option<String>,
}

impl Turn {
    /// Appel à noter avec ce modèle ; l'assistant est posé par l'appel (`Oneshot::run`).
    pub fn of_model(model: &str) -> Self {
        Turn {
            model: Some(model.to_string()),
            ..Default::default()
        }
    }

    pub fn graph(mut self, graph: i64, node: Option<&str>) -> Self {
        self.graph = Some(graph);
        self.node = node.map(String::from);
        self
    }

    pub fn task(mut self, task: &str) -> Self {
        self.task = Some(task.to_string());
        self
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Début d'un appel long (tour d'agent) : la ligne reste ouverte jusqu'à `end`.
pub fn begin(db: &Connection, kind: TurnKind, turn: &Turn) -> Result<i64> {
    db.execute(
        "INSERT INTO turns (kind, graph_id, node_id, task_id, executor, model, started_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            kind,
            turn.graph,
            turn.node,
            turn.task,
            turn.executor,
            turn.model,
            now_ms()
        ],
    )
    .map_err(sql)?;
    Ok(db.last_insert_rowid())
}

pub fn end(db: &Connection, id: i64, outcome: Outcome, usage: &Usage) -> Result<()> {
    db.execute(
        "UPDATE turns SET ended_at = ?1, outcome = ?2, cost_usd = ?3, input_tokens = ?4, output_tokens = ?5,
                num_turns = ?6 WHERE id = ?7",
        params![
            now_ms(),
            outcome,
            usage.cost_usd,
            usage.input_tokens,
            usage.output_tokens,
            usage.num_turns,
            id
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// Appel court déjà terminé (planification, relecture, exploration).
pub fn record(root: &Path, kind: TurnKind, turn: &Turn, started_at: i64, outcome: Outcome, usage: &Usage) {
    let write = || -> Result<()> {
        let db = open_db(root)?;
        let id = begin(&db, kind, turn)?;
        db.execute(
            "UPDATE turns SET started_at = ?1 WHERE id = ?2",
            params![started_at, id],
        )
        .map_err(sql)?;
        end(&db, id, outcome, usage)
    };
    if let Err(e) = write() {
        eprintln!("[ideuh] historique des appels : {e}");
    }
}

/// Tours restés ouverts d'un graphe (IDEuh fermé pendant qu'ils tournaient) : interrompus.
pub fn interrupt_open(db: &Connection, graph: i64) -> Result<usize> {
    db.execute(
        "UPDATE turns SET ended_at = ?1, outcome = ?2 WHERE graph_id = ?3 AND ended_at IS NULL",
        params![now_ms(), Outcome::Interrupted, graph],
    )
    .map_err(sql)
}

/// Le dernier tour d'agent du nœud a-t-il été interrompu ?
pub fn last_agent_interrupted(db: &Connection, graph: i64, node: &str) -> Result<bool> {
    let outcome: Option<Option<Outcome>> = db
        .query_row(
            "SELECT outcome FROM turns WHERE graph_id = ?1 AND node_id = ?2 AND kind IN ('agent', 'repair')
             ORDER BY id DESC LIMIT 1",
            params![graph, node],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ok(outcome.flatten() == Some(Outcome::Interrupted))
}

// ---------------------------------------------------------------------------
// Statistiques
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NodeStats {
    pub node_id: String,
    /// Temps passé dans un état actif (agent, vérifications, relecture, file d'intégration).
    pub active_secs: i64,
    pub calls: i64,
    pub interrupted: i64,
    pub cost_usd: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GraphStats {
    /// Instant du calcul (secondes Unix) : l'interface fait avancer les durées à partir de là.
    pub at: i64,
    /// Temps d'exécution du graphe (pauses exclues).
    pub running_secs: i64,
    pub cost_usd: f64,
    pub planner_cost_usd: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub calls: i64,
    pub nodes: Vec<NodeStats>,
}

/// Changements d'état d'un graphe : (nœud, instant en secondes, nature). Un avertissement n'en est
/// pas un : il ne doit pas arrêter le décompte du temps.
fn events(db: &Connection, graph: i64) -> Result<Vec<(Option<String>, i64, String)>> {
    db.prepare("SELECT node_id, at, kind FROM graph_events WHERE graph_id = ?1 AND kind != 'warning' ORDER BY id")
        .and_then(|mut s| {
            s.query_map([graph], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(sql)
}

/// Durée passée dans les états où `active` est vrai, d'après la suite des événements ;
/// un état actif encore en cours compte jusqu'à `now`.
fn active_time<'a>(changes: impl Iterator<Item = (i64, &'a str)>, active: impl Fn(&str) -> bool, now: i64) -> i64 {
    let mut total = 0;
    let mut since: Option<i64> = None;
    for (at, kind) in changes {
        match (since, active(kind)) {
            (None, true) => since = Some(at),
            (Some(s), false) => {
                total += at - s;
                since = None;
            }
            _ => {}
        }
    }
    total + since.map_or(0, |s| (now - s).max(0))
}

pub fn graph_stats(root: &Path, graph: i64) -> Result<GraphStats> {
    let db = open_db(root)?;
    let now = chrono::Utc::now().timestamp();
    let events = events(&db, graph)?;
    let running_secs = active_time(
        events
            .iter()
            .filter(|(n, _, _)| n.is_none())
            .map(|(_, at, k)| (*at, k.as_str())),
        |k| k == "running",
        now,
    );
    let mut nodes: HashMap<String, NodeStats> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut by_node: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for (n, at, k) in &events {
        if let Some(n) = n {
            by_node.entry(n.as_str()).or_default().push((*at, k.as_str()));
        }
    }
    // Un nœud dont le graphe n'est plus en cours ne compte pas jusqu'à maintenant.
    let status_now = events
        .iter()
        .rev()
        .find(|(n, _, _)| n.is_none())
        .map(|(_, _, k)| k.as_str());
    let horizon = if status_now == Some("running") {
        now
    } else {
        events.last().map_or(now, |(_, at, _)| *at)
    };
    for (node, changes) in &by_node {
        let secs = active_time(
            changes.iter().copied(),
            |k| NodeState::parse(k).is_some_and(NodeState::is_active),
            horizon,
        );
        order.push(node.to_string());
        nodes.insert(
            node.to_string(),
            NodeStats {
                node_id: node.to_string(),
                active_secs: secs,
                ..Default::default()
            },
        );
    }
    let mut stats = GraphStats {
        at: now,
        running_secs,
        ..Default::default()
    };
    let mut stmt = db
        .prepare("SELECT kind, node_id, outcome, cost_usd, input_tokens, output_tokens FROM turns WHERE graph_id = ?1")
        .map_err(sql)?;
    let rows = stmt
        .query_map([graph], |r| {
            Ok((
                r.get::<_, TurnKind>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<Outcome>>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    for (kind, node, outcome, cost, input, output) in rows {
        let (cost, input, output) = (cost.unwrap_or(0.0), input.unwrap_or(0), output.unwrap_or(0));
        stats.calls += 1;
        stats.cost_usd += cost;
        stats.input_tokens += input;
        stats.output_tokens += output;
        if kind == TurnKind::Planner {
            stats.planner_cost_usd += cost;
        }
        if let Some(node) = node {
            if !nodes.contains_key(&node) {
                order.push(node.clone());
            }
            let n = nodes.entry(node.clone()).or_insert_with(|| NodeStats {
                node_id: node,
                ..Default::default()
            });
            n.calls += 1;
            n.cost_usd += cost;
            n.input_tokens += input;
            n.output_tokens += output;
            if outcome == Some(Outcome::Interrupted) {
                n.interrupted += 1;
            }
        }
    }
    order.sort();
    order.dedup();
    stats.nodes = order.into_iter().filter_map(|n| nodes.remove(&n)).collect();
    Ok(stats)
}

/// Coût total (équivalent API) des appels de chaque graphe, pour la liste.
pub fn graph_costs(db: &Connection) -> Result<HashMap<i64, f64>> {
    db.prepare("SELECT graph_id, SUM(cost_usd) FROM turns WHERE graph_id IS NOT NULL GROUP BY graph_id")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0))))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(sql)
}

/// [`graph_stats`] pour l'interface : racine vérifiée, hors du fil asynchrone.
pub async fn stats_of(core: &Core, root: &str, id: i64) -> Result<GraphStats> {
    let root = guard::check(core, root)?;
    blocking(move || graph_stats(&root, id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reply_usage() {
        let v = serde_json::json!({
            "total_cost_usd": 0.25, "num_turns": 4,
            "usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 7}
        });
        assert_eq!(
            Usage::from_reply(&v),
            Usage {
                cost_usd: Some(0.25),
                input_tokens: Some(100),
                output_tokens: Some(7),
                num_turns: Some(4)
            }
        );
        assert_eq!(Usage::from_reply_text("pas du json"), Usage::default());
    }

    #[test]
    fn counts_active_time_only() {
        let changes = [
            (0, "ready"),
            (10, "running"),
            (40, "verifying"),
            (50, "blocked"),
            (100, "running"),
        ];
        let active = |k: &str| NodeState::parse(k).is_some_and(NodeState::is_active);
        // 10 → 50 actif, puis de nouveau actif depuis 100 jusqu'à 130.
        assert_eq!(active_time(changes.iter().copied(), active, 130), 70);
    }

    #[test]
    fn stats_and_interrupted_turns() {
        let root = std::env::temp_dir().join(format!("ideuh-turns-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = open_db(&root).unwrap();
        let turn = Turn::of_model("sonnet").graph(1, Some("t1"));
        let a = begin(&db, TurnKind::Agent, &turn).unwrap();
        let usage = Usage {
            cost_usd: Some(0.5),
            input_tokens: Some(1000),
            output_tokens: Some(50),
            num_turns: Some(3),
        };
        end(&db, a, Outcome::Done, &usage).unwrap();
        record(
            &root,
            TurnKind::Planner,
            &Turn::of_model("opus").graph(1, None),
            now_ms(),
            Outcome::Done,
            &Usage {
                cost_usd: Some(1.0),
                ..Default::default()
            },
        );
        // Tour en cours quand IDEuh se ferme : interrompu à la reprise.
        begin(&db, TurnKind::Repair, &turn).unwrap();
        assert!(!last_agent_interrupted(&db, 1, "t1").unwrap());
        assert_eq!(interrupt_open(&db, 1).unwrap(), 1);
        assert!(last_agent_interrupted(&db, 1, "t1").unwrap());

        // Graphe en cours depuis 100 s : un avertissement n'arrête pas le décompte.
        for (ago, kind) in [(100, "running"), (50, "warning")] {
            db.execute(
                "INSERT INTO graph_events (graph_id, node_id, at, kind, text) VALUES (1, NULL, ?1, ?2, '')",
                params![chrono::Utc::now().timestamp() - ago, kind],
            )
            .unwrap();
        }

        let stats = graph_stats(&root, 1).unwrap();
        assert!(stats.running_secs >= 100, "{}", stats.running_secs);
        assert_eq!((stats.calls, stats.cost_usd, stats.planner_cost_usd), (3, 1.5, 1.0));
        assert_eq!(stats.nodes.len(), 1);
        assert_eq!(
            (
                stats.nodes[0].calls,
                stats.nodes[0].interrupted,
                stats.nodes[0].input_tokens
            ),
            (2, 1, 1000)
        );
        assert_eq!(graph_costs(&db).unwrap()[&1], 1.5);
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }
}

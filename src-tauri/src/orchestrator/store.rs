//! Graphes enregistrés (`.ideuh/ideuh.db`) : lecture, liste, réglages, suppression, et
//! édition à la main (brouillon, ou nœuds pas encore démarrés d'un graphe en pause).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use super::*;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::tasks::{open_db, sql};

/// Résultat d'une planification : le graphe enregistré, ou les problèmes du plan.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planned {
    pub graph: Graph,
    /// Problèmes relevés par la validation (le graphe reste en brouillon, non exécutable).
    pub errors: Vec<String>,
    /// Champs d'un enregistrement ignorés (nœud démarré), par nœud.
    #[serde(default)]
    pub warnings: Vec<NodeWarning>,
}

/// Champs d'un nœud que l'enregistrement a ignorés, et pourquoi.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NodeWarning {
    pub node: String,
    pub fields: Vec<String>,
    pub reason: String,
}

impl NodeWarning {
    pub fn message(&self) -> String {
        format!(
            "« {} » : {} ignoré : {}",
            self.node,
            self.fields.join(", "),
            self.reason
        )
    }
}

/// États où l'agent du nœud tourne, attend la relecture ou la file d'intégration, ou où
/// l'intégration est faite : plus rien ne se change (le réglage n'aurait pas d'effet).
fn is_busy(state: NodeState) -> bool {
    matches!(
        state,
        NodeState::Running
            | NodeState::Verifying
            | NodeState::Repairing
            | NodeState::Reviewing
            | NodeState::Queued
            | NodeState::Integrating
            | NodeState::Merged
    )
}

/// Clés (hors `id`) dont la valeur diffère entre deux tâches.
fn changed_keys(a: &PlannedTask, b: &PlannedTask) -> Vec<String> {
    let (a, b) = (
        serde_json::to_value(a).unwrap_or_default(),
        serde_json::to_value(b).unwrap_or_default(),
    );
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
        return vec![];
    };
    let mut keys: Vec<String> = a
        .keys()
        .chain(b.keys())
        .filter(|k| k.as_str() != "id" && a.get(*k) != b.get(*k))
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) fn load_graph(db: &Connection, id: i64) -> Result<Graph> {
    let (title, objective, summary, status, config, created_at, message, dismissed): (
        String,
        String,
        String,
        GraphStatus,
        String,
        i64,
        Option<String>,
        String,
    ) = db
        .query_row(
            "SELECT title, objective, summary, status, config, created_at, message, dismissed
             FROM graphs WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| Error::msg("graphe introuvable"))?;
    let since: HashMap<String, i64> = db
        .prepare(
            "SELECT node_id, MAX(at) FROM graph_events WHERE graph_id = ?1 AND node_id IS NOT NULL GROUP BY node_id",
        )
        .and_then(|mut s| {
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<HashMap<_, _>>>()
        })
        .map_err(sql)?;
    let mut stmt = db
        .prepare(
            "SELECT spec, model, state, attempts, message, task_id, output, x, y, executor, review, instruction
             FROM graph_nodes WHERE graph_id = ?1 ORDER BY position",
        )
        .map_err(sql)?;
    let nodes = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, NodeState>(2)?,
                r.get::<_, u32>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<f64>>(7)?,
                r.get::<_, Option<f64>>(8)?,
                r.get::<_, Option<Executor>>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, Option<String>>(11)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?
        .into_iter()
        .filter_map(
            |(spec, model, state, attempts, message, task_id, output, x, y, executor, review, instruction)| {
                let task: PlannedTask = serde_json::from_str(&spec).ok()?;
                // Relectures d'avant la version 9 : points relus depuis le rapport.
                let review = review.and_then(|r| serde_json::from_str(&r).ok()).or_else(|| {
                    (task.kind == NodeKind::Review)
                        .then(|| output.as_deref().and_then(crate::reviewer::parse_report))
                        .flatten()
                });
                Some(GraphNode {
                    since: since.get(&task.id).copied(),
                    task,
                    model,
                    executor,
                    state,
                    attempts,
                    message,
                    task_id,
                    output,
                    x,
                    y,
                    review,
                    instruction,
                })
            },
        )
        .collect();
    // Dernier run de chaque dépôt où une tâche du graphe a été intégrée.
    let landings = db
        .prepare(
            "SELECT r.repo, r.number, r.status, r.target FROM runs r
             WHERE r.id IN (SELECT MAX(r2.id) FROM runs r2
                            JOIN run_items i ON i.run_id = r2.id
                            JOIN graph_nodes n ON n.task_id = i.task_id
                            WHERE n.graph_id = ?1 AND i.status = 'integrated' GROUP BY r2.repo)
             ORDER BY r.repo",
        )
        .and_then(|mut s| {
            s.query_map([id], |r| {
                Ok(Landing {
                    repo: r.get(0)?,
                    run: r.get(1)?,
                    status: r.get(2)?,
                    target: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(sql)?;
    Ok(Graph {
        id,
        title,
        objective,
        summary,
        status,
        config: serde_json::from_str(&config).unwrap_or_default(),
        created_at,
        message,
        nodes,
        dismissed: serde_json::from_str(&dismissed).unwrap_or_default(),
        landings,
    })
}

pub(super) fn save_nodes(db: &Connection, id: i64, plan: &Plan) -> Result<()> {
    db.execute("DELETE FROM graph_nodes WHERE graph_id = ?1", [id])
        .map_err(sql)?;
    for (i, t) in plan.tasks.iter().enumerate() {
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
            params![id, t.id, i as i64, serde_json::to_string(t)?],
        )
        .map_err(sql)?;
    }
    Ok(())
}

pub fn list_graphs(root: &Path) -> Result<Vec<GraphSummary>> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    crate::scheduler::recover(root)?;
    let db = open_db(root)?;
    let costs = crate::turns::graph_costs(&db)?;
    let mut stmt = db
        .prepare(
            "SELECT g.id, g.title, g.status, g.created_at,
                    (SELECT COUNT(*) FROM graph_nodes n WHERE n.graph_id = g.id),
                    (SELECT COUNT(*) FROM graph_nodes n WHERE n.graph_id = g.id AND n.state IN ('merged', 'skipped'))
             FROM graphs g WHERE g.status != 'deleted' ORDER BY g.id DESC",
        )
        .map_err(sql)?;
    stmt.query_map([], |r| {
        let id = r.get(0)?;
        Ok(GraphSummary {
            id,
            cost_usd: costs.get(&id).copied().unwrap_or(0.0),
            title: r.get(1)?,
            status: r.get(2)?,
            created_at: r.get(3)?,
            nodes: r.get::<_, i64>(4)? as usize,
            merged: r.get::<_, i64>(5)? as usize,
        })
    })
    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
    .map_err(sql)
}

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn graph_list(root: String, app: AppHandle) -> Result<Vec<GraphSummary>> {
    let root = guard::check(&app, &root)?;
    blocking(move || list_graphs(&root)).await
}

/// Graphe et, pour un brouillon, les problèmes de son plan.
#[tauri::command]
pub async fn graph_get(root: String, id: i64, app: AppHandle) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        crate::scheduler::recover(&root)?;
        let graph = load_graph(&open_db(&root)?, id)?;
        let errors = if graph.status.is_editable() {
            validate(&plan_of(&graph), &root, &crate::repos::ids(&root))
        } else {
            vec![]
        };
        Ok(Planned {
            graph,
            errors,
            warnings: vec![],
        })
    })
    .await
}

pub(crate) fn set_config(root: &Path, id: i64, config: &GraphConfig) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    // Dossiers en lecture seule : refusés d'emblée s'ils n'existent pas.
    read_only_dirs(root, &config.read_only_paths, &[])?;
    open_db(root)?
        .execute(
            "UPDATE graphs SET config = ?1 WHERE id = ?2",
            params![serde_json::to_string(config)?, id],
        )
        .map_err(sql)?;
    Ok(())
}

#[tauri::command]
pub async fn graph_set_config(root: String, id: i64, config: GraphConfig, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || set_config(&root, id, &config)).await
}

/// Supprime un graphe qui ne tourne pas (ses tâches éventuelles restent dans le panneau Tâches).
#[tauri::command]
pub async fn graph_delete(root: String, id: i64, cleanup: Option<bool>, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || delete(&root, id, cleanup.unwrap_or(false))).await
}

/// Supprime un graphe (masqué) ; `cleanup` : avec les worktrees et branches de ses nœuds.
pub(crate) fn delete(root: &Path, id: i64, cleanup: bool) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    let root = root.to_path_buf();
    {
        let db = open_db(&root)?;
        let status: GraphStatus = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)?;
        if status == GraphStatus::Running {
            return Err(Error::msg("mettez le graphe en pause avant de le supprimer"));
        }
        if cleanup {
            crate::scheduler::cleanup_graph(&root, id)?;
        }
        db.execute("UPDATE graphs SET status = 'deleted' WHERE id = ?1", [id])
            .map_err(sql)?;
        crate::scheduler::cleanup_logs(&root)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Éditeur de graphe
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Éditeur de graphe
// ---------------------------------------------------------------------------

/// Nœud tel qu'édité dans l'interface.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEdit {
    #[serde(flatten)]
    pub task: PlannedTask,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub executor: Option<Executor>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

/// Enregistre le graphe édité : brouillon modifiable en entier ; en pause, seuls les nœuds
/// pas encore démarrés changent. Les autres gardent leur contenu (leur position bouge, et
/// model, effort et tier aussi tant qu'ils ne tournent pas) ; ce qui est ignoré est signalé
/// par nœud dans `warnings`. Renvoie le graphe et les problèmes du plan (validation en direct).
pub fn save_graph(root: &Path, id: i64, edits: &[NodeEdit]) -> Result<Planned> {
    let _lease = crate::lease::ensure(root)?;
    let mut db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    if !graph.status.is_editable() {
        return Err(Error::msg("seul un graphe en brouillon ou en pause se modifie"));
    }
    let draft = graph.status == GraphStatus::Draft;
    let current: HashMap<&str, &GraphNode> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let locked = |n: &GraphNode| !draft && !n.state.is_editable();
    let kept: HashSet<&str> = edits.iter().map(|e| e.task.id.as_str()).collect();
    if let Some(n) = graph.nodes.iter().find(|n| locked(n) && !kept.contains(n.id.as_str())) {
        return Err(Error::msg(format!(
            "« {} » a déjà démarré : il ne peut plus être supprimé",
            n.title
        )));
    }
    let mut warnings = Vec::new();
    let tx = db.transaction().map_err(sql)?;
    for n in &graph.nodes {
        if !kept.contains(n.id.as_str()) {
            tx.execute(
                "DELETE FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                params![id, n.id],
            )
            .map_err(sql)?;
        }
    }
    for (i, e) in edits.iter().enumerate() {
        let model = e.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
        match current.get(e.task.id.as_str()) {
            Some(n) if locked(n) => {
                // Un nœud démarré garde son contenu ; model, effort et tier se changent tant
                // qu'il ne tourne pas (ils servent à son prochain démarrage). Un nœud relayé
                // (escaladé) ne change plus : c'est son relais qui reprend la tâche.
                let busy = is_busy(n.state);
                let relayed = n.state == NodeState::Escalated;
                let frozen = busy || relayed;
                let new_model = model.map(str::to_string);
                let tuning = [
                    ("model", new_model != n.model),
                    ("effort", e.task.effort != n.task.effort),
                    ("tier", e.task.tier != n.task.tier),
                ];
                let mut ignored = changed_keys(&n.task, &e.task);
                ignored.retain(|k| k != "effort" && k != "tier");
                if e.executor.is_some() && e.executor != n.executor {
                    ignored.push("executor".into());
                }
                let relay = graph
                    .nodes
                    .iter()
                    .find(|r| r.climb.as_ref().is_some_and(|c| c.from == n.id))
                    .map(|r| r.id.as_str());
                let reason = match n.state {
                    _ if relayed => format!(
                        "le nœud a buté : son relais « {} » reprend la tâche, c'est lui qu'il faut modifier",
                        relay.unwrap_or("du palier suivant")
                    ),
                    NodeState::Merged => "le nœud est intégré : rien ne change".to_string(),
                    NodeState::Queued => {
                        "le nœud attend dans la file d'intégration : rien ne change tant qu'il y est".to_string()
                    }
                    NodeState::Reviewing => "le nœud est en relecture : rien ne change tant qu'elle dure".to_string(),
                    _ if busy => format!(
                        "le nœud est en cours (état {}) : rien ne change tant qu'il tourne ; arrêtez-le d'abord (node_action stop)",
                        n.state.as_str()
                    ),
                    _ => format!(
                        "le nœud a déjà démarré (état {}) : seuls model, effort et tier se changent",
                        n.state.as_str()
                    ),
                };
                if frozen {
                    ignored.extend(tuning.iter().filter(|(_, c)| *c).map(|(k, _)| k.to_string()));
                }
                if !ignored.is_empty() {
                    warnings.push(NodeWarning {
                        node: e.task.id.clone(),
                        fields: ignored,
                        reason,
                    });
                }
                if frozen {
                    tx.execute(
                        "UPDATE graph_nodes SET position = ?1, x = ?2, y = ?3 WHERE graph_id = ?4 AND node_id = ?5",
                        params![i as i64, e.x, e.y, id, e.task.id],
                    )
                    .map_err(sql)?;
                } else {
                    let spec = PlannedTask {
                        effort: e.task.effort.clone(),
                        tier: e.task.tier,
                        ..n.task.clone()
                    };
                    tx.execute(
                        "UPDATE graph_nodes SET position = ?1, spec = ?2, model = ?3, x = ?4, y = ?5
                         WHERE graph_id = ?6 AND node_id = ?7",
                        params![i as i64, serde_json::to_string(&spec)?, model, e.x, e.y, id, e.task.id],
                    )
                    .map_err(sql)?;
                }
            }
            Some(_) => {
                tx.execute(
                    "UPDATE graph_nodes SET position = ?1, spec = ?2, model = ?3, x = ?4, y = ?5, executor = ?6
                     WHERE graph_id = ?7 AND node_id = ?8",
                    params![
                        i as i64,
                        serde_json::to_string(&e.task)?,
                        model,
                        e.x,
                        e.y,
                        e.executor,
                        id,
                        e.task.id
                    ],
                )
                .map_err(sql)?;
            }
            None => {
                tx.execute(
                    "INSERT INTO graph_nodes (graph_id, node_id, position, spec, model, state, x, y, executor)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?8)",
                    params![
                        id,
                        e.task.id,
                        i as i64,
                        serde_json::to_string(&e.task)?,
                        model,
                        e.x,
                        e.y,
                        e.executor
                    ],
                )
                .map_err(sql)?;
            }
        }
    }
    // En pause : un nœud prêt dont on vient d'ajouter une dépendance redevient en attente
    // (l'ordonnanceur le remettra prêt quand ses dépendances seront intégrées).
    if !draft {
        tx.execute(
            "UPDATE graph_nodes SET state = 'pending' WHERE graph_id = ?1 AND state = 'ready'",
            [id],
        )
        .map_err(sql)?;
    }
    tx.commit().map_err(sql)?;
    let graph = load_graph(&db, id)?;
    let errors = validate(&plan_of(&graph), root, &crate::repos::ids(root));
    Ok(Planned {
        graph,
        errors,
        warnings,
    })
}

pub(crate) fn plan_of(graph: &Graph) -> Plan {
    Plan {
        title: graph.title.clone(),
        summary: graph.summary.clone(),
        tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
    }
}

/// Graphe vide, construit à la main dans l'éditeur.
pub fn create_graph(root: &Path, title: &str, objective: &str, nodes: &[PlannedTask]) -> Result<Planned> {
    let _lease = crate::lease::ensure(root)?;
    let repos = crate::repos::require(root)?;
    let mut nodes = nodes.to_vec();
    super::default_repo(&mut nodes, &repos);
    let title = if title.trim().is_empty() {
        "Nouveau graphe"
    } else {
        title.trim()
    };
    let db = open_db(root)?;
    db.execute(
        "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES (?1, ?2, '', 'draft', ?3, ?4)",
        params![
            title,
            objective.trim(),
            serde_json::to_string(&GraphConfig::defaults())?,
            chrono::Utc::now().timestamp()
        ],
    )
    .map_err(sql)?;
    let id = db.last_insert_rowid();
    save_nodes(
        &db,
        id,
        &Plan {
            title: title.to_string(),
            summary: String::new(),
            tasks: nodes.clone(),
        },
    )?;
    let graph = load_graph(&db, id)?;
    let errors = if nodes.is_empty() {
        vec![]
    } else {
        validate(&plan_of(&graph), root, &repos)
    };
    Ok(Planned {
        graph,
        errors,
        warnings: vec![],
    })
}

#[tauri::command]
pub async fn graph_save(root: String, id: i64, nodes: Vec<NodeEdit>, app: AppHandle) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    blocking(move || save_graph(&root, id, &nodes)).await
}

/// Positions seules (déplacement d'un nœud, « Réorganiser ») : permises à tout moment.
#[tauri::command]
pub async fn graph_positions(
    root: String,
    id: i64,
    positions: Vec<(String, Option<f64>, Option<f64>)>,
    app: AppHandle,
) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let _lease = crate::lease::ensure(&root)?;
        let db = open_db(&root)?;
        for (node, x, y) in positions {
            db.execute(
                "UPDATE graph_nodes SET x = ?1, y = ?2 WHERE graph_id = ?3 AND node_id = ?4",
                params![x, y, id, node],
            )
            .map_err(sql)?;
        }
        Ok(())
    })
    .await
}

/// Titre et objectifs d'un graphe en brouillon ou en pause.
pub(crate) fn rename_graph(root: &Path, id: i64, title: &str, objective: &str) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::msg("titre vide"));
    }
    let db = open_db(root)?;
    db.execute(
        "UPDATE graphs SET title = ?1, objective = ?2 WHERE id = ?3 AND status IN ('draft', 'paused')",
        params![title, objective.trim(), id],
    )
    .map_err(sql)?;
    // Graphe issu d'un modèle : l'objectif saisi prend la place de {objectif}.
    if !objective.trim().is_empty() {
        let graph = load_graph(&db, id)?;
        for n in graph.nodes.iter().filter(|n| n.state.is_editable()) {
            let spec = serde_json::to_string(&n.task)?;
            if spec.contains(crate::templates::PLACEHOLDER) {
                let mut task = n.task.clone();
                task.title = crate::templates::fill_placeholder(&task.title, objective.trim());
                task.goal = crate::templates::fill_placeholder(&task.goal, objective.trim());
                task.acceptance = task
                    .acceptance
                    .iter()
                    .map(|a| crate::templates::fill_placeholder(a, objective.trim()))
                    .collect();
                db.execute(
                    "UPDATE graph_nodes SET spec = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                    params![serde_json::to_string(&task)?, id, n.id],
                )
                .map_err(sql)?;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn graph_rename(root: String, id: i64, title: String, objective: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || rename_graph(&root, id, &title, &objective)).await
}

#[tauri::command]
pub async fn graph_create(root: String, title: String, objective: String, app: AppHandle) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    blocking(move || create_graph(&root, &title, &objective, &[])).await
}

#[cfg(test)]
mod tests {
    use super::super::tests::{plan, task};
    use super::*;

    #[test]
    fn edits_respect_started_nodes() {
        let root = std::env::temp_dir().join(format!("ideuh-edit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let g = create_graph(&root, "", "à la main", &[]).unwrap().graph;
        assert_eq!(
            (g.title.as_str(), g.nodes.len(), g.status.as_str()),
            ("Nouveau graphe", 0, "draft")
        );
        let edit = |t: PlannedTask, x: Option<f64>| NodeEdit {
            task: t,
            model: Some(" ".into()),
            executor: None,
            x,
            y: Some(10.0),
        };
        // Brouillon : ajout, lien, position ; une dépendance inconnue est signalée.
        let out = save_graph(
            &root,
            g.id,
            &[edit(task("a", &[]), Some(5.0)), edit(task("b", &["a", "zz"]), None)],
        )
        .unwrap();
        assert_eq!(out.graph.nodes.len(), 2);
        assert_eq!(out.graph.nodes[0].x, Some(5.0));
        assert_eq!(out.graph.nodes[0].model, None);
        assert!(out.errors.iter().any(|e| e.contains("« zz »")), "{:?}", out.errors);
        // En pause : un nœud démarré garde son contenu et ne se supprime pas.
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'paused' WHERE id = ?1", [g.id])
            .unwrap();
        db.execute("UPDATE graph_nodes SET state = 'merged' WHERE node_id = 'a'", [])
            .unwrap();
        let mut changed = task("a", &[]);
        changed.title = "Autre titre".into();
        let out = save_graph(&root, g.id, &[edit(changed, Some(50.0)), edit(task("b", &["a"]), None)]).unwrap();
        assert_eq!(out.graph.nodes[0].title, "Tâche a");
        assert_eq!(out.graph.nodes[0].x, Some(50.0));
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert!(save_graph(&root, g.id, &[edit(task("b", &[]), None)]).is_err());
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn graphs_are_stored() {
        let root = std::env::temp_dir().join(format!("ideuh-graph-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('T', 'O', 'S', 'draft', '{}', 0)",
            [],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        save_nodes(&db, id, &plan(vec![task("t1", &[]), task("t2", &["t1"])])).unwrap();
        let g = load_graph(&db, id).unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.nodes[1].task.depends, ["t1"]);
        assert_eq!(g.config, GraphConfig::default());
        assert_eq!(list_graphs(&root).unwrap()[0].nodes, 2);
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }
}

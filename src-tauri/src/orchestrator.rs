//! Orchestrateur (palier 3) : des objectifs en langage naturel, un Planner (Claude en
//! lecture seule, sortie imposée par `--json-schema`) qui produit un graphe de tâches,
//! validé par Rust (dépendances, cycles, chemins) puis approuvé par l'utilisateur avant
//! exécution par l'ordonnanceur (scheduler.rs).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::claude_cli::{Oneshot, Tools};
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::process::Cancel;
use crate::settings::SettingsState;
use crate::tasks::{Autonomy, open_db, sql};

const PLANNER_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const RULES_BYTES: usize = 20_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    /// Un agent Claude dans sa branche et son worktree.
    Agent,
    /// Une commande déterministe (installation, génération de code…).
    Shell,
    /// Une décision ou une action de l'utilisateur.
    Human,
    /// Validation par l'utilisateur des changements intégrés jusque-là (accepter ou refuser).
    Approval,
    /// Vérifications sur l'état intégré (`checks`, sinon les gates du projet) : un jalon de CI.
    Check,
    /// Relecture de tout le travail intégré par un Claude en lecture seule (`goal` : ce qu'il
    /// doit regarder en priorité).
    Review,
    /// Exploration en lecture seule (`goal` : la question) : le rapport est transmis aux
    /// nœuds qui en dépendent.
    Explore,
    /// Alerte de bureau (`goal` : le message), puis le graphe continue.
    Notify,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LockMode {
    /// Écriture : aucune autre tâche active sur la zone.
    Exclusive,
    /// Lecture d'une zone sensible : compatible avec d'autres lectures.
    Shared,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Lock {
    /// Motif de chemins relatif au projet (`src/lib/**`, `package.json`).
    pub pattern: String,
    pub mode: LockMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// Tâche telle que décrite par le Planner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    /// Objectif détaillé : la consigne donnée à l'agent.
    pub goal: String,
    pub kind: NodeKind,
    /// Commande d'un nœud `shell`.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub depends: Vec<String>,
    /// Fichiers ou motifs que la tâche prévoit de créer ou modifier.
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub locks: Vec<Lock>,
    /// Critères d'acceptation vérifiables.
    #[serde(default)]
    pub acceptance: Vec<String>,
    /// Commandes de vérification propres à la tâche (en plus des gates du projet).
    #[serde(default)]
    pub checks: Vec<String>,
    pub risk: Risk,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// Titre court du graphe.
    pub title: String,
    /// Approche retenue, en quelques phrases.
    pub summary: String,
    pub tasks: Vec<PlannedTask>,
}

const PLAN_SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "title": { "type": "string" },
    "summary": { "type": "string" },
    "tasks": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "id": { "type": "string" },
          "title": { "type": "string" },
          "goal": { "type": "string" },
          "kind": { "type": "string", "enum": ["agent", "shell", "human", "approval", "check", "review", "explore", "notify"] },
          "command": { "type": "string" },
          "depends": { "type": "array", "items": { "type": "string" } },
          "paths": { "type": "array", "items": { "type": "string" } },
          "locks": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "pattern": { "type": "string" },
                "mode": { "type": "string", "enum": ["exclusive", "shared"] }
              },
              "required": ["pattern", "mode"]
            }
          },
          "acceptance": { "type": "array", "items": { "type": "string" } },
          "checks": { "type": "array", "items": { "type": "string" } },
          "risk": { "type": "string", "enum": ["low", "medium", "high"] }
        },
        "required": ["id", "title", "goal", "kind", "depends", "paths", "locks", "acceptance", "risk"]
      }
    }
  },
  "required": ["title", "summary", "tasks"]
}"#;

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Chemin ou motif relatif au projet, sans remontée (`..`) ni chemin absolu.
fn valid_pattern(p: &str) -> bool {
    let p = p.trim();
    !p.is_empty()
        && !Path::new(p).is_absolute()
        && !Path::new(p).components().any(|c| matches!(c, Component::ParentDir))
}

/// Problèmes du plan (vide = valide) : identifiants, dépendances, cycles, chemins, nœuds shell.
pub fn validate(plan: &Plan) -> Vec<String> {
    let mut errors = Vec::new();
    if plan.tasks.is_empty() {
        errors.push("le plan ne contient aucune tâche".into());
    }
    let mut ids = HashSet::new();
    for t in &plan.tasks {
        if t.id.trim().is_empty() || !ids.insert(t.id.as_str()) {
            errors.push(format!("identifiant de tâche vide ou en double : « {} »", t.id));
        }
        if t.title.trim().is_empty() {
            errors.push(format!("{} : titre vide", t.id));
        }
        if t.title.contains(crate::templates::PLACEHOLDER) || t.goal.contains(crate::templates::PLACEHOLDER) {
            errors.push(format!(
                "{} : {} à remplacer (saisissez l'objectif du graphe)",
                t.id,
                crate::templates::PLACEHOLDER
            ));
        }
        if t.kind == NodeKind::Shell && t.command.as_deref().is_none_or(|c| c.trim().is_empty()) {
            errors.push(format!("{} : tâche shell sans commande", t.id));
        }
        for p in t.paths.iter().chain(t.locks.iter().map(|l| &l.pattern)) {
            if !valid_pattern(p) {
                errors.push(format!(
                    "{} : chemin invalide « {p} » (relatif au projet, sans ..)",
                    t.id
                ));
            }
        }
    }
    for t in &plan.tasks {
        for d in &t.depends {
            if d == &t.id {
                errors.push(format!("{} dépend d'elle-même", t.id));
            } else if !ids.contains(d.as_str()) {
                errors.push(format!("{} dépend d'une tâche inconnue « {d} »", t.id));
            }
        }
    }
    if let Some(cycle) = find_cycle(&plan.tasks) {
        errors.push(format!("dépendances circulaires : {}", cycle.join(" → ")));
    }
    errors
}

/// Un cycle de dépendances, s'il y en a un (parcours en profondeur).
fn find_cycle(tasks: &[PlannedTask]) -> Option<Vec<String>> {
    let deps: HashMap<&str, Vec<&str>> = tasks
        .iter()
        .map(|t| (t.id.as_str(), t.depends.iter().map(String::as_str).collect()))
        .collect();
    // 0 = non visité, 1 = en cours, 2 = terminé.
    let mut state: HashMap<&str, u8> = HashMap::new();
    let mut path: Vec<&str> = Vec::new();
    fn visit<'a>(
        n: &'a str,
        deps: &HashMap<&'a str, Vec<&'a str>>,
        state: &mut HashMap<&'a str, u8>,
        path: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        match state.get(n) {
            Some(2) => return None,
            Some(1) => {
                let start = path.iter().position(|p| *p == n).unwrap_or(0);
                let mut cycle: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
                cycle.push(n.to_string());
                return Some(cycle);
            }
            _ => {}
        }
        state.insert(n, 1);
        path.push(n);
        for d in deps.get(n).into_iter().flatten() {
            if deps.contains_key(d)
                && let Some(c) = visit(d, deps, state, path)
            {
                return Some(c);
            }
        }
        path.pop();
        state.insert(n, 2);
        None
    }
    for t in tasks {
        if let Some(c) = visit(&t.id, &deps, &mut state, &mut path) {
            return Some(c);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Planner
// ---------------------------------------------------------------------------

fn rules(root: &Path) -> String {
    ["CLAUDE.md", "AGENTS.md"]
        .iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(root.join(f)).ok()?;
            Some(format!(
                "### {f}\n{}",
                text.chars().take(RULES_BYTES).collect::<String>()
            ))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn planner_prompt(root: &Path, objective: &str, max_tasks: u32, previous: Option<(&Plan, &str)>) -> String {
    let gates = crate::gates::load(root)
        .map(|c| {
            c.gates
                .iter()
                .filter(|g| g.enabled)
                .map(|g| format!("- {} : `{}`", g.name, g.command))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let mut p = format!(
        "Tu es le Planner d'IDEuh. Tu découpes des objectifs en un graphe de tâches exécutées par \
des agents Claude en parallèle, chacun dans sa propre branche Git et son propre worktree ; les \
tâches terminées sont fusionnées une à une dans une branche d'intégration, puis vérifiées. Explore \
le dépôt (dossier courant) en lecture seule (Read, Grep, Glob) avant de planifier.

Règles du découpage :
- Au plus {max_tasks} tâches. Chacune est réalisable par un agent seul, de bout en bout, et \
vérifiable ; ni trop grosse (un agent s'y perdrait) ni trop fine (chaque tâche coûte un worktree et \
une intégration).
- Maximise le parallélisme : une dépendance (`depends`) seulement si la tâche a réellement besoin \
du résultat d'une autre (elle partira de l'état intégré de ses dépendances).
- `paths` : fichiers ou motifs (`src/lib/**`) que la tâche prévoit de créer ou de modifier, relatifs \
à la racine du dépôt. `locks` : zones à protéger pendant la tâche, `exclusive` pour ce qu'elle \
modifie (deux tâches dont les verrous exclusifs se recouvrent ne tournent jamais en même temps), \
`shared` pour une zone qu'elle lit et que personne ne doit modifier pendant ce temps. Des fichiers \
partagés très demandés (package.json, fichier de routes, index d'exports) méritent un verrou exclusif.
- `goal` : consigne complète et autonome pour l'agent (contexte utile, ce qu'il faut faire, ce qu'il \
ne faut pas toucher). `acceptance` : critères vérifiables. `checks` : commandes de vérification \
propres à la tâche, seulement si elles ajoutent quelque chose aux vérifications du projet.
- `kind` : `agent` en général (un agent qui modifie le code) ; et au besoin : `explore` pour une \
exploration en lecture seule dont le rapport est transmis aux tâches qui en dépendent (`goal` : la \
question) ; `shell` pour une commande déterministe (champ `command`) ; `check` pour un jalon de \
vérification sur l'état intégré (`checks` : les commandes, sinon celles du projet) ; `review` pour \
une relecture globale du travail intégré (`goal` : ce qu'il faut regarder) ; `approval` quand \
l'utilisateur doit valider les changements avant la suite ; `human` pour une action que seul \
l'utilisateur peut faire (identifiants, choix produit) ; `notify` pour le prévenir à une étape \
(`goal` : le message). N'en ajoute que s'ils servent vraiment.
- `risk` : `high` si la tâche touche des zones sensibles ou mal couvertes par les tests.
- Identifiants courts (`t1`, `t2`…). Titres et consignes en français, comme ces objectifs.

## Objectifs
{objective}
"
    );
    if !gates.is_empty() {
        p += &format!("\n## Vérifications automatiques du projet (lancées après chaque tâche)\n{gates}\n");
    }
    let rules = rules(root);
    if !rules.is_empty() {
        p += &format!("\n## Règles du projet\n{rules}\n");
    }
    if let Some((plan, feedback)) = previous {
        p += &format!(
            "\n## Plan précédent, à revoir\n```json\n{}\n```\n\n## Remarques de l'utilisateur\n{feedback}\n",
            serde_json::to_string_pretty(plan).unwrap_or_default()
        );
    }
    p
}

fn parse_plan(stdout: &str) -> Result<Plan> {
    crate::claude_cli::reply_structured(stdout, "Planner")
}

static PLANNING: LazyLock<Mutex<HashMap<std::path::PathBuf, Arc<Cancel>>>> = LazyLock::new(Default::default);

fn run_planner(root: &Path, settings: &crate::settings::Settings, model: &str, prompt: &str) -> Result<Plan> {
    let cancel = Arc::new(Cancel::new());
    PLANNING.lock().unwrap().insert(root.to_path_buf(), cancel.clone());
    let out = Oneshot {
        what: "Planner",
        model,
        tools: Tools::ReadOnly,
        schema: Some(PLAN_SCHEMA),
        timeout: PLANNER_TIMEOUT,
        cancel: Some(&cancel),
    }
    .run(settings, root, prompt);
    PLANNING.lock().unwrap().remove(root);
    parse_plan(&out?)
}

// ---------------------------------------------------------------------------
// Graphes enregistrés
// ---------------------------------------------------------------------------

/// Réglages d'exécution, choisis sur l'écran d'approbation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct GraphConfig {
    pub planner_model: String,
    /// Modèle des agents (chaque tâche peut le remplacer).
    pub agent_model: String,
    /// Tâches menées de front.
    pub parallelism: u32,
    pub autonomy: Autonomy,
    /// Pause automatique quand une limite du quota Claude atteint ce pourcentage (0 = jamais).
    pub pause_at: u32,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            planner_model: "opus".into(),
            agent_model: "sonnet".into(),
            parallelism: 2,
            autonomy: Autonomy::Auto,
            pause_at: 90,
        }
    }
}

crate::sql_enum::sql_enum! {
    /// État d'exécution d'un nœud.
    pub enum NodeState {
        /// Dépendances pas encore intégrées.
        Pending = "pending",
        Ready = "ready",
        Running = "running",
        Verifying = "verifying",
        Repairing = "repairing",
        Reviewing = "reviewing",
        /// Dans la file d'intégration.
        Queued = "queued",
        Integrating = "integrating",
        /// Intégré à la branche du run (ou terminé, pour un nœud sans code).
        Merged = "merged",
        /// Refusé par l'utilisateur.
        Failed = "failed",
        /// Arrêté en attente de l'utilisateur.
        Blocked = "blocked",
        Skipped = "skipped",
    }
}

impl NodeState {
    /// États qui occupent une place : un fil est en cours pour le nœud.
    pub const ACTIVE: [NodeState; 6] = [
        NodeState::Running,
        NodeState::Verifying,
        NodeState::Repairing,
        NodeState::Reviewing,
        NodeState::Queued,
        NodeState::Integrating,
    ];

    pub fn is_active(self) -> bool {
        Self::ACTIVE.contains(&self)
    }

    /// Libère les dépendants.
    pub fn is_done(self) -> bool {
        matches!(self, NodeState::Merged | NodeState::Skipped)
    }

    /// Pas encore démarré : modifiable et supprimable.
    pub fn is_editable(self) -> bool {
        matches!(self, NodeState::Pending | NodeState::Ready)
    }
}

crate::sql_enum::sql_enum! {
    /// État d'un graphe.
    pub enum GraphStatus {
        Draft = "draft",
        Running = "running",
        Paused = "paused",
        Done = "done",
        Cancelled = "cancelled",
        /// Supprimé (masqué, ses tâches restent).
        Deleted = "deleted",
    }
}

impl GraphStatus {
    /// Le graphe se modifie (en entier en brouillon, ses nœuds pas encore démarrés en pause).
    pub fn is_editable(self) -> bool {
        matches!(self, GraphStatus::Draft | GraphStatus::Paused)
    }
}

/// Nœud du graphe : la tâche planifiée et son exécution.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    #[serde(flatten)]
    pub task: PlannedTask,
    /// Modèle propre à ce nœud (sinon celui du graphe).
    pub model: Option<String>,
    pub state: NodeState,
    pub attempts: u32,
    pub message: Option<String>,
    /// Tâche parallèle créée pour l'exécuter (palier 1).
    pub task_id: Option<String>,
    /// Résultat du nœud : rapport d'exploration, de relecture, de vérification.
    pub output: Option<String>,
    /// Position choisie dans l'éditeur (sinon disposition automatique).
    pub x: Option<f64>,
    pub y: Option<f64>,
}

impl std::ops::Deref for GraphNode {
    type Target = PlannedTask;
    fn deref(&self) -> &PlannedTask {
        &self.task
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    pub id: i64,
    pub title: String,
    pub objective: String,
    pub summary: String,
    pub status: GraphStatus,
    pub config: GraphConfig,
    pub created_at: i64,
    pub message: Option<String>,
    pub nodes: Vec<GraphNode>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSummary {
    pub id: i64,
    pub title: String,
    pub status: GraphStatus,
    pub created_at: i64,
    pub nodes: usize,
    pub merged: usize,
}

pub(crate) fn load_graph(db: &Connection, id: i64) -> Result<Graph> {
    let (title, objective, summary, status, config, created_at, message): (
        String,
        String,
        String,
        GraphStatus,
        String,
        i64,
        Option<String>,
    ) = db
        .query_row(
            "SELECT title, objective, summary, status, config, created_at, message FROM graphs WHERE id = ?1",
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
                ))
            },
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| Error::msg("graphe introuvable"))?;
    let mut stmt = db
        .prepare(
            "SELECT spec, model, state, attempts, message, task_id, output, x, y FROM graph_nodes WHERE graph_id = ?1 ORDER BY position",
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
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?
        .into_iter()
        .filter_map(|(spec, model, state, attempts, message, task_id, output, x, y)| {
            Some(GraphNode {
                task: serde_json::from_str(&spec).ok()?,
                model,
                state,
                attempts,
                message,
                task_id,
                output,
                x,
                y,
            })
        })
        .collect();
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
    })
}

fn save_nodes(db: &Connection, id: i64, plan: &Plan) -> Result<()> {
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

/// Résultat d'une planification : le graphe enregistré, ou les problèmes du plan.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planned {
    pub graph: Graph,
    /// Problèmes relevés par la validation (le graphe reste en brouillon, non exécutable).
    pub errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub objective: String,
    pub planner_model: Option<String>,
    pub max_tasks: Option<u32>,
}

pub fn plan(root: &Path, req: &PlanRequest, settings: &crate::settings::Settings) -> Result<Planned> {
    let objective = req.objective.trim();
    if objective.is_empty() {
        return Err(Error::msg("objectifs vides"));
    }
    crate::tasks::repo_paths(root)?;
    let mut config = GraphConfig::default();
    if let Some(m) = req.planner_model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        config.planner_model = m.to_string();
    }
    let max = req.max_tasks.unwrap_or(8).clamp(1, 30);
    let plan = run_planner(
        root,
        settings,
        &config.planner_model,
        &planner_prompt(root, objective, max, None),
    )?;
    let errors = validate(&plan);
    let db = open_db(root)?;
    db.execute(
        "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES (?1, ?2, ?3, 'draft', ?4, ?5)",
        params![
            plan.title,
            objective,
            plan.summary,
            serde_json::to_string(&config)?,
            chrono::Utc::now().timestamp()
        ],
    )
    .map_err(sql)?;
    let id = db.last_insert_rowid();
    save_nodes(&db, id, &plan)?;
    Ok(Planned {
        graph: load_graph(&db, id)?,
        errors,
    })
}

/// Nouvelle planification d'un brouillon, à partir du plan actuel et des remarques.
pub fn replan(root: &Path, id: i64, feedback: &str, settings: &crate::settings::Settings) -> Result<Planned> {
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    if graph.status != GraphStatus::Draft {
        return Err(Error::msg("seul un graphe pas encore lancé peut être replanifié"));
    }
    let current = Plan {
        title: graph.title.clone(),
        summary: graph.summary.clone(),
        tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
    };
    let max = (current.tasks.len() as u32 + 4).clamp(4, 30);
    let prompt = planner_prompt(root, &graph.objective, max, Some((&current, feedback.trim())));
    let plan = run_planner(root, settings, &graph.config.planner_model, &prompt)?;
    let errors = validate(&plan);
    db.execute(
        "UPDATE graphs SET title = ?1, summary = ?2 WHERE id = ?3",
        params![plan.title, plan.summary, id],
    )
    .map_err(sql)?;
    save_nodes(&db, id, &plan)?;
    Ok(Planned {
        graph: load_graph(&db, id)?,
        errors,
    })
}

pub fn list_graphs(root: &Path) -> Result<Vec<GraphSummary>> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    crate::scheduler::recover(root)?;
    let db = open_db(root)?;
    let mut stmt = db
        .prepare(
            "SELECT g.id, g.title, g.status, g.created_at,
                    (SELECT COUNT(*) FROM graph_nodes n WHERE n.graph_id = g.id),
                    (SELECT COUNT(*) FROM graph_nodes n WHERE n.graph_id = g.id AND n.state IN ('merged', 'skipped'))
             FROM graphs g WHERE g.status != 'deleted' ORDER BY g.id DESC",
        )
        .map_err(sql)?;
    stmt.query_map([], |r| {
        Ok(GraphSummary {
            id: r.get(0)?,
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
pub async fn graph_plan(
    root: String,
    request: PlanRequest,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || plan(&root, &request, &settings)).await
}

#[tauri::command]
pub async fn graph_replan(
    root: String,
    id: i64,
    feedback: String,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || replan(&root, id, &feedback, &settings)).await
}

#[tauri::command]
pub fn graph_plan_cancel(root: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    if let Some(cancel) = PLANNING.lock().unwrap().get(&root) {
        cancel.cancel();
    }
    Ok(())
}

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
            validate(&Plan {
                title: graph.title.clone(),
                summary: graph.summary.clone(),
                tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
            })
        } else {
            vec![]
        };
        Ok(Planned { graph, errors })
    })
    .await
}

#[tauri::command]
pub async fn graph_set_config(root: String, id: i64, config: GraphConfig, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        open_db(&root)?
            .execute(
                "UPDATE graphs SET config = ?1 WHERE id = ?2",
                params![serde_json::to_string(&config)?, id],
            )
            .map_err(sql)?;
        Ok(())
    })
    .await
}

/// Supprime un graphe qui ne tourne pas (ses tâches éventuelles restent dans le panneau Tâches).
#[tauri::command]
pub async fn graph_delete(root: String, id: i64, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let db = open_db(&root)?;
        let status: GraphStatus = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)?;
        if status == GraphStatus::Running {
            return Err(Error::msg("mettez le graphe en pause avant de le supprimer"));
        }
        db.execute("UPDATE graphs SET status = 'deleted' WHERE id = ?1", [id])
            .map_err(sql)?;
        Ok(())
    })
    .await
}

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
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

/// Enregistre le graphe édité : brouillon modifiable en entier ; en pause, seuls les nœuds
/// pas encore démarrés changent (les autres gardent leur contenu, seule leur position bouge).
/// Renvoie le graphe et les problèmes du plan (validation en direct).
pub fn save_graph(root: &Path, id: i64, edits: &[NodeEdit]) -> Result<Planned> {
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
                tx.execute(
                    "UPDATE graph_nodes SET position = ?1, x = ?2, y = ?3 WHERE graph_id = ?4 AND node_id = ?5",
                    params![i as i64, e.x, e.y, id, e.task.id],
                )
                .map_err(sql)?;
            }
            Some(_) => {
                tx.execute(
                    "UPDATE graph_nodes SET position = ?1, spec = ?2, model = ?3, x = ?4, y = ?5 WHERE graph_id = ?6 AND node_id = ?7",
                    params![i as i64, serde_json::to_string(&e.task)?, model, e.x, e.y, id, e.task.id],
                )
                .map_err(sql)?;
            }
            None => {
                tx.execute(
                    "INSERT INTO graph_nodes (graph_id, node_id, position, spec, model, state, x, y)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7)",
                    params![
                        id,
                        e.task.id,
                        i as i64,
                        serde_json::to_string(&e.task)?,
                        model,
                        e.x,
                        e.y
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
    let errors = validate(&plan_of(&graph));
    Ok(Planned { graph, errors })
}

fn plan_of(graph: &Graph) -> Plan {
    Plan {
        title: graph.title.clone(),
        summary: graph.summary.clone(),
        tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
    }
}

/// Graphe vide, construit à la main dans l'éditeur.
pub fn create_graph(root: &Path, title: &str, objective: &str, nodes: &[PlannedTask]) -> Result<Planned> {
    crate::tasks::repo_paths(root)?;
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
            serde_json::to_string(&GraphConfig::default())?,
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
            tasks: nodes.to_vec(),
        },
    )?;
    let graph = load_graph(&db, id)?;
    let errors = if nodes.is_empty() {
        vec![]
    } else {
        validate(&plan_of(&graph))
    };
    Ok(Planned { graph, errors })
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
#[tauri::command]
pub async fn graph_rename(root: String, id: i64, title: String, objective: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::msg("titre vide"));
        }
        let db = open_db(&root)?;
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
    })
    .await
}

#[tauri::command]
pub async fn graph_create(root: String, title: String, objective: String, app: AppHandle) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    blocking(move || create_graph(&root, &title, &objective, &[])).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, deps: &[&str]) -> PlannedTask {
        PlannedTask {
            id: id.into(),
            title: format!("Tâche {id}"),
            goal: "faire".into(),
            kind: NodeKind::Agent,
            command: None,
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec!["src/**".into()],
            locks: vec![Lock {
                pattern: "src/a.ts".into(),
                mode: LockMode::Exclusive,
            }],
            acceptance: vec![],
            checks: vec![],
            risk: Risk::Low,
        }
    }

    fn plan(tasks: Vec<PlannedTask>) -> Plan {
        Plan {
            title: "t".into(),
            summary: "s".into(),
            tasks,
        }
    }

    #[test]
    fn validates_dependencies_and_paths() {
        assert!(validate(&plan(vec![task("t1", &[]), task("t2", &["t1"])])).is_empty());
        let errs = validate(&plan(vec![task("t1", &["t9"]), task("t1", &[])]));
        assert!(errs.iter().any(|e| e.contains("inconnue « t9 »")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("en double")), "{errs:?}");
        let errs = validate(&plan(vec![task("a", &["c"]), task("b", &["a"]), task("c", &["b"])]));
        assert!(
            errs.iter().any(|e| e.contains("circulaires : a → c → b → a")),
            "{errs:?}"
        );
        let mut bad = task("t1", &[]);
        bad.paths = vec!["../secret".into(), "/etc/passwd".into()];
        bad.kind = NodeKind::Shell;
        let errs = validate(&plan(vec![bad]));
        assert_eq!(errs.len(), 3, "{errs:?}");
    }

    #[test]
    fn parses_planner_output() {
        let out = r#"{"is_error":false,"structured_output":{"title":"T","summary":"S","tasks":[
            {"id":"t1","title":"A","goal":"g","kind":"agent","depends":[],"paths":["a.ts"],
             "locks":[{"pattern":"a.ts","mode":"exclusive"}],"acceptance":["ok"],"risk":"low"}]}}"#;
        let p = parse_plan(out).unwrap();
        assert_eq!(p.tasks[0].locks[0].mode, LockMode::Exclusive);
        assert!(p.tasks[0].checks.is_empty() && p.tasks[0].command.is_none());
    }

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
        std::fs::remove_dir_all(root).unwrap();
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
        std::fs::remove_dir_all(root).unwrap();
    }
}

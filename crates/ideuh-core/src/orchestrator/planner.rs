//! Planner : Claude en lecture seule, sortie imposée par `--json-schema`, produit le plan
//! d'un graphe à partir des objectifs (ou le revoit d'après les remarques de l'utilisateur).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde::Deserialize;

use super::store::save_nodes;
use super::*;
use crate::claude_cli::{Oneshot, Tools};
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Canonicalize;
use crate::process::Cancel;
use crate::tasks::{open_db, sql};

const PLANNER_TIMEOUT: Duration = Duration::from_secs(20 * 60);

const RULES_BYTES: usize = 20_000;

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
          "kind": { "type": "string", "enum": ["agent", "shell", "human", "approval", "check", "test", "review", "explore", "notify"] },
          "repo": { "type": "string" },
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

/// Règles de découpage d'un graphe, communes au Planner et au MCP d'IDEuh (mcp.rs), selon le mode
/// de vérification du graphe.
pub(crate) fn graph_rules(verify: VerifyMode) -> String {
    let (checks, verifying, kinds) = match verify {
        VerifyMode::Final => (FINAL_CHECKS, FINAL_VERIFYING, FINAL_KINDS),
        VerifyMode::Each => (EACH_CHECKS, EACH_VERIFYING, EACH_KINDS),
    };
    format!("{RULES_HEAD}{checks}{verifying}{kinds}{RULES_TAIL}")
}

const RULES_HEAD: &str = "- Chaque tâche est réalisable par un agent seul, de bout en bout, et vérifiable ; ni trop grosse (un agent s'y perdrait) ni trop fine (chaque tâche coûte un worktree et une intégration).
- Maximise le parallélisme : une dépendance (`depends`) seulement si la tâche a réellement besoin du résultat d'une autre (elle partira de l'état intégré de ses dépendances).
- `paths` : fichiers ou motifs (`src/lib/**`) que la tâche prévoit de créer ou de modifier, relatifs à la racine du dépôt. `locks` : zones à protéger pendant la tâche, `exclusive` pour ce qu'elle modifie (deux tâches dont les verrous exclusifs se recouvrent ne tournent jamais en même temps), `shared` pour une zone qu'elle lit et que personne ne doit modifier pendant ce temps. Des fichiers partagés très demandés (package.json, fichier de routes, index d'exports) méritent un verrou exclusif.
- `goal` : consigne complète et autonome pour l'agent (contexte utile, ce qu'il faut faire, ce qu'il ne faut pas toucher). `acceptance` : critères vérifiables.
";

const FINAL_CHECKS: &str = "- `checks` : tests ciblés de la tâche (compilation, tests qui couvrent ce qu'elle touche), que l'agent lance lui-même avant de finir. Jamais la suite complète du projet.
";

const EACH_CHECKS: &str = "- `checks` : commandes de vérification propres à la tâche, seulement si elles ajoutent quelque chose aux vérifications du projet, et rapides (compilation, test ciblé).
";

const FINAL_VERIFYING: &str = "- Vérifications (mode `final`) : chaque agent code et lance ses propres tests ciblés, jamais la suite complète. Une relecture (`review`) peut suivre les dernières tâches de code, en parallèle de la relecture de sécurité. Une seule vérification finale avec toute la suite passe ensuite : IDEuh l'ajoute lui-même à la fin, ne la planifie pas. Aucune vérification intermédiaire (ni nœud `test`, ni nœud `check`), quelle que soit la taille du graphe.
- Relecture de sécurité : si le travail touche à des accès, des données personnelles, du réseau, des fichiers reçus ou des commandes, propose-la à l'utilisateur (option `securityReview`, activée seulement sur son accord). Ne l'ajoute pas toi-même.
";

const EACH_VERIFYING: &str = "- Tests lourds (dotnet test, cargo test, suites d'intégration ou end-to-end…) : dans des nœuds `test` (`checks` : les commandes, sinon `command`, sinon les vérifications du projet), placés après les tâches qu'ils couvrent. IDEuh les lance un par un sur l'état intégré, jamais en parallèle : plusieurs nœuds `test` peuvent se suivre (une suite par nœud) sans saturer la machine.
";

const FINAL_KINDS: &str = "- `kind` : `agent` en général (un agent qui modifie le code) ; et au besoin : `explore` pour une exploration en lecture seule dont le rapport est transmis aux tâches qui en dépendent (`goal` : la question) ; `shell` pour une commande déterministe (champ `command`) ; `approval` quand l'utilisateur doit valider les changements avant la suite ; `human` pour une action que seul l'utilisateur peut faire (identifiants, choix produit) ; `notify` pour le prévenir à une étape (`goal` : le message). N'en ajoute que s'ils servent vraiment.
";

const EACH_KINDS: &str = "- `kind` : `agent` en général (un agent qui modifie le code) ; et au besoin : `explore` pour une exploration en lecture seule dont le rapport est transmis aux tâches qui en dépendent (`goal` : la question) ; `shell` pour une commande déterministe (champ `command`) ; `check` pour un jalon de vérification sur l'état intégré (`checks` : les commandes, sinon celles du projet) ; `test` pour une suite de tests lourde ; `review` pour une relecture globale du travail intégré (`goal` : ce qu'il faut regarder) ; `approval` quand l'utilisateur doit valider les changements avant la suite ; `human` pour une action que seul l'utilisateur peut faire (identifiants, choix produit) ; `notify` pour le prévenir à une étape (`goal` : le message). N'en ajoute que s'ils servent vraiment.
";

const RULES_TAIL: &str = "- Hors du dépôt : les agents et la relecture ne travaillent que sur les fichiers du dépôt. Une étape qui se fait ailleurs (note ou roadmap dans un outil de notes, ticket, déploiement, réglage d'un service, compte) est un nœud `human` (`goal` : ce que l'utilisateur doit faire), jamais une partie de la consigne d'un agent. Si l'utilisateur veut un document que des agents rédigent, fais-le écrire dans le dépôt (par exemple `docs/`), qu'il recopiera ensuite.
- `risk` : `high` si la tâche touche des zones sensibles ou mal couvertes par les tests.
- Identifiants courts (`t1`, `t2`…). Titres et consignes dans la langue des objectifs.";

/// Vérifications activées d'un dépôt, une par ligne.
fn gates_of(dir: &Path) -> String {
    crate::gates::load(dir)
        .map(|c| {
            c.gates
                .iter()
                .filter(|g| g.enabled)
                .map(|g| format!("- {} : `{}`", g.name, g.command))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Section des dépôts d'un projet qui n'en est pas un seul (plusieurs dépôts dans ses
/// sous-dossiers) : chaque tâche doit dire le sien. Vide pour un projet à un seul dépôt racine.
pub(crate) fn repos_section(root: &Path) -> String {
    let repos = crate::repos::discover(root);
    if repos.len() < 2 && repos.iter().all(|r| r.id.is_empty()) {
        return String::new();
    }
    let list = repos
        .iter()
        .map(|r| {
            let name = if r.id.is_empty() {
                "\"\" (racine du projet)".to_string()
            } else {
                format!("`{}`", r.id)
            };
            match &r.branch {
                Some(b) => format!("- {name}, branche {b}"),
                None => format!("- {name}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "\n## Dépôts du projet\nLe projet contient plusieurs dépôts Git. Chaque tâche (sauf `human`, \
`approval` et `notify`) travaille dans un seul dépôt, donné par `repo` (l'un de ceux-ci) ; ses \
`paths` et `locks` sont relatifs à ce dépôt, et ses vérifications sont celles du dépôt. Un \
changement qui touche deux dépôts se découpe en une tâche par dépôt, reliées par `depends` si \
l'une a besoin de l'autre (par exemple l'API avant le front). Chaque dépôt a son propre run \
d'intégration.\n{list}\n"
    )
}

fn planner_prompt(
    root: &Path,
    objective: &str,
    max_tasks: u32,
    verify: VerifyMode,
    previous: Option<(&Plan, &str)>,
) -> String {
    let repos = crate::repos::discover(root);
    let gates = if repos.len() > 1 || repos.iter().any(|r| !r.id.is_empty()) {
        repos
            .iter()
            .map(|r| (r, gates_of(&crate::tasks::repo_dir(root, &r.id))))
            .filter(|(_, g)| !g.is_empty())
            .map(|(r, g)| {
                let name = if r.id.is_empty() { "racine" } else { r.id.as_str() };
                format!("### Dépôt {name}\n{g}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        gates_of(root)
    };
    let graph = graph_rules(verify);
    let mut p = format!(
        "Tu es le Planner d'IDEuh. Tu découpes des objectifs en un graphe de tâches exécutées par \
des agents Claude en parallèle, chacun dans sa propre branche Git et son propre worktree ; les \
tâches terminées sont fusionnées une à une dans une branche d'intégration, puis vérifiées. Explore \
le dépôt (dossier courant) en lecture seule (Read, Grep, Glob) avant de planifier.

Règles du découpage :
- Au plus {max_tasks} tâches.
{graph}
## Objectifs
{objective}
"
    );
    p += &repos_section(root);
    if !gates.is_empty() {
        let when = match verify {
            VerifyMode::Final => "lancées dans la vérification finale",
            VerifyMode::Each => "lancées après chaque tâche",
        };
        p += &format!("\n## Vérifications automatiques du projet ({when})\n{gates}\n");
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

/// Planifications en cours, de leur demande à l'enregistrement du graphe.
static PLANNING: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());

/// Entre deux demandes d'arrêt : un processus tout juste lancé peut manquer la première.
const STOP_POLL: Duration = Duration::from_millis(50);

struct Job {
    root: PathBuf,
    cancel: Cancel,
    stopped: AtomicBool,
}

/// Planification annoncée ; elle ne l'est plus une fois ceci détruit.
struct Planning(Arc<Job>);

/// Forme résolue d'une racine, commune au démarrage, à l'annulation, à [`is_planning`] et à
/// [`stop_planning`] : une racine à lien symbolique ou à barre finale désigne le même projet.
/// Un seul accès disque par appel, à l'entrée ; les boucles travaillent sur cette forme.
fn resolved(root: &Path) -> PathBuf {
    root.canonical().unwrap_or_else(|_| root.components().collect())
}

impl Planning {
    fn start(root: &Path) -> Self {
        let job = Arc::new(Job {
            root: resolved(root),
            cancel: Cancel::new(),
            stopped: AtomicBool::new(false),
        });
        jobs().push(job.clone());
        Self(job)
    }

    /// Échoue si l'arrêt a été demandé, même avant le lancement du Planner.
    fn check(&self) -> Result<()> {
        if self.0.stopped.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

impl Drop for Planning {
    fn drop(&mut self) {
        jobs().retain(|job| !Arc::ptr_eq(job, &self.0));
    }
}

/// Test : le Planner travaille pour ce projet tant que le garde vit.
#[cfg(test)]
pub(crate) fn test_planning(root: &Path) -> impl Drop + use<> {
    Planning::start(root)
}

fn jobs() -> MutexGuard<'static, Vec<Arc<Job>>> {
    PLANNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Le Planner travaille pour ce projet.
pub fn is_planning(root: &Path) -> bool {
    running_under(&resolved(root))
}

/// [`is_planning`] pour une racine déjà résolue : sans accès disque.
fn running_under(root: &Path) -> bool {
    jobs().iter().any(|job| job.root == root)
}

/// Demande l'arrêt du Planner de ce projet, sans l'attendre. Sans contrôle d'accès : le projet peut
/// déjà avoir quitté les onglets.
pub fn cancel_planning(root: &Path) {
    cancel_under(&resolved(root));
}

/// [`cancel_planning`] pour une racine déjà résolue : sans accès disque.
fn cancel_under(root: &Path) {
    for job in jobs().iter().filter(|job| job.root == root) {
        job.stopped.store(true, Ordering::SeqCst);
        job.cancel.cancel();
    }
}

/// Arrête le Planner de ce projet et attend sa fin, `patience` au plus ; faux s'il tourne encore.
/// Bloquant, et sans contrôle d'accès comme [`cancel_planning`].
pub fn stop_planning(root: &Path, patience: Duration) -> bool {
    let deadline = Instant::now() + patience;
    let root = resolved(root);
    while running_under(&root) {
        if Instant::now() >= deadline {
            return false;
        }
        cancel_under(&root);
        std::thread::sleep(STOP_POLL);
    }
    true
}

/// `graph` : graphe replanifié (sinon l'appel lui sera rattaché à sa création).
fn run_planner(
    root: &Path,
    settings: &crate::settings::Settings,
    engine: AssistantId,
    model: &str,
    prompt: &str,
    graph: Option<i64>,
    planning: &Planning,
) -> Result<Plan> {
    let mut turn = crate::turns::Turn::of_model(model);
    turn.graph = graph;
    planning.check()?;
    let call = Oneshot {
        what: "Planner",
        engine,
        effort: "",
        model,
        tools: Tools::ReadOnly,
        schema: Some(PLAN_SCHEMA),
        timeout: PLANNER_TIMEOUT,
        cancel: Some(&planning.0.cancel),
        record: Some((root, crate::turns::TurnKind::Planner, turn)),
    };
    let out = engine.assistant().oneshot(&call, settings, root, prompt)?;
    // Arrêté trop tard pour l'interrompre : son plan n'est plus attendu.
    planning.check()?;
    parse_plan(&out)
}

// ---------------------------------------------------------------------------
// Graphes enregistrés
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub objective: String,
    pub planner_model: Option<String>,
    /// Assistant du Planner (sinon celui des préférences).
    #[serde(default)]
    pub planner_executor: Option<AssistantId>,
    /// Exécuteur des agents du graphe (sinon celui des préférences).
    #[serde(default)]
    pub executor: Option<AssistantId>,
    pub max_tasks: Option<u32>,
}

fn plan(root: &Path, req: &PlanRequest, settings: &crate::settings::Settings, planning: &Planning) -> Result<Planned> {
    let _lease = crate::lease::ensure(root)?;
    let objective = req.objective.trim();
    if objective.is_empty() {
        return Err(Error::msg("objectifs vides"));
    }
    let repos = crate::repos::require(root)?;
    let mut config = GraphConfig::defaults();
    if let Some(m) = req.planner_model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        config.planner_model = m.to_string();
    }
    if let Some(e) = req.planner_executor {
        config.planner_executor = e;
    }
    if let Some(e) = req.executor {
        config.executor = e;
    }
    let max = req.max_tasks.unwrap_or(8).clamp(1, 30);
    let mut plan = run_planner(
        root,
        settings,
        config.planner_executor,
        &config.planner_model,
        &planner_prompt(root, objective, max, config.verify, None),
        None,
        planning,
    )?;
    default_repo(&mut plan.tasks, &repos);
    let errors = validate(&plan, root, &repos);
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
    // L'appel au Planner (une seule planification à la fois par projet) revient au graphe créé.
    db.execute(
        "UPDATE turns SET graph_id = ?1 WHERE id = (SELECT MAX(id) FROM turns WHERE kind = 'planner' AND graph_id IS NULL)",
        [id],
    )
    .map_err(sql)?;
    Ok(Planned {
        graph: load_graph(&db, id)?,
        errors,
        warnings: vec![],
    })
}

/// Nouvelle planification d'un brouillon, à partir du plan actuel et des remarques.
fn replan(
    root: &Path,
    id: i64,
    feedback: &str,
    settings: &crate::settings::Settings,
    planning: &Planning,
) -> Result<Planned> {
    let _lease = crate::lease::ensure(root)?;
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
    let prompt = planner_prompt(
        root,
        &graph.objective,
        max,
        graph.config.verify,
        Some((&current, feedback.trim())),
    );
    let mut plan = run_planner(
        root,
        settings,
        graph.config.planner_executor,
        &graph.config.planner_model,
        &prompt,
        Some(id),
        planning,
    )?;
    let repos = crate::repos::ids(root);
    default_repo(&mut plan.tasks, &repos);
    let errors = validate(&plan, root, &repos);
    db.execute(
        "UPDATE graphs SET title = ?1, summary = ?2 WHERE id = ?3",
        params![plan.title, plan.summary, id],
    )
    .map_err(sql)?;
    save_nodes(&db, id, &plan)?;
    Ok(Planned {
        graph: load_graph(&db, id)?,
        errors,
        warnings: vec![],
    })
}

/// Planifie un nouveau graphe. Le travail compte ([`is_planning`]) et s'arrête ([`stop_planning`])
/// dès cet appel, avant même que l'attente ne commence.
pub fn graph_plan(
    core: &Core,
    root: &str,
    request: PlanRequest,
) -> impl Future<Output = Result<Planned>> + Send + use<> {
    let planning = Planning::start(Path::new(root));
    let (core, root) = (core.clone(), root.to_string());
    async move {
        let root = guard::check(&core, &root)?;
        let settings = core.settings.get();
        blocking(move || plan(&root, &request, &settings, &planning)).await
    }
}

/// Fait revoir un brouillon ; annoncé dès l'appel, comme [`graph_plan`].
pub fn graph_replan(
    core: &Core,
    root: &str,
    id: i64,
    feedback: String,
) -> impl Future<Output = Result<Planned>> + Send + use<> {
    let planning = Planning::start(Path::new(root));
    let (core, root) = (core.clone(), root.to_string());
    async move {
        let root = guard::check(&core, &root)?;
        let settings = core.settings.get();
        blocking(move || replan(&root, id, &feedback, &settings, &planning)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn final_rules_plan_no_intermediate_checks() {
        let (final_, each) = (graph_rules(VerifyMode::Final), graph_rules(VerifyMode::Each));
        assert!(final_.contains("Aucune vérification intermédiaire"));
        assert!(final_.contains("jamais la suite complète"));
        assert!(!final_.contains("placés après les tâches qu'ils couvrent"));
        assert!(each.contains("placés après les tâches qu'ils couvrent"));
        assert!(!each.contains("Aucune vérification intermédiaire"));
    }

    #[test]
    fn a_planning_counts_until_it_ends_and_can_be_stopped_at_any_time() {
        let root = std::env::temp_dir().join(format!("ideuh-planner-{}", uuid::Uuid::new_v4()));
        assert!(!is_planning(&root) && stop_planning(&root, Duration::ZERO));

        let planning = Planning::start(&root);
        assert!(is_planning(&root));
        assert!(planning.check().is_ok());
        assert!(!stop_planning(&root, STOP_POLL), "encore en cours");
        // Demandé avant le lancement du Planner : gardé.
        assert!(planning.check().is_err_and(|e| e.is_cancelled()));
        // Une autre planification n'est pas concernée par la fin de celle-ci.
        let other = Planning::start(&root);
        drop(planning);
        assert!(is_planning(&root) && other.check().is_ok());

        let stopping = std::thread::spawn({
            let root = root.clone();
            move || stop_planning(&root, Duration::from_secs(20))
        });
        while other.check().is_ok() {
            std::thread::sleep(STOP_POLL);
        }
        drop(other);
        assert!(stopping.join().unwrap());
        assert!(!is_planning(&root));
    }

    #[test]
    fn a_planning_is_found_under_any_spelling_of_its_root() {
        let tmp = std::env::temp_dir().join(format!("ideuh-planner-root-{}", uuid::Uuid::new_v4()));
        let real = tmp.join("projet");
        std::fs::create_dir_all(&real).unwrap();
        let real = real.canonical().unwrap();
        let slashed = PathBuf::from(format!("{}/", real.display()));
        // Démarré avec une barre finale : la forme résolue est celle que voient les autres appels.
        let planning = Planning::start(&slashed);
        assert!(is_planning(&real) && is_planning(&slashed));
        assert!(!stop_planning(&real, STOP_POLL), "encore en cours");
        drop(planning);
        assert!(!is_planning(&real));

        #[cfg(unix)]
        {
            let link = tmp.join("lien");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let planning = Planning::start(&link.join(""));
            assert!(is_planning(&real) && is_planning(&link));
            // L'annulation par la racine réelle atteint le Planner démarré par le lien.
            cancel_planning(&real);
            assert!(planning.check().is_err_and(|e| e.is_cancelled()));
            drop(planning);
            assert!(!is_planning(&real));
        }
        crate::test_util::remove_dir(tmp);
    }

    /// Planner sous Codex (réseau, compte) : `cargo test planner_codex_live -- --ignored`.
    #[test]
    #[ignore]
    fn planner_codex_live() {
        let out = crate::codex_cli::oneshot(
            &crate::settings::Settings::default(),
            None,
            "Planner",
            None,
            "",
            Some(PLAN_SCHEMA),
            Duration::from_secs(300),
            None,
            &std::env::temp_dir(),
            "Planifie en deux tâches agent : écrire README.md puis CHANGELOG.md (la seconde dépend de la première). Ne lis aucun fichier.",
        )
        .unwrap();
        let mut plan = parse_plan(&out).unwrap();
        default_repo(&mut plan.tasks, &[String::new()]);
        assert_eq!(plan.tasks.len(), 2, "{plan:?}");
        assert!(
            validate(&plan, Path::new("/projet"), &[String::new()]).is_empty(),
            "{plan:?}"
        );
    }
}

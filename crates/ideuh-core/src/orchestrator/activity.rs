//! Ce qui travaille encore dans les projets, pour refuser une fermeture : graphes en cours,
//! vérifications, file d'intégration, fusion d'un run et planification. Les terminaux n'en sont pas : ils
//! appartiennent aux onglets (`tabs::busy`).
//!
//! Fonctions bloquantes (verrous et bases des projets) : jamais sur le fil principal.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::core::Core;
use crate::error::{Result, blocking};
use crate::graph_model::tab_status::{GraphTabState, graph_tab_state};
use crate::orchestrator::{GraphStatus, NodeState, planner};
use crate::tasks::{open_db, sql};
use crate::{guard, integration, scheduler};

/// Graphe qui tourne dans cette instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningGraph {
    pub id: i64,
    pub title: String,
}

/// Travail en cours d'un projet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectActivity {
    pub root: PathBuf,
    pub graphs: Vec<RunningGraph>,
    /// Titres des tâches dont une vérification tourne.
    pub verifications: Vec<String>,
    /// La file d'intégration est en cours de traitement, ou le run en cours de vérification.
    pub integration: bool,
    /// Un run est en cours de fusion.
    pub merge: bool,
    /// Le Planner prépare ou revoit un graphe.
    pub planning: bool,
}

impl ProjectActivity {
    pub fn is_idle(&self) -> bool {
        self.graphs.is_empty() && self.verifications.is_empty() && !self.integration && !self.merge && !self.planning
    }
}

/// Tâches du projet dont une vérification tourne.
fn verifications(root: &Path) -> Vec<String> {
    verifying(root, "")
}

/// La vérification d'une tâche tourne sans qu'un nœud de graphe la mène : aucun graphe ne la
/// reprendra si elle est coupée.
pub(crate) fn verifies_outside_graphs(root: &Path) -> bool {
    let active = NodeState::ACTIVE
        .map(|state| format!("'{}'", state.as_str()))
        .join(", ");
    let outside =
        format!("WHERE id NOT IN (SELECT task_id FROM graph_nodes WHERE task_id IS NOT NULL AND state IN ({active}))");
    !verifying(root, &outside).is_empty()
}

/// Titres des tâches retenues par `filter` (SQL) dont une vérification tourne.
fn verifying(root: &Path, filter: &str) -> Vec<String> {
    // Sans base, rien à vérifier : n'en crée pas une dans un projet qui n'en a pas.
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return vec![];
    }
    let tasks = || -> Result<Vec<(String, String)>> {
        let db = open_db(root)?;
        let mut query = db
            .prepare(&format!("SELECT id, title FROM tasks {filter} ORDER BY created_at"))
            .map_err(sql)?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    };
    tasks()
        .unwrap_or_default()
        .into_iter()
        .filter(|(id, _)| crate::tasks::verify::is_running(std::slice::from_ref(id)))
        .map(|(_, title)| title)
        .collect()
}

/// Un graphe du projet attend une décision, pour un onglet que rien n'a encore ouvert. La base est
/// seulement lue : ni reprise des graphes interrompus, ni Git, ni création, ni migration. Sans base,
/// ou avec celle d'une autre version d'IDEuh qui ne se lit pas, rien n'est signalé.
pub async fn awaits_decision(core: &Core, root: &str) -> Result<bool> {
    let root = guard::check(core, root)?;
    blocking(move || decision_pending(&root)).await
}

fn decision_pending(root: &Path) -> Result<bool> {
    let path = root.join(crate::tasks::STATE_DIR).join("ideuh.db");
    if !path.is_file() {
        return Ok(false);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    db.execute_batch("PRAGMA busy_timeout = 5000;").map_err(sql)?;
    let version: usize = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(sql)?;
    match read_decision(&db) {
        Err(_) if version != crate::tasks::schema() => Ok(false),
        read => read.map_err(sql),
    }
}

/// Même règle que l'indicateur d'un projet affiché, qui ne connaît que les nœuds dont la tâche
/// existe encore.
fn read_decision(db: &Connection) -> rusqlite::Result<bool> {
    let mut nodes = db.prepare(
        "SELECT g.status, n.state FROM graph_nodes n
         JOIN graphs g ON g.id = n.graph_id
         JOIN tasks t ON t.id = n.task_id
         WHERE g.status != 'deleted' AND t.removed_at IS NULL",
    )?;
    let mut rows = nodes.query([])?;
    while let Some(row) = rows.next()? {
        if graph_tab_state(Some(row.get(0)?), &[row.get(1)?]) == GraphTabState::Decision {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Travail en cours du projet `root`.
pub fn of_project(root: &Path) -> ProjectActivity {
    ProjectActivity {
        root: root.to_path_buf(),
        graphs: scheduler::running_graph_list(root)
            .into_iter()
            .map(|(id, title)| RunningGraph { id, title })
            .collect(),
        verifications: verifications(root),
        integration: integration::is_processing(root) || integration::verifying_roots().iter().any(|r| r == root),
        merge: integration::merging_roots().iter().any(|r| r == root),
        planning: planner::is_planning(root),
    }
}

/// Les projets où quelque chose tourne : ceux des onglets, quel que soit l'onglet actif, puis
/// ceux qui travaillent encore sans onglet (onglet fermé de force). Le Planner n'y est jamais : il
/// s'arrête avec son onglet.
pub fn running(core: &Core) -> Vec<ProjectActivity> {
    let mut roots = crate::tabs::roots(core);
    let background = [
        scheduler::active_roots(),
        integration::processing_roots(),
        integration::merging_roots(),
        integration::verifying_roots(),
    ];
    for root in background.into_iter().flatten() {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
        .iter()
        .map(|root| of_project(root))
        .filter(|project| !project.is_idle())
        .collect()
}

/// [`running`] sans les graphes qui n'attendent que l'utilisateur : ce qui finira ou avancera sans
/// lui, une pause de quota comprise.
pub(crate) fn working(core: &Core) -> Vec<ProjectActivity> {
    let mut projects = running(core);
    for project in &mut projects {
        let root = &project.root;
        project.graphs.retain(|graph| scheduler::advances_alone(root, graph.id));
    }
    projects.retain(|project| !project.is_idle());
    projects
}

/// Met en pause les graphes de `projects` qui ne sont pas encore dans `asked`. La pause est
/// effective quand ces graphes ne sont plus cités par [`of_project`] : l'appelant le vérifie.
/// L'intégration, la fusion et la planification ne se mettent pas en pause, elles se terminent
/// d'elles-mêmes.
///
/// Un échec n'empêche pas de demander la pause des autres graphes ; le premier est rendu.
pub fn pause_graphs(core: &Core, projects: &[ProjectActivity], asked: &mut HashSet<(PathBuf, i64)>) -> Result<()> {
    let mut failed = Ok(());
    for project in projects {
        for graph in &project.graphs {
            if !asked.insert((project.root.clone(), graph.id)) {
                continue;
            }
            let paused = pause(&project.root, graph.id);
            scheduler::emit_changed(core, &project.root, graph.id);
            failed = failed.and(paused);
        }
    }
    failed
}

/// Pause d'un graphe en cours ou déjà en pause (quota) ; un graphe qui vient de se terminer
/// garde son état.
fn pause(root: &Path, id: i64) -> Result<()> {
    let status: Option<GraphStatus> = open_db(root)?
        .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .map_err(sql)?;
    if matches!(status, Some(GraphStatus::Running | GraphStatus::Paused)) {
        scheduler::pause(root, id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testing::core_in;
    use crate::platform::Canonicalize;

    /// Dossier temporaire d'un test, retiré à la fin.
    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("ideuh-activity-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            crate::test_util::remove_dir(std::mem::take(&mut self.0));
        }
    }

    fn project(base: &Path, name: &str) -> PathBuf {
        let root = base.join(name);
        std::fs::create_dir_all(&root).unwrap();
        root.canonical().unwrap()
    }

    fn open_tab(core: &Core, root: &Path) {
        crate::tabs::open_folder(core, Some(root)).unwrap();
    }

    /// Les registres sont communs au processus : seuls les projets du test comptent.
    fn running_under(core: &Core, base: &Path) -> Vec<ProjectActivity> {
        let base = base.canonical().unwrap();
        let mut found = running(core);
        found.retain(|p| p.root.starts_with(&base));
        found
    }

    #[test]
    fn a_graph_running_in_a_hidden_tab_is_reported() {
        let base = Temp::new();
        let (core, _) = core_in(base.path());
        let (busy, shown) = (project(base.path(), "occupe"), project(base.path(), "affiche"));
        open_tab(&core, &busy);
        open_tab(&core, &shown);
        assert_eq!(running_under(&core, base.path()), []);

        let guard = scheduler::test_running(&busy);
        let found = running_under(&core, base.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].root, busy);
        assert_eq!(found[0].graphs[0].id, scheduler::TEST_GRAPH);
        assert!(of_project(&shown).is_idle());
        // Demander ce qui tourne ne crée rien dans un projet sans base.
        assert!(!shown.join(crate::tasks::STATE_DIR).exists());
        drop(guard);
        assert_eq!(running_under(&core, base.path()), []);
    }

    #[test]
    fn a_project_without_a_tab_and_a_merge_are_reported() {
        let base = Temp::new();
        let (core, _) = core_in(base.path());
        let (closed, merged) = (project(base.path(), "ferme"), project(base.path(), "fusion"));
        open_tab(&core, &merged);
        let _graph = scheduler::test_running(&closed);
        let merging = integration::Merging::start(&merged);
        let found = running(&core);
        let of = |root: &Path| found.iter().find(|p| p.root == root).cloned();
        assert!(of(&merged).unwrap().merge);
        assert_eq!(of(&closed).unwrap().graphs.len(), 1);
        drop(merging);
        assert!(of_project(&merged).is_idle());
    }

    #[test]
    fn a_task_verification_is_reported_by_its_title() {
        let base = Temp::new();
        let root = project(base.path(), "p");
        let id = uuid::Uuid::new_v4().to_string();
        open_db(&root)
            .unwrap()
            .execute(
                "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
                 VALUES (?1, 's', 'Tâche', '', '', 'auto', '', 0)",
                [&id],
            )
            .unwrap();
        assert!(of_project(&root).is_idle());
        let registration = crate::tasks::verify::Registration::with(&id, crate::process::Cancel::new());
        assert_eq!(of_project(&root).verifications, ["Tâche"]);
        drop(registration);
        assert!(of_project(&root).is_idle());
    }

    /// Projet dont un graphe « en cours », sans exécution ici, a deux nœuds : l'un tourne, l'autre
    /// est bloqué.
    fn blocked_project(base: &Path) -> PathBuf {
        let root = project(base, "restaure");
        open_db(&root)
            .unwrap()
            .execute_batch(
                "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
                 VALUES (1, 'G', '', '', 'running', '{}', 0);
                 INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
                 VALUES ('a', 'a', 'A', '', '', 'auto', '', 0), ('b', 'b', 'B', '', '', 'auto', '', 0);
                 INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
                 VALUES (1, 'a', 0, '{}', 'running', 'a'), (1, 'b', 1, '{}', 'blocked', 'b');",
            )
            .unwrap();
        root
    }

    fn asks(core: &Core, root: &Path) -> bool {
        let root = root.to_str().unwrap();
        crate::core::executor::block_on(awaits_decision(core, root)).unwrap()
    }

    #[test]
    fn looking_for_a_decision_leaves_the_graph_running() {
        let base = Temp::new();
        let (core, _) = core_in(base.path());
        let root = blocked_project(base.path());
        open_tab(&core, &root);
        assert!(asks(&core, &root));

        let db = open_db(&root).unwrap();
        let read = |query: &str| -> String { db.query_row(query, [], |r| r.get(0)).unwrap() };
        assert_eq!(read("SELECT status FROM graphs"), "running");
        assert_eq!(read("SELECT state FROM graph_nodes WHERE node_id = 'a'"), "running");

        // Plus rien à décider : tâche supprimée, graphe annulé ou supprimé, nœud reparti.
        for (change, back) in [
            ("UPDATE tasks SET removed_at = 1", "UPDATE tasks SET removed_at = NULL"),
            (
                "UPDATE graphs SET status = 'cancelled'",
                "UPDATE graphs SET status = 'paused'",
            ),
            (
                "UPDATE graphs SET status = 'deleted'",
                "UPDATE graphs SET status = 'done'",
            ),
        ] {
            db.execute(change, []).unwrap();
            assert!(!asks(&core, &root), "{change}");
            db.execute(back, []).unwrap();
            assert!(asks(&core, &root), "{back}");
        }
        db.execute("UPDATE graph_nodes SET state = 'running'", []).unwrap();
        assert!(!asks(&core, &root));
    }

    #[test]
    fn looking_for_a_decision_neither_creates_nor_migrates_a_base() {
        let base = Temp::new();
        let (core, _) = core_in(base.path());
        let root = project(base.path(), "vierge");
        open_tab(&core, &root);
        assert!(!asks(&core, &root));
        assert!(!root.join(crate::tasks::STATE_DIR).exists());

        for version in [1, crate::tasks::schema() + 1] {
            let root = project(base.path(), &format!("v{version}"));
            open_tab(&core, &root);
            let path = crate::tasks::ensure_state_dir(&root).unwrap().join("ideuh.db");
            let db = Connection::open(&path).unwrap();
            db.execute_batch(&format!("CREATE TABLE autre (id); PRAGMA user_version = {version}"))
                .unwrap();
            drop(db);
            let before = std::fs::read(&path).unwrap();
            assert!(!asks(&core, &root));
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn pausing_stops_the_running_graphs_once() {
        let base = Temp::new();
        let (core, _) = core_in(base.path());
        let root = project(base.path(), "p");
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (?1, 'Migration', '', '', 'running', '{}', 0)",
            [scheduler::TEST_GRAPH],
        )
        .unwrap();
        let status = || -> GraphStatus { db.query_row("SELECT status FROM graphs", [], |r| r.get(0)).unwrap() };
        let _graph = scheduler::test_running(&root);
        let found = [of_project(&root)];
        assert_eq!(found[0].graphs[0].title, "Migration");

        let mut asked = HashSet::new();
        pause_graphs(&core, &found, &mut asked).unwrap();
        assert_eq!(status(), GraphStatus::Paused);
        assert_eq!(asked.len(), 1);
        // Un graphe terminé entre-temps n'est pas remis en pause.
        db.execute("UPDATE graphs SET status = 'done'", []).unwrap();
        pause_graphs(&core, &found, &mut HashSet::new()).unwrap();
        assert_eq!(status(), GraphStatus::Done);
    }
}

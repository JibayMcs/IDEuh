//! Prise en main de l'agent d'un nœud par l'utilisateur : son tour est arrêté, puis sa session
//! s'ouvre dans un terminal. Quand elle se ferme, le nœud reprend (vérifications puis intégration
//! de ce qui a été fait).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};

use super::NodeState;
use crate::core::{Core, ProjectEvent, executor};
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::hooks::HookEvent;
use crate::scheduler::{self, NodeAction};
use crate::tasks::{open_db, sql};

/// Attente de l'arrêt du tour : la session ne s'ouvre qu'une fois libre.
const STOP_WAIT: Duration = Duration::from_secs(15);
const STOP_POLL: Duration = Duration::from_millis(500);

/// Nœud dont l'utilisateur a pris la main.
struct Taken {
    root: PathBuf,
    graph: i64,
    node: String,
}

/// Sessions reprises en main, dans [`Core`] : à leur fermeture, le nœud reprend.
#[derive(Clone, Default)]
pub struct Takeovers(Arc<Mutex<HashMap<String, Taken>>>);

impl Takeovers {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Taken>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Prend la main sur l'agent d'un nœud ; rend la session à ouvrir.
pub async fn graph_node_takeover(core: &Core, root: &str, id: i64, node: String) -> Result<String> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || take(&core, &root, id, node, STOP_WAIT)).await
}

fn take(core: &Core, root: &Path, id: i64, node: String, wait: Duration) -> Result<String> {
    let session = session_of(root, id, &node)?;
    scheduler::take_over(root, id, &node)?;
    scheduler::emit_changed(core, root, id);
    // Inscrite avant l'attente : une fermeture de session pendant l'attente relance le nœud.
    core.takeovers.lock().insert(
        session.clone(),
        Taken {
            root: root.to_path_buf(),
            graph: id,
            node: node.clone(),
        },
    );
    if let Err(e) = wait_stop(root, id, &node, wait) {
        core.takeovers.lock().remove(&session);
        return Err(e);
    }
    scheduler::emit_changed(core, root, id);
    Ok(session)
}

/// Attend l'arrêt du tour du nœud, au plus `wait`.
fn wait_stop(root: &Path, id: i64, node: &str, wait: Duration) -> Result<()> {
    let deadline = Instant::now() + wait;
    while is_active(root, id, node)? && Instant::now() < deadline {
        std::thread::sleep(STOP_POLL.min(wait));
    }
    Ok(())
}

/// Session de l'agent d'un nœud.
fn session_of(root: &Path, id: i64, node: &str) -> Result<String> {
    open_db(root)?
        .query_row(
            "SELECT t.session_id FROM graph_nodes n JOIN tasks t ON t.id = n.task_id
             WHERE n.graph_id = ?1 AND n.node_id = ?2",
            params![id, node],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| Error::msg(format!("le nœud « {node} » n'a pas de session à reprendre")))
}

fn is_active(root: &Path, id: i64, node: &str) -> Result<bool> {
    let state: Option<NodeState> = open_db(root)?
        .query_row(
            "SELECT state FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
            params![id, node],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ok(state.is_some_and(NodeState::is_active))
}

/// Événement d'une session : la fermeture d'une session reprise en main relance son nœud, en
/// arrière-plan.
pub(crate) fn on_hook(core: &Core, event: &HookEvent) {
    if event.event != "SessionEnd" {
        return;
    }
    let Some(taken) = core.takeovers.lock().remove(&event.session_id) else {
        return;
    };
    let core = core.clone();
    executor::spawn_blocking(move || give_back(&core, &taken));
}

fn give_back(core: &Core, taken: &Taken) {
    let Taken { root, graph, node } = taken;
    // Projet fermé, et sa session avec : le nœud attend une décision de l'utilisateur.
    if !crate::tabs::roots(core).contains(root) {
        return;
    }
    let error = scheduler::node_action(root, *graph, node, NodeAction::Retry)
        .err()
        .map(|e| e.to_string());
    let event = ProjectEvent::GraphTakenBack {
        graph_id: *graph,
        node_id: node.clone(),
        error,
    };
    crate::tabs::emit_project(core, root, event);
    scheduler::emit_changed(core, root, *graph);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::CoreEvent;
    use crate::core::testing::{Recorder, core_in};
    use crate::platform::Canonicalize;

    const SESSION: &str = "session-a";

    /// Projet ouvert dans un onglet, avec un graphe en cours : l'agent du nœud `a` travaille, le
    /// nœud `h` n'a pas de session.
    fn project() -> (PathBuf, i64, Core, Arc<Recorder>) {
        let base = std::env::temp_dir().join(format!("ideuh-takeover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("projet")).unwrap();
        let root = base.join("projet").canonical().unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = crate::orchestrator::create_graph(&root, "g", "", &[]).unwrap().graph.id;
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'running' WHERE id = ?1", [id])
            .unwrap();
        db.execute(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
             VALUES ('t', 't', 'T', '', '', 'auto', ?1, 0)",
            [SESSION],
        )
        .unwrap();
        for (node, state, task) in [("a", "running", Some("t")), ("h", "blocked", None)] {
            let spec = serde_json::json!({ "id": node, "title": node, "goal": "g", "kind": "agent", "risk": "low" });
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id) VALUES (?1, ?2, 0, ?3, ?4, ?5)",
                params![id, node, spec.to_string(), state, task],
            )
            .unwrap();
        }
        let (core, recorder) = core_in(&base);
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        (root, id, core, recorder)
    }

    fn state(root: &Path, id: i64) -> String {
        open_db(root)
            .unwrap()
            .query_row(
                "SELECT state FROM graph_nodes WHERE graph_id = ?1 AND node_id = 'a'",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn block(root: &Path, id: i64) {
        open_db(root)
            .unwrap()
            .execute(
                "UPDATE graph_nodes SET state = 'blocked' WHERE graph_id = ?1 AND node_id = 'a'",
                [id],
            )
            .unwrap();
    }

    fn end(session: &str, event: &str) -> HookEvent {
        HookEvent {
            session_id: session.into(),
            event: event.into(),
            message: None,
            notification_type: None,
        }
    }

    /// Prochaine reprise annoncée à l'interface : son erreur éventuelle.
    fn taken_back(recorder: &Recorder) -> Option<Option<String>> {
        for _ in 0..500 {
            for e in recorder.take_events() {
                if let CoreEvent::Project {
                    event: ProjectEvent::GraphTakenBack { error, .. },
                    ..
                } = e
                {
                    return Some(error);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn the_node_resumes_when_the_session_closes() {
        let (root, id, core, recorder) = project();
        // Le tour s'arrête pendant l'attente : la session n'est rendue qu'ensuite.
        let agent = {
            let root = root.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                block(&root, id);
            })
        };
        let session = take(&core, &root, id, "a".into(), Duration::from_secs(20)).unwrap();
        assert_eq!(session, SESSION);
        assert_eq!(state(&root, id), "blocked");
        agent.join().unwrap();

        // Ni la fin d'un tour, ni la fermeture d'une autre session ne relancent le nœud.
        on_hook(&core, &end(SESSION, "Stop"));
        on_hook(&core, &end("autre", "SessionEnd"));
        assert_eq!(core.takeovers.lock().len(), 1);

        crate::hooks::announce(&core, end(SESSION, "SessionEnd"));
        assert_eq!(taken_back(&recorder), Some(None));
        assert_ne!(state(&root, id), "blocked", "le nœud reprend");
        assert!(core.takeovers.lock().is_empty(), "une seule reprise");
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// La session se ferme pendant l'attente de l'arrêt du tour : le nœud reprend quand même.
    #[test]
    fn a_session_closed_during_the_wait_resumes_the_node() {
        let (root, id, core, recorder) = project();
        let closer = {
            let (core, root) = (core.clone(), root.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                block(&root, id);
                on_hook(&core, &end(SESSION, "SessionEnd"));
            })
        };
        let session = take(&core, &root, id, "a".into(), Duration::from_secs(20)).unwrap();
        closer.join().unwrap();
        assert_eq!(session, SESSION);
        assert_eq!(taken_back(&recorder), Some(None), "la reprise est annoncée");
        assert_ne!(state(&root, id), "blocked", "le nœud reprend");
        assert!(core.takeovers.lock().is_empty(), "une seule reprise");
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    #[test]
    fn a_refused_resume_is_reported() {
        let (root, id, core, recorder) = project();
        block(&root, id);
        take(&core, &root, id, "a".into(), Duration::ZERO).unwrap();
        // Graphe disparu pendant la session.
        open_db(&root)
            .unwrap()
            .execute("DELETE FROM graph_nodes WHERE graph_id = ?1", [id])
            .unwrap();
        on_hook(&core, &end(SESSION, "SessionEnd"));
        assert!(taken_back(&recorder).unwrap().is_some());
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    #[test]
    fn a_node_without_session_cannot_be_taken_over() {
        let (root, id, core, _) = project();
        let e = take(&core, &root, id, "h".into(), Duration::ZERO).unwrap_err();
        assert!(e.to_string().contains("pas de session"), "{e}");
        assert!(core.takeovers.lock().is_empty());
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root.parent().unwrap());
    }
}

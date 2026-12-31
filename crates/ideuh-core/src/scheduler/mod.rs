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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use crate::alerts::AlertKind;
use crate::assistants::Assistant;
use crate::core::{Core, ProjectEvent};
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::orchestrator::{Graph, GraphNode, GraphStatus, LockMode, NodeKind, NodeState, load_graph, validate};
use crate::settings::Settings;
use crate::tasks::{atomic, open_db, patient, sql};

/// Nombre de nœuds touchés par le même échec d'environnement qui met le graphe en pause.
const ENV_PAUSE_NODES: usize = 2;

const TICK: Duration = Duration::from_secs(2);
/// Base occupée à chaque passage pendant ce temps : ce n'est plus un verrou passager, le graphe est
/// mis en pause avec l'erreur.
const BUSY_LIMIT: Duration = Duration::from_secs(600);
/// Contrôle du budget disque pendant un graphe.
const BUDGET_EVERY: Duration = Duration::from_secs(120);
/// Début du message d'un graphe dont le projet dépasse son budget disque.
const BUDGET_PREFIX: &str = "Budget disque dépassé";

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
    /// Fermeture d'IDEuh : les tours arrêtés sont interrompus (à reprendre), pas annulés.
    closing: AtomicBool,
    /// Arrêts encore en train de se faire ([`Stopping`]) : une reprise les attend.
    stopping: AtomicUsize,
    /// Nœuds dont le fil est en cours.
    active: Mutex<HashSet<String>>,
    /// Parmi eux, ceux dont l'état d'arrivée est écrit : leur fil n'a plus qu'à se terminer
    /// ([`wait_finishing`]).
    finishing: Mutex<HashSet<String>>,
    /// Nœuds qui attendent une place d'agent pour une réparation : servis avant les nœuds prêts.
    resuming: Mutex<HashSet<String>>,
    /// Groupes de processus des agents en cours, par nœud.
    pids: Mutex<HashMap<String, u32>>,
    /// Nœuds dont l'utilisateur a pris la main : leur tour arrêté n'est pas une erreur.
    taken: Mutex<HashSet<String>>,
    /// Nœuds dont l'utilisateur a arrêté l'agent : le nœud attend sa décision.
    stopped: Mutex<HashSet<String>>,
    /// Nœuds dont le journal signale déjà le repli de la limite mémoire (une fois par nœud).
    limit_warned: Mutex<HashSet<String>>,
    /// Nœuds déjà signalés comme n'appliquant pas les verrous des autres (une fois par nœud).
    locks_warned: Mutex<HashSet<String>>,
    /// Échecs d'environnement vus ce coup-ci (signature de l'échec) et nœuds touchés.
    env_failures: Mutex<HashMap<String, std::collections::BTreeSet<String>>>,
    /// Un contrôle du budget disque est en cours.
    budget_checking: AtomicBool,
    /// Le dépassement du budget est déjà signalé (une alerte par dépassement).
    budget_alerted: AtomicBool,
    /// Début d'une suite ininterrompue de passages remis parce que la base est occupée
    /// ([`unless_busy`]).
    busy_since: Mutex<Option<Instant>>,
}

impl Runner {
    /// Passage de l'ordonnanceur mené au bout : la base n'est plus occupée.
    fn pass_done(&self) {
        *self.busy_since.lock().unwrap() = None;
    }

    /// Le nœud passe à `state`. Appelé avant l'écriture en base : qui lit un état d'arrivée voit
    /// aussi que le fil se termine.
    fn entering(&self, node: &str, state: NodeState) {
        let arrived = !state.is_active() && !state.is_editable();
        if arrived && self.active.lock().unwrap().contains(node) {
            self.finishing.lock().unwrap().insert(node.to_string());
        } else {
            self.finishing.lock().unwrap().remove(node);
        }
    }

    /// Le fil du nœud est terminé. Retiré de `active` d'abord : une décision qui attendait la fin
    /// n'y trouve plus le nœud.
    fn ended(&self, node: &str) {
        self.active.lock().unwrap().remove(node);
        self.finishing.lock().unwrap().remove(node);
        self.resuming.lock().unwrap().remove(node);
    }

    /// Places d'agent prises par les fils en cours, hors celui de `except`.
    fn slots_taken(&self, graph: &Graph, except: Option<&str>) -> usize {
        let running = self.active.lock().unwrap();
        graph
            .nodes
            .iter()
            .filter(|n| running.contains(&n.id) && Some(n.id.as_str()) != except && n.state.holds_slot())
            .count()
    }

    /// Plus aucun nœud ne démarre dès maintenant, sans attendre l'arrêt des nœuds lancés. Sous le
    /// plan, avec l'écriture de la pause : une reprise, qui le prend, voit alors les deux ou aucune.
    fn halt(&self) {
        self.quota_paused.store(false, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        // Tours arrêtés notés « interrompus » : ils reprendront, sans compter comme des échecs.
        self.closing.store(true, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// Arrêt en cours d'une exécution mise en pause : tant qu'il vit, [`start`] attend et l'exécution
/// n'est pas libérée. Un arrêt tardif ne peut donc pas viser les agents ni les vérifications d'une
/// reprise.
struct Stopping {
    root: PathBuf,
    id: i64,
    runner: Arc<Runner>,
}

impl Stopping {
    fn enter(root: &Path, id: i64, runner: Arc<Runner>) -> Self {
        runner.stopping.fetch_add(1, Ordering::SeqCst);
        Stopping {
            root: root.to_path_buf(),
            id,
            runner,
        }
    }
}

impl Drop for Stopping {
    fn drop(&mut self) {
        self.runner.stopping.fetch_sub(1, Ordering::SeqCst);
        release(&self.root, self.id);
    }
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

/// Test : un exécutant qui ne démarre rien (voir `store::test_set_status`).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn test_idle_runner(root: &Path, id: i64) {
    runner(root, id);
}

/// Nœuds dont le fil est lancé : démarrés, même si leur état en base ne le dit pas encore.
pub(crate) fn active_nodes(root: &Path, id: i64) -> HashSet<String> {
    existing_runner(root, id).map_or_else(HashSet::new, |r| r.active.lock().unwrap().clone())
}

/// Verrous de plan, par projet et graphe.
type PlanLocks = HashMap<(PathBuf, i64), Arc<Mutex<()>>>;
static PLAN_LOCKS: LazyLock<Mutex<PlanLocks>> = LazyLock::new(Default::default);

/// Exécute `f` en tenant le plan du graphe. Tout ce qui lit puis modifie ses nœuds passe par
/// ici (édition, greffe d'un relais, correction, décision), comme l'ordonnanceur quand il décide
/// de démarrer un nœud : un nœud ne démarre donc jamais pendant qu'on le modifie, et une
/// modification n'en écrase pas une autre. Non réentrant ; à ne pas tenir pendant une attente.
///
/// **Ordre des verrous, le même partout : le bail du projet ([`crate::lease::ensure`],
/// [`crate::lease::pin`]), puis le plan, puis les verrous d'un [`Runner`].** Qui a besoin du bail le
/// prend avant d'appeler `with_plan` et le garde jusqu'après ; rien de ce qui tourne dans `f` ne le
/// prend (les fonctions `*_held` comptent sur celui de leur appelant). Les tests le vérifient à
/// chaque prise de bail ([`assert_outside_plan`]).
pub(crate) fn with_plan<T>(root: &Path, id: i64, f: impl FnOnce() -> T) -> T {
    let lock = PLAN_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((root.to_path_buf(), id))
        .or_default()
        .clone();
    let _plan = lock.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    let _held = PlanHeld::enter();
    f()
}

#[cfg(test)]
thread_local! {
    /// Ce fil tient un plan ([`with_plan`]).
    static PLAN_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marque le fil comme tenant un plan, jusqu'à sa destruction (même sur une panique).
#[cfg(test)]
struct PlanHeld;

#[cfg(test)]
impl PlanHeld {
    fn enter() -> Self {
        assert_outside_plan("un second plan");
        PLAN_HELD.set(true);
        PlanHeld
    }
}

#[cfg(test)]
impl Drop for PlanHeld {
    fn drop(&mut self) {
        PLAN_HELD.set(false);
    }
}

/// Tests : échoue si ce fil tient un plan, alors que `what` doit se faire hors de lui.
#[cfg(test)]
pub(crate) fn assert_outside_plan(what: &str) {
    assert!(!PLAN_HELD.get(), "{what} sous le verrou de plan (voir with_plan)");
}

/// Un graphe du projet a-t-il encore une boucle ou un fil de nœud dans cette instance ?
pub(crate) fn has_activity(root: &Path) -> bool {
    RUNNERS.lock().unwrap().iter().any(|((r, _), run)| {
        r == root && (run.scheduling.load(Ordering::SeqCst) || !run.active.lock().unwrap().is_empty())
    })
}

/// Graphes d'un projet qui tournent dans cette instance (titres).
pub(crate) fn running_graphs(root: &Path) -> Vec<String> {
    running_graph_list(root).into_iter().map(|(_, title)| title).collect()
}

/// Graphes d'un projet qui tournent dans cette instance (identifiant et titre).
pub(crate) fn running_graph_list(root: &Path) -> Vec<(i64, String)> {
    let mut ids: Vec<i64> = RUNNERS
        .lock()
        .unwrap()
        .iter()
        .filter(|((r, _), run)| {
            r == root && (run.scheduling.load(Ordering::SeqCst) || !run.active.lock().unwrap().is_empty())
        })
        .map(|((_, id), _)| *id)
        .collect();
    if ids.is_empty() {
        return vec![];
    }
    ids.sort_unstable();
    // Base illisible : le graphe tourne quand même, il est cité sous son numéro.
    let db = open_db(root).ok();
    ids.into_iter()
        .map(|id| {
            let title = db.as_ref().and_then(|db| {
                db.query_row("SELECT title FROM graphs WHERE id = ?1", [id], |r| r.get(0))
                    .ok()
            });
            (id, title.unwrap_or_else(|| format!("graphe {id}")))
        })
        .collect()
}

/// Projets dont un graphe tourne dans cette instance, ouverts dans un onglet ou non.
pub(crate) fn active_roots() -> Vec<PathBuf> {
    RUNNERS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, run)| run.scheduling.load(Ordering::SeqCst) || !run.active.lock().unwrap().is_empty())
        .map(|((root, _), _)| root.clone())
        .collect()
}

/// Le graphe avance-t-il sans l'utilisateur dans cette instance ? Un de ses nœuds travaille, ou une
/// pause de quota retient un nœud prêt : elle se lève seule. Un graphe en pause manuelle, ou qui
/// n'attend que l'utilisateur, n'avance pas ; une pause de quota sans rien à lancer non plus, car
/// [`check_quota`] ne la lèverait jamais.
pub(crate) fn advances_alone(root: &Path, id: i64) -> bool {
    let Some(run) = existing_runner(root, id) else {
        return false;
    };
    if !run.active.lock().unwrap().is_empty() {
        return true;
    }
    if !run.scheduling.load(Ordering::SeqCst) || !run.quota_paused.load(Ordering::SeqCst) {
        return false;
    }
    let to_launch =
        |n: &GraphNode| n.state == NodeState::Ready && !matches!(n.kind, NodeKind::Human | NodeKind::Shutdown);
    // Base occupée : le graphe compte, il est relu au passage suivant.
    open_db(root).and_then(|db| load_graph(&db, id)).map_or(true, |graph| {
        graph.config.pause_at > 0 && graph.nodes.iter().any(to_launch)
    })
}

/// Test : le graphe est en pause de quota, sa boucle en vie, tant que le garde vit.
#[cfg(test)]
pub(crate) fn test_quota_pause(root: &Path, id: i64) -> impl Drop + use<> {
    let run = runner(root, id);
    run.scheduling.store(true, Ordering::SeqCst);
    run.quota_paused.store(true, Ordering::SeqCst);
    struct Quota(PathBuf, i64);
    impl Drop for Quota {
        fn drop(&mut self) {
            RUNNERS.lock().unwrap().remove(&(self.0.clone(), self.1));
        }
    }
    Quota(root.to_path_buf(), id)
}

/// Test : un nœud « travaille » dans ce projet tant que le garde vit.
#[cfg(test)]
pub(crate) fn test_working(root: &Path) -> impl Drop + use<> {
    let running = test_running(root);
    runner(root, TEST_GRAPH).active.lock().unwrap().insert("n".into());
    running
}

/// Test : un graphe « tourne » dans ce projet tant que le garde vit.
#[cfg(any(test, feature = "test-support"))]
pub fn test_running(root: &Path) -> impl Drop + use<> {
    const ID: i64 = TEST_GRAPH;
    runner(root, ID).scheduling.store(true, Ordering::SeqCst);
    struct Running(PathBuf);
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNERS.lock().unwrap().remove(&(self.0.clone(), ID));
        }
    }
    Running(root.to_path_buf())
}

/// Numéro du graphe de [`test_running`].
#[cfg(any(test, feature = "test-support"))]
pub const TEST_GRAPH: i64 = 987_654;

/// Libère l'exécution quand plus rien ne tourne.
fn release(root: &Path, id: i64) {
    let mut runners = RUNNERS.lock().unwrap();
    if let Some(r) = runners.get(&(root.to_path_buf(), id))
        && !r.scheduling.load(Ordering::SeqCst)
        && r.stopping.load(Ordering::SeqCst) == 0
        && r.active.lock().unwrap().is_empty()
    {
        runners.remove(&(root.to_path_buf(), id));
    }
}

/// Change l'état d'un nœud et le journalise : le même chemin pour le scheduler, le MCP et
/// l'interface (la notification du changement reste à l'appelant).
pub(crate) fn set_state(
    db: &Connection,
    graph: i64,
    node: &str,
    state: NodeState,
    message: Option<&str>,
) -> Result<()> {
    atomic(db, |db| {
        db.execute(
            "UPDATE graph_nodes SET state = ?1, message = ?2 WHERE graph_id = ?3 AND node_id = ?4",
            params![state, message, graph, node],
        )
        .map_err(sql)?;
        log_event(db, graph, Some(node), state.as_str(), message.unwrap_or(""))
    })
}

/// Prévient l'interface qu'un graphe a changé (elle le recharge).
pub(crate) fn emit_changed(core: &Core, root: &Path, id: i64) {
    crate::tabs::emit_project(core, root, ProjectEvent::GraphChanged { graph_id: id });
}

/// Contexte d'un graphe en exécution.
#[derive(Clone)]
struct Ctx {
    core: Core,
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
        emit_changed(&self.core, &self.root, self.graph);
        crate::tabs::emit_project(&self.core, &self.root, ProjectEvent::TasksQueue);
    }

    /// Médias ajoutés par l'agent d'un nœud : l'interface les liste ; alerte de bureau si la
    /// fenêtre n'est pas au premier plan (une par nœud et par minute au plus).
    fn media_added(&self, node: &str, names: &[String]) {
        /// Projet, graphe et nœud.
        type Key = (PathBuf, i64, String);
        static LAST: std::sync::LazyLock<Mutex<HashMap<Key, Instant>>> = std::sync::LazyLock::new(Default::default);
        crate::tabs::emit_project(
            &self.core,
            &self.root,
            ProjectEvent::GraphMedia { graph_id: self.graph },
        );
        let key = (self.root.clone(), self.graph, node.to_string());
        let mut last = LAST.lock().unwrap();
        if last.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        last.insert(key, Instant::now());
        let title = self
            .graph()
            .ok()
            .and_then(|g| g.nodes.into_iter().find(|n| n.id == node).map(|n| n.title.clone()))
            .unwrap_or_else(|| node.to_string());
        crate::alerts::alert(
            &self.core,
            AlertKind::Action,
            &format!("IDEuh : média de « {title} »"),
            &names.join(", "),
        );
    }

    fn activity(&self, node: &str, text: String) {
        crate::tabs::emit_project(
            &self.core,
            &self.root,
            ProjectEvent::GraphActivity {
                graph_id: self.graph,
                node_id: node.to_string(),
                text,
            },
        );
    }

    fn set(&self, node: &str, state: NodeState, message: Option<&str>) -> Result<()> {
        let db = self.db()?;
        self.runner.entering(node, state);
        set_state(&db, self.graph, node, state, message)?;
        self.changed();
        Ok(())
    }

    fn graph(&self) -> Result<Graph> {
        load_graph(&self.db()?, self.graph)
    }

    /// Reprend une place d'agent avant de relancer celui de `node`, et le passe à `state` : un
    /// nœud qui attendait ses gates, sa relecture ou la file d'intégration l'avait rendue.
    fn take_slot(&self, node: &str, state: NodeState, message: Option<&str>) -> Result<()> {
        loop {
            self.wait_running()?;
            let taken = with_plan(&self.root, self.graph, || -> Result<bool> {
                let graph = self.graph()?;
                let parallelism = graph.config.parallelism.max(1) as usize;
                let me = graph.nodes.iter().find(|n| n.id == node);
                let held = me.is_some_and(|n| n.state.holds_slot());
                if !held && self.runner.slots_taken(&graph, Some(node)) >= parallelism {
                    self.runner.resuming.lock().unwrap().insert(node.to_string());
                    let wait = format!("en attente : parallélisme {parallelism}/{parallelism}");
                    if me.is_some_and(|n| n.message.as_deref() != Some(wait.as_str())) {
                        self.db()?
                            .execute(
                                "UPDATE graph_nodes SET message = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                                params![wait, self.graph, node],
                            )
                            .map_err(sql)?;
                        self.changed();
                    }
                    return Ok(false);
                }
                self.runner.resuming.lock().unwrap().remove(node);
                self.set(node, state, message)?;
                Ok(true)
            })?;
            if taken {
                return Ok(());
            }
            std::thread::sleep(TICK);
        }
    }

    fn alert(&self, kind: AlertKind, title: &str, body: &str) {
        crate::alerts::alert(&self.core, kind, title, body);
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

    /// Nœud arrêté par un échec d'environnement des gates. Si le même échec touche déjà deux
    /// nœuds, le graphe est mis en pause plutôt que de laisser chaque nœud buter.
    fn block_env(&self, node: &str, results: &[crate::gates::GateResult]) -> Result<()> {
        self.block(node, AlertKind::Error, &crate::tasks::env_error_message(results))?;
        let Some(sig) = crate::tasks::env_signature(results) else {
            return Ok(());
        };
        let touched = crate::tasks::record_env_failure(&mut self.runner.env_failures.lock().unwrap(), &sig, node);
        if touched < ENV_PAUSE_NODES {
            return Ok(());
        }
        self.runner.env_failures.lock().unwrap().remove(&sig);
        let why = sig
            .split_once('\u{1f}')
            .map_or(sig.as_str(), |(gate, msg)| if msg.is_empty() { gate } else { msg });
        let message = format!(
            "Graphe mis en pause : le même échec d'environnement touche {touched} nœuds ({why}). \
             Corrigez la machine ou la commande de vérification, puis reprenez le graphe."
        );
        let message = with_integration_note(&self.root, self.graph, &message);
        let graph = self.graph()?;
        self.alert(
            AlertKind::Error,
            &format!("IDEuh : graphe en pause ({})", graph.title),
            &message,
        );
        self.pause_run(message)
    }

    /// Met le graphe en pause depuis l'ordonnanceur ou le fil d'un nœud, avec `message`. Même
    /// arrêt qu'une pause manuelle : les nœuds déjà lancés ne continuent pas à dépenser.
    /// L'attente de la sortie réelle des vérifications se fait en arrière-plan : elle ne
    /// retient pas l'appelant ; non confirmée, elle est dite dans le message du graphe.
    fn pause_run(&self, message: String) -> Result<()> {
        let stopping = with_plan(&self.root, self.graph, || -> Result<Stopping> {
            set_status(&self.db()?, self.graph, GraphStatus::Paused, Some(&message))?;
            self.runner.halt();
            // Compté sous le plan, comme [`pause_waiting`] : une reprise qui le prend voit l'arrêt.
            Ok(Stopping::enter(&self.root, self.graph, self.runner.clone()))
        })?;
        self.stop_paused(stopping, message);
        Ok(())
    }

    /// Arrête en arrière-plan ce qui tourne encore dans un graphe déjà en pause avec `message`, déjà
    /// retenu ([`Runner::halt`]) et compté par `stopping` (pris sous le plan). Une reprise attend la
    /// fin de cet arrêt.
    fn stop_paused(&self, stopping: Stopping, message: String) {
        let (root, id) = (self.root.clone(), self.graph);
        std::thread::spawn(move || {
            let _patient = patient();
            let Ok(db) = open_db(&root) else { return };
            if !stop_halted(&db, stopping, VERIFY_STOP_WAIT) {
                let unconfirmed = format!("{message} {UNCONFIRMED_NOTE}");
                let _ = db.execute(
                    "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = 'paused' AND message = ?3",
                    params![unconfirmed, id, message],
                );
                settle_stop(&root, id, GraphStatus::Paused, false, unconfirmed, message);
            }
        });
        self.changed();
    }

    /// Résultat d'un nœud (rapport d'exploration, de relecture, de vérification).
    /// Nœud qui (re)démarre : son ancien résultat ne doit pas passer pour l'actuel.
    fn clear_output(&self, node: &str) -> Result<()> {
        self.db()?
            .execute(
                "UPDATE graph_nodes SET output = NULL WHERE graph_id = ?1 AND node_id = ?2",
                params![self.graph, node],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Points de la relecture précédente effacés au départ d'une nouvelle relecture : un échec
    /// ensuite ne peut pas valider des points qui ne concernent plus le code (les écartés restent
    /// dans le graphe).
    fn clear_review(&self, node: &str) -> Result<()> {
        self.db()?
            .execute(
                "UPDATE graph_nodes SET review = NULL WHERE graph_id = ?1 AND node_id = ?2",
                params![self.graph, node],
            )
            .map_err(sql)?;
        Ok(())
    }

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
    /// Graphe en pause (par l'utilisateur ou au seuil du quota).
    fn paused(&self) -> bool {
        self.runner.quota_paused.load(Ordering::SeqCst)
            || self
                .db()
                .and_then(|db| {
                    db.query_row("SELECT status FROM graphs WHERE id = ?1", [self.graph], |r| r.get(0))
                        .map_err(sql)
                })
                .is_ok_and(|s: GraphStatus| s == GraphStatus::Paused)
    }

    fn wait_running(&self) -> Result<()> {
        loop {
            if self.runner.cancelled.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            let status: GraphStatus = self
                .db()?
                .query_row("SELECT status FROM graphs WHERE id = ?1", [self.graph], |r| r.get(0))
                .map_err(sql)?;
            match status {
                GraphStatus::Running if !self.runner.quota_paused.load(Ordering::SeqCst) => return Ok(()),
                GraphStatus::Running | GraphStatus::Paused => std::thread::sleep(TICK),
                _ => return Err(Error::Cancelled),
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
    atomic(db, |db| {
        db.execute(
            "UPDATE graphs SET status = ?1, message = ?2 WHERE id = ?3",
            params![status, message, graph],
        )
        .map_err(sql)?;
        log_event(db, graph, None, status.as_str(), message.unwrap_or(""))
    })
}

/// [`set_status`], seulement si le graphe est encore dans l'état `from`. Renvoie `false` sinon :
/// rien n'est écrit, une décision plus récente reste en place.
fn switch_status(
    db: &Connection,
    graph: i64,
    from: GraphStatus,
    to: GraphStatus,
    message: Option<&str>,
) -> Result<bool> {
    atomic(db, |db| {
        let changed = db
            .execute(
                "UPDATE graphs SET status = ?1, message = ?2 WHERE id = ?3 AND status = ?4",
                params![to, message, graph, from],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Ok(false);
        }
        log_event(db, graph, None, to.as_str(), message.unwrap_or(""))?;
        Ok(true)
    })
}

// ---------------------------------------------------------------------------
// Verrous
// ---------------------------------------------------------------------------

const SPECIAL: [char; 4] = ['*', '?', '[', '{'];

fn has_special(s: &str) -> bool {
    s.contains(SPECIAL)
}

/// Le motif de segment `pat` accepte-t-il `text` ? (`*`, `?`, classes `[...]`.) Les accolades
/// ne sont pas interprétées : un motif qui en contient accepte tout (prudence).
fn seg_match(pat: &[char], text: &[char]) -> bool {
    match pat.first() {
        None => text.is_empty(),
        Some('{') => true,
        Some('*') => (0..=text.len()).any(|k| seg_match(&pat[1..], &text[k..])),
        Some('?') => !text.is_empty() && seg_match(&pat[1..], &text[1..]),
        Some('[') => {
            let Some(close) = pat.iter().skip(2).position(|&c| c == ']').map(|p| p + 2) else {
                // Classe non fermée : caractère littéral.
                return text.first() == Some(&'[') && seg_match(&pat[1..], &text[1..]);
            };
            let Some(&c) = text.first() else { return false };
            let mut set = &pat[1..close];
            let negated = matches!(set.first(), Some('!' | '^'));
            if negated {
                set = &set[1..];
            }
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    found |= set[i] <= c && c <= set[i + 2];
                    i += 3;
                } else {
                    found |= set[i] == c;
                    i += 1;
                }
            }
            found != negated && seg_match(&pat[close + 1..], &text[1..])
        }
        Some(&p) => text.first() == Some(&p) && seg_match(&pat[1..], &text[1..]),
    }
}

/// Deux segments peuvent-ils désigner le même nom ? Sans joker : égalité. Un seul avec joker :
/// il doit accepter le littéral. Deux avec jokers : prudence, sauf si leurs parties fixes en
/// tête ou en queue sont incompatibles.
fn seg_overlap(a: &str, b: &str) -> bool {
    match (has_special(a), has_special(b)) {
        (false, false) => a == b,
        (true, false) => seg_match(&a.chars().collect::<Vec<_>>(), &b.chars().collect::<Vec<_>>()),
        (false, true) => seg_overlap(b, a),
        (true, true) => {
            let head = |s: &'_ str| s[..s.find(SPECIAL).unwrap_or(s.len())].to_string();
            let tail = |s: &'_ str| {
                let start = s.rfind(['*', '?', ']', '}']).map_or(0, |i| i + 1);
                s[start..].to_string()
            };
            let (ha, hb) = (head(a), head(b));
            let (ta, tb) = (tail(a), tail(b));
            (ha.starts_with(&hb) || hb.starts_with(&ha)) && (ta.ends_with(&tb) || tb.ends_with(&ta))
        }
    }
}

/// Segments d'un motif, découpés sur `/` comme sur `\` (chemins écrits à la Windows). Sous
/// Windows et macOS, dont les systèmes de fichiers ignorent la casse, en minuscules.
fn segments(pattern: &str) -> Vec<String> {
    #[cfg(any(windows, target_os = "macos"))]
    let pattern = pattern.to_lowercase();
    pattern
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .map(str::to_string)
        .collect()
}

/// Deux motifs peuvent-ils désigner un même chemin ? Comparaison segment par segment, `**`
/// valant zéro ou plusieurs segments ; un motif qui désigne un dossier recouvre son contenu.
/// Prudent en cas de doute.
pub fn overlap(a: &str, b: &str) -> bool {
    fn go(a: &[String], b: &[String], i: usize, j: usize, seen: &mut HashSet<(usize, usize)>) -> bool {
        if i == a.len() || j == b.len() {
            return true;
        }
        if !seen.insert((i, j)) {
            return false;
        }
        if a[i] == "**" || b[j] == "**" {
            return (a[i] == "**" && go(a, b, i + 1, j, seen))
                || (b[j] == "**" && go(a, b, i, j + 1, seen))
                || (a[i] == "**" && go(a, b, i, j + 1, seen))
                || (b[j] == "**" && go(a, b, i + 1, j, seen));
        }
        seg_overlap(&a[i], &b[j]) && go(a, b, i + 1, j + 1, seen)
    }
    go(&segments(a), &segments(b), 0, 0, &mut HashSet::new())
}

/// Raison pour laquelle le nœud prêt `n` ne démarre pas, si le verrou en est la cause.
fn lock_wait(holders: &[&GraphNode], n: &GraphNode) -> Option<String> {
    holders.iter().find(|a| conflicts(a, n)).map(|a| {
        let pattern = n
            .locks
            .iter()
            .filter(|ln| {
                a.locks.iter().any(|la| {
                    (la.mode == LockMode::Exclusive || ln.mode == LockMode::Exclusive)
                        && overlap(&la.pattern, &ln.pattern)
                })
            })
            .map(|l| l.pattern.as_str())
            .next()
            .unwrap_or("");
        format!("en attente : verrou {pattern} tenu par {}", a.id)
    })
}

/// Les verrous de `a` et `b` sont-ils incompatibles (au moins un exclusif sur une même zone) ?
fn conflicts(a: &GraphNode, b: &GraphNode) -> bool {
    // Verrous relatifs au dépôt du nœud : deux dépôts ne se gênent jamais.
    a.repo == b.repo
        && a.locks.iter().any(|la| {
            b.locks.iter().any(|lb| {
                (la.mode == LockMode::Exclusive || lb.mode == LockMode::Exclusive) && overlap(&la.pattern, &lb.pattern)
            })
        })
}

/// Zones verrouillées en exclusif par les autres nœuds en cours : l'agent de `node` ne doit
/// pas y écrire (le hook refuse). Jamais une zone que le nœud verrouille lui-même : les
/// nœuds en attente ou intégrés ne gênent personne.
fn denied_paths(graph: &Graph, node: &str) -> Vec<String> {
    let Some(me) = graph.nodes.iter().find(|n| n.id == node) else {
        return vec![];
    };
    let own: Vec<&str> = me.locks.iter().map(|l| l.pattern.as_str()).collect();
    graph
        .nodes
        .iter()
        .filter(|n| n.id != node && n.repo == me.repo && n.state.is_active())
        .flat_map(|n| n.locks.iter())
        .filter(|l| l.mode == LockMode::Exclusive && !own.iter().any(|o| overlap(o, &l.pattern)))
        .map(|l| l.pattern.clone())
        .collect()
}

/// Avertissement au départ de l'agent de `node` : son assistant n'applique pas les verrous
/// d'écriture, alors que d'autres tâches en tiennent.
fn unenforced_locks(graph: &Graph, node: &str, assistant: &dyn Assistant) -> Option<String> {
    let denied = denied_paths(graph, node);
    if denied.is_empty() || assistant.capabilities().write_locks {
        return None;
    }
    Some(format!(
        "{node} : {} n'applique pas les verrous des autres tâches, rien ne l'empêche d'écrire dans {}",
        assistant.name(),
        denied.join(", ")
    ))
}

mod agent;
mod escalate;
mod executors;
mod final_check;
pub mod interact;
mod nodes;
pub mod pause_point;
pub(crate) mod preflight;
mod stall;

use nodes::{node_of, run_node};

pub use crate::assistants::{ChatEntry, LogEntry};
pub(crate) use agent::logs_dir as logs_path;
pub use agent::{cleanup_logs, node_log};
pub(crate) use escalate::relay_chain;
pub use interact::{FixRequest, added_by_ideuh, corrected_node, fix, instruct};

// ---------------------------------------------------------------------------
// Boucle d'ordonnancement
// ---------------------------------------------------------------------------

/// Assistants dont dépendent les nœuds restants du graphe (agents, relectures, explorations) :
/// le quota le plus entamé parmi eux, avec le nom de l'assistant. Un modèle local n'a pas de
/// quota.
fn worst_quota(core: &Core, settings: &Settings, graph: &Graph) -> Option<(String, u32)> {
    let uses = |id| {
        graph
            .nodes
            .iter()
            .any(|n| n.kind.uses_repo() && !n.state.is_done() && n.executor_in(&graph.config) == id)
    };
    core.assistants
        .iter()
        .filter(|a| a.capabilities().quotas && uses(a.id()))
        .filter_map(|a| {
            let usage = a.quota(settings)?.ok()?;
            let worst = usage.limits.iter().map(|l| l.percent).max().unwrap_or(0);
            Some((a.name().to_string(), worst))
        })
        .max_by_key(|(_, w)| *w)
}

/// Lance (ou reprend) l'exécution d'un graphe valide.
pub fn start(core: &Core, root: &Path, id: i64, settings: &Settings) -> Result<()> {
    start_after(core, root, id, settings, None)
}

/// Reprend un graphe arrêté par [`pause_for_power_off`], seulement si `pause` est toujours sa
/// dernière décision : repris, remis en pause ou annulé entre-temps, il est laissé tel quel.
pub(crate) fn resume_after_power_off(core: &Core, root: &Path, id: i64, pause: i64) -> Result<()> {
    start_after(core, root, id, &core.settings.get(), Some(pause))
}

/// La pause notée par l'événement `pause` tient toujours : aucune autre décision depuis.
fn still_paused_by(db: &Connection, graph: &Graph, pause: i64) -> Result<bool> {
    let last: Option<i64> = db
        .query_row(
            "SELECT MAX(id) FROM graph_events WHERE graph_id = ?1 AND node_id IS NULL AND kind = ?2",
            params![graph.id, GraphStatus::Paused.as_str()],
            |r| r.get(0),
        )
        .map_err(sql)?;
    Ok(graph.status == GraphStatus::Paused && last == Some(pause))
}

/// [`start`] ; avec `pause`, rien n'est fait si cette pause ne tient plus ([`still_paused_by`]).
fn start_after(core: &Core, root: &Path, id: i64, settings: &Settings, pause: Option<i64>) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    // Anciens dossiers d'IDEuh (`.agent-worktrees/`, `.conversations/`) déplacés dans `.ideuh/`
    // avant que des agents n'y travaillent.
    // Le verrou de migration est tenu jusqu'à l'enregistrement de l'exécution : pas de
    // déplacement entre le contrôle des graphes actifs et le départ de celui-ci. Une migration
    // incomplète n'empêche pas le lancement : les éléments restent là où ils sont.
    let migration = crate::tasks::migrate::lock();
    let report = crate::tasks::migrate::migrate_held(root, &migration)?;
    report.done.iter().for_each(|n| eprintln!("[ideuh] migration : {n}"));
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    if let Some(pause) = pause
        && !still_paused_by(&db, &graph, pause)?
    {
        return Ok(());
    }
    if let Some(warning) = report.warning() {
        log_event(&db, id, None, "warning", &warning)?;
        crate::alerts::alert(
            core,
            AlertKind::Action,
            &format!("IDEuh : migration vers .ideuh/ ({})", graph.title),
            &warning,
        );
    }
    if matches!(
        graph.status,
        GraphStatus::Done | GraphStatus::Cancelled | GraphStatus::Deleted
    ) {
        return Err(Error::msg("ce graphe est terminé"));
    }
    // Reprise après une pause : un scope de gate que plus aucune vérification n'enregistre est
    // arrêté avant de relancer les nœuds, pour qu'il ne bloque pas la file.
    if graph.status == GraphStatus::Paused {
        for unit in crate::gates::stop_unowned_scopes() {
            log_event(
                &db,
                id,
                None,
                "warning",
                &format!("scope {unit} sans vérification : arrêté à la reprise"),
            )?;
        }
    }
    let errors = validate(
        &crate::orchestrator::store::plan_of(&graph),
        root,
        &crate::repos::ids(root),
    );
    if !errors.is_empty() {
        return Err(Error::msg(format!("plan invalide : {}", errors.join(" ; "))));
    }
    // Vérification finale du graphe, ajoutée au plan si elle manque.
    let graph = with_plan(root, id, || {
        if final_check::sync(&db, root, &load_graph(&db, id)?)? {
            emit_changed(core, root, id);
        }
        load_graph(&db, id)
    })?;
    // Environnement : bac à sable, commandes des gates.
    let problems = preflight::check(root, &graph);
    if !problems.is_empty() {
        return Err(Error::msg(problems.join("\n\n")));
    }
    // Avertissements (Node, watches inotify) : signalés, sans bloquer le lancement.
    for warning in preflight::warnings(root, &graph) {
        log_event(&db, id, None, "warning", &warning)?;
        crate::alerts::alert(
            core,
            AlertKind::Action,
            &format!("IDEuh : environnement ({})", graph.title),
            &warning,
        );
    }
    // Branche d'intégration de chaque dépôt du graphe : les tâches partent de son état (et donc
    // du travail de leurs dépendances).
    let mut repos: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| n.kind.uses_repo() && !n.state.is_done())
        .map(|n| n.repo.as_str())
        .collect();
    repos.sort_unstable();
    repos.dedup();
    for repo in repos {
        crate::integration::open_or_create(root, repo)?;
    }
    // Le plan a pu changer depuis le contrôle : revérifié au moment où le graphe devient « en
    // cours », après quoi toute modification est validée avant d'être enregistrée.
    let started = with_plan(root, id, || -> Result<bool> {
        let graph = load_graph(&db, id)?;
        if let Some(pause) = pause
            && !still_paused_by(&db, &graph, pause)?
        {
            return Ok(false);
        }
        let plan = crate::orchestrator::store::plan_of(&graph);
        let errors = validate(&plan, root, &crate::repos::ids(root));
        if !errors.is_empty() {
            return Err(Error::msg(format!("plan invalide : {}", errors.join(" ; "))));
        }
        // Les marques de points de pause restent : une fin pendant la pause manuelle pose la pause
        // de point à la reprise (voir pause_point).
        set_status(&db, id, GraphStatus::Running, None)?;
        // La reprise manuelle lève aussi une pause de quota : la boucle, qui tourne encore, repart. Un
        // quota toujours dépassé reposera la pause à sa prochaine lecture.
        if let Some(runner) = existing_runner(root, id) {
            runner.quota_paused.store(false, Ordering::SeqCst);
        }
        crate::power::arm(root, &graph);
        Ok(true)
    })?;
    if !started {
        return Ok(());
    }
    let runner = runner(root, id);
    // Une pause éventuelle doit être finie (nœuds remis en état, boucle sortie, arrêts en cours
    // aboutis) avant de repartir : une boucle encore en train de sortir laisserait le graphe « en
    // cours » sans personne, un arrêt encore en cours viserait les nœuds relancés.
    let t0 = Instant::now();
    while runner.closing.load(Ordering::SeqCst)
        && (runner.scheduling.load(Ordering::SeqCst)
            || runner.stopping.load(Ordering::SeqCst) > 0
            || !runner.active.lock().unwrap().is_empty())
        && t0.elapsed() < Duration::from_secs(60)
    {
        std::thread::sleep(Duration::from_millis(200));
    }
    if runner.closing.swap(false, Ordering::SeqCst) {
        db.execute(&interrupt_sql(), [id]).map_err(sql)?;
    }
    // Relue et réservée d'un seul tenant : l'exécution attendue a pu être libérée ([`release`]).
    let (runner, already) = {
        let mut runners = RUNNERS.lock().unwrap();
        let runner = runners.entry((root.to_path_buf(), id)).or_default().clone();
        runner.stop.store(false, Ordering::SeqCst);
        runner.cancelled.store(false, Ordering::SeqCst);
        let already = runner.scheduling.swap(true, Ordering::SeqCst);
        (runner, already)
    };
    drop(migration);
    if already {
        return Ok(());
    }
    let ctx = Ctx {
        core: core.clone(),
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
                let _patient = patient();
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

/// Contrôle du budget disque en arrière-plan : parcourir des dizaines de Go ne retient pas
/// l'ordonnancement.
fn watch_budget(ctx: &Ctx) {
    let limit = ctx.core.settings.get().tasks.disk_budget();
    if limit == 0 || ctx.runner.budget_checking.swap(true, Ordering::SeqCst) {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _patient = patient();
        if let Some(_lease) = crate::lease::pin(&ctx.root)
            && let Err(e) = check_budget(&ctx, limit)
        {
            eprintln!("[ideuh] budget disque : {e}");
        }
        ctx.runner.budget_checking.store(false, Ordering::SeqCst);
    });
}

/// Applique le budget, puis tient le message du graphe à jour : dépassement signalé une fois,
/// effacé quand le projet repasse sous son budget.
fn check_budget(ctx: &Ctx, limit: u64) -> Result<()> {
    let Some(budget) = crate::tasks::lifecycle::enforce_budget(&ctx.root, limit)? else {
        return Ok(());
    };
    let db = ctx.db()?;
    let human = crate::disk::human;
    if budget.freed > 0 {
        let text = format!(
            "budget disque : {} libérés (builds des tâches terminées)",
            human(budget.freed)
        );
        log_event(&db, ctx.graph, None, "disk", &text)?;
    }
    if !budget.exceeded() {
        ctx.runner.budget_alerted.store(false, Ordering::SeqCst);
        let cleared = db
            .execute(
                "UPDATE graphs SET message = NULL WHERE id = ?1 AND status = 'running' AND message LIKE ?2",
                params![ctx.graph, format!("{BUDGET_PREFIX}%")],
            )
            .map_err(sql)?;
        if cleared > 0 {
            ctx.changed();
        }
        return Ok(());
    }
    if ctx.runner.budget_alerted.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let message = format!(
        "{BUDGET_PREFIX} : .ideuh/ occupe {} pour {} permis, même sans les builds des tâches terminées. \
         Fusionnez ou abandonnez le run, nettoyez le projet, ou relevez disk_budget_gb.",
        human(budget.used),
        human(budget.limit)
    );
    log_event(&db, ctx.graph, None, "warning", &message)?;
    db.execute(
        "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = 'running'",
        params![message, ctx.graph],
    )
    .map_err(sql)?;
    let title = ctx.graph()?.title;
    ctx.alert(AlertKind::Action, &format!("IDEuh : budget disque ({title})"), &message);
    ctx.changed();
    Ok(())
}

/// Nœud terminé : les builds de sa tâche partent si plus rien ne peut la reprendre.
fn release_node_builds(ctx: &Ctx, node: &str) {
    let task = ctx.graph().ok().and_then(|g| {
        g.nodes
            .into_iter()
            .find(|n| n.id == node && n.state.is_done())
            .and_then(|n| n.task_id)
    });
    if let Some(task) = task {
        crate::tasks::lifecycle::release_builds(&ctx.root, &task);
    }
}

/// Suite à donner par la boucle après la lecture du plan.
enum Next {
    /// Le graphe ne tourne plus.
    Stop,
    /// Point de pause atteint : la pause est enregistrée, reste à l'annoncer hors du plan.
    Paused(pause_point::Reached),
    /// Des nœuds viennent de devenir prêts : relire.
    Again,
    /// Graphe lu, à jour.
    Go(Box<Graph>),
}

fn schedule(ctx: &Ctx) -> Result<()> {
    let mut last_quota: Option<Instant> = None;
    let mut last_budget: Option<Instant> = None;
    loop {
        if ctx.runner.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if last_budget.is_none_or(|t| t.elapsed() >= BUDGET_EVERY) {
            last_budget = Some(Instant::now());
            watch_budget(ctx);
        }
        let Some(next) = unless_busy(ctx, with_plan(&ctx.root, ctx.graph, || advance(ctx)))? else {
            std::thread::sleep(TICK);
            continue;
        };
        let graph = match next {
            Next::Stop => return Ok(()),
            // Hors du plan : note d'intégration, arrêt des agents, alerte.
            Next::Paused(reached) => {
                pause_point::announce(ctx, reached);
                return Ok(());
            }
            Next::Again => {
                ctx.runner.pass_done();
                continue;
            }
            Next::Go(graph) => graph,
        };
        // Hors du plan : la lecture d'un quota peut durer.
        let Some(resumed) = unless_busy(ctx, check_quota(ctx, &graph, &mut last_quota))? else {
            // Rien n'est écrit : le quota est à relire au prochain passage, pas dans deux minutes, et
            // rien ne part entre-temps.
            last_quota = None;
            std::thread::sleep(TICK);
            continue;
        };
        if resumed {
            ctx.runner.pass_done();
            // Quota repassé sous le seuil : relire d'abord, pour qu'une pause de point en attente
            // se pose avant tout lancement (le plan ne l'a pas posée pendant la pause de quota).
            continue;
        }
        if ctx.runner.quota_paused.load(Ordering::SeqCst) {
            if let Some(db) = unless_busy(ctx, ctx.db())? {
                for n in graph.nodes.iter().filter(|n| n.state == NodeState::Ready) {
                    note_wait(ctx, &db, n, "en attente : quota");
                }
                ctx.runner.pass_done();
            }
        } else if unless_busy(ctx, with_plan(&ctx.root, ctx.graph, || launch(ctx)))?.is_some() {
            ctx.runner.pass_done();
        }
        std::thread::sleep(TICK);
    }
}

/// Résultat d'un passage de l'ordonnanceur ; `None` si la base était occupée par une autre écriture
/// ([`Error::is_busy`]) : le passage est à refaire au suivant, le graphe n'est pas mis en pause pour si peu.
/// Pas sans limite : sans un passage complet ([`Runner::pass_done`]) pendant [`BUSY_LIMIT`], l'erreur
/// est rendue.
///
/// L'ordonnanceur garde le délai court ([`crate::tasks::BUSY_WAIT`]) : il attend sous le plan, dont
/// les commandes de l'interface ont besoin.
fn unless_busy<T>(ctx: &Ctx, pass: Result<T>) -> Result<Option<T>> {
    match pass {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.is_busy() => {
            let mut since = ctx.runner.busy_since.lock().unwrap();
            if since.get_or_insert_with(Instant::now).elapsed() > BUSY_LIMIT {
                *since = None;
                return Err(e);
            }
            eprintln!("[ideuh] graphe {} : base occupée, passage remis au suivant", ctx.graph);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Fait avancer le plan (tenu par l'appelant) : point de pause atteint, dépendances intégrées,
/// graphe terminé.
fn advance(ctx: &Ctx) -> Result<Next> {
    let db = ctx.db()?;
    let graph = load_graph(&db, ctx.graph)?;
    if graph.status != GraphStatus::Running
        && !(graph.status == GraphStatus::Paused && ctx.runner.quota_paused.load(Ordering::SeqCst))
    {
        return Ok(Next::Stop);
    }
    // Nœud ajouté à chaud, correction, relais : la vérification finale reste la dernière.
    if final_check::sync(&db, &ctx.root, &graph)? {
        ctx.changed();
        return Ok(Next::Again);
    }
    // L'extinction vient après le graphe : il se termine sans elle.
    let mut steps = graph.nodes.iter().filter(|n| n.kind != NodeKind::Shutdown);
    let finished = steps.all(|n| n.state.is_done());
    // Avant de libérer les dépendants : rien ne part après un nœud marqué. Sur le dernier nœud,
    // le graphe est simplement terminé.
    if !finished && let Some(reached) = pause_point::pause_if_reached(ctx, &db, &graph)? {
        return Ok(Next::Paused(reached));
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
        let step = n.kind != NodeKind::Shutdown;
        if step && n.state == NodeState::Pending && n.depends.iter().all(|d| done.contains(d.as_str())) {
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
        return Ok(Next::Again);
    }
    if finished {
        pause_point::forget_ended(&db, ctx.graph)?;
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
        return Ok(Next::Stop);
    }
    Ok(Next::Go(Box::new(graph)))
}

/// Pause automatique au seuil de quota (vérifié toutes les 2 min, 5 min en pause). Renvoie `true`
/// quand le quota repasse sous le seuil et que le graphe repart.
fn check_quota(ctx: &Ctx, graph: &Graph, last: &mut Option<Instant>) -> Result<bool> {
    let busy = graph
        .nodes
        .iter()
        .any(|n| n.state == NodeState::Ready || n.state.is_active());
    let paused = ctx.runner.quota_paused.load(Ordering::SeqCst);
    let every = if paused { 300 } else { 120 };
    if graph.config.pause_at == 0 || !busy || last.is_some_and(|t| t.elapsed().as_secs() < every) {
        return Ok(false);
    }
    *last = Some(Instant::now());
    let Some((name, worst)) = worst_quota(&ctx.core, &ctx.settings, graph) else {
        return Ok(false);
    };
    apply_quota(ctx, graph, &name, worst)
}

/// Pose ou lève la pause de quota selon `worst`, le quota le plus entamé (celui de `name`). La
/// lecture du quota a pu durer : tout est relu sous le plan, et une pause manuelle, une annulation
/// ou une fermeture survenue entre-temps garde son état et son message.
fn apply_quota(ctx: &Ctx, graph: &Graph, name: &str, worst: u32) -> Result<bool> {
    let over = worst >= graph.config.pause_at;
    let msg = format!(
        "Quota {name} à {worst} % (seuil {} %) : pause, reprise automatique quand il redescend.",
        graph.config.pause_at
    );
    let changed = with_plan(&ctx.root, ctx.graph, || -> Result<bool> {
        let quota_paused = &ctx.runner.quota_paused;
        if ctx.runner.stop.load(Ordering::SeqCst) || over == quota_paused.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let (from, to, message) = if over {
            (GraphStatus::Running, GraphStatus::Paused, Some(msg.as_str()))
        } else {
            (GraphStatus::Paused, GraphStatus::Running, None)
        };
        let db = ctx.db()?;
        // Levée sur un graphe déjà en cours (repris entre-temps) : reste à rendre la main à la boucle.
        if !switch_status(&db, ctx.graph, from, to, message)?
            && (over || load_graph(&db, ctx.graph)?.status != GraphStatus::Running)
        {
            return Ok(false);
        }
        quota_paused.store(over, Ordering::SeqCst);
        Ok(true)
    })?;
    if changed {
        ctx.changed();
        if over {
            ctx.alert(AlertKind::Action, &format!("IDEuh : pause ({})", graph.title), &msg);
        }
    }
    Ok(changed && !over)
}

/// Lance les nœuds prêts, selon le parallélisme et les verrous. Le graphe est relu sous le plan
/// (tenu par l'appelant) : ce qui démarre est exactement ce qui est enregistré.
fn launch(ctx: &Ctx) -> Result<()> {
    let db = ctx.db()?;
    let graph = load_graph(&db, ctx.graph)?;
    // Pause ou point de pause survenus depuis la dernière lecture : rien ne part.
    if ctx.runner.stop.load(Ordering::SeqCst)
        || graph.status != GraphStatus::Running
        || !pause_point::reached(&db, ctx.graph)?.is_empty()
    {
        return Ok(());
    }
    let active: Vec<&GraphNode> = {
        let running = ctx.runner.active.lock().unwrap();
        graph.nodes.iter().filter(|n| running.contains(&n.id)).collect()
    };
    let parallelism = graph.config.parallelism.max(1) as usize;
    // Un nœud qui attend ses gates ou la file d'intégration ne prend plus de place (ses verrous,
    // eux, restent tenus) ; les réparations en attente passent d'abord.
    let taken = ctx.runner.slots_taken(&graph, None) + ctx.runner.resuming.lock().unwrap().len();
    let mut slots = parallelism.saturating_sub(taken);
    let mut started: Vec<&GraphNode> = Vec::new();
    let ready = |n: &&GraphNode| n.state == NodeState::Ready && n.kind != NodeKind::Shutdown;
    for n in graph.nodes.iter().filter(ready) {
        if ctx.runner.active.lock().unwrap().contains(&n.id) {
            continue;
        }
        if slots == 0 {
            let busy = parallelism.saturating_sub(slots);
            note_wait(ctx, &db, n, &format!("en attente : parallélisme {busy}/{parallelism}"));
            continue;
        }
        let holders: Vec<&GraphNode> = active.iter().chain(started.iter()).copied().collect();
        if let Some(reason) = lock_wait(&holders, n) {
            note_wait(ctx, &db, n, &reason);
            continue;
        }
        spawn_node(ctx, n.id.clone());
        started.push(n);
        slots -= 1;
    }
    // Lancés, même si leur état ne change pas tout de suite : l'interface ne les édite plus.
    if !started.is_empty() {
        ctx.changed();
    }
    Ok(())
}

/// Écrit la raison de l'attente d'un nœud prêt, seulement si elle a changé (effacée au démarrage).
fn note_wait(ctx: &Ctx, db: &Connection, n: &GraphNode, reason: &str) {
    if n.message.as_deref() == Some(reason) {
        return;
    }
    let done = db.execute(
        "UPDATE graph_nodes SET message = ?1 WHERE graph_id = ?2 AND node_id = ?3 AND state = ?4",
        params![reason, ctx.graph, n.id, NodeState::Ready],
    );
    if done.is_ok() {
        ctx.changed();
    }
}

fn spawn_node(ctx: &Ctx, node: String) {
    ctx.runner.active.lock().unwrap().insert(node.clone());
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name(format!("noeud-{node}"))
        .spawn(move || {
            // Un verrou passager de la base ne met pas le nœud en attente d'une décision.
            let _patient = patient();
            let result = run_node(&ctx, &node);
            let taken = ctx.runner.taken.lock().unwrap().remove(&node);
            let stopped = ctx.runner.stopped.lock().unwrap().remove(&node);
            if taken {
                let _ = ctx.block(&node, AlertKind::Action, TAKEN_OVER);
            } else if stopped {
                let _ = ctx.block(&node, AlertKind::Action, STOPPED);
            } else if let Err(e) = result
                && !e.is_cancelled()
            {
                let _ = ctx.block(&node, AlertKind::Error, &e.to_string());
            }
            release_node_builds(&ctx, &node);
            ctx.runner.pids.lock().unwrap().remove(&node);
            ctx.runner.ended(&node);
            release(&ctx.root, ctx.graph);
            ctx.changed();
        });
}

const STOPPED: &str = "Agent arrêté à votre demande. Son travail reste dans son worktree : \
« Relancer » reprend sa session, « Repartir de zéro » recrée le worktree depuis l'état intégré.";

/// Arrête tout de suite l'agent d'un nœud (le nœud attend ensuite une décision). Sans tour en
/// cours : rien.
pub(crate) fn stop_node(root: &Path, id: i64, node: &str) -> Result<bool> {
    let _lease = crate::lease::ensure(root)?;
    let Some(runner) = existing_runner(root, id) else {
        return Ok(false);
    };
    let Some(pid) = runner.pids.lock().unwrap().get(node).copied() else {
        return Ok(false);
    };
    runner.stopped.lock().unwrap().insert(node.to_string());
    crate::platform::stop_agent(pid);
    Ok(true)
}

pub async fn graph_node_stop(core: &Core, root: &str, id: i64, node: String) -> Result<bool> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    let stopped = blocking(move || stop_node(&root, id, &node)).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(stopped)
}

/// Supprime les worktrees et branches `agent/*` des nœuds d'un graphe (travail non intégré
/// perdu) ; renvoie leur nombre.
pub(crate) fn cleanup_graph(root: &Path, id: i64) -> Result<usize> {
    let _lease = crate::lease::ensure(root)?;
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    let mut removed = 0;
    for n in &graph.nodes {
        if let Some(t) = &n.task_id {
            if crate::tasks::remove(root, t, true).is_ok() {
                removed += 1;
            }
            db.execute(
                "UPDATE graph_nodes SET task_id = NULL WHERE graph_id = ?1 AND node_id = ?2",
                params![id, n.id],
            )
            .map_err(sql)?;
            db.execute("DELETE FROM run_items WHERE task_id = ?1", [t])
                .map_err(sql)?;
        }
    }
    Ok(removed)
}

const TAKEN_OVER: &str = "Vous avez pris la main sur la session de l'agent. Une fois la session \
fermée, le nœud reprend : vérifications puis intégration du travail.";

/// Prendre la main sur l'agent d'un nœud : son tour en cours est arrêté (le nœud attend
/// l'utilisateur) pour que sa session s'ouvre dans un terminal. Sans tour en cours : rien. La suite
/// (attente de l'arrêt, reprise du nœud) est dans orchestrator/takeover.rs.
pub(crate) fn take_over(root: &Path, id: i64, node: &str) -> Result<bool> {
    let _lease = crate::lease::ensure(root)?;
    let Some(runner) = existing_runner(root, id) else {
        return Ok(false);
    };
    let Some(pid) = runner.pids.lock().unwrap().get(node).copied() else {
        return Ok(false);
    };
    runner.taken.lock().unwrap().insert(node.to_string());
    crate::platform::stop_agent(pid);
    Ok(true)
}

/// Fermeture d'IDEuh : les agents en cours sont arrêtés (leur travail reste dans les
/// worktrees ; les graphes reprendront par une vérification).
pub fn shutdown() {
    for ((root, id), runner) in RUNNERS.lock().unwrap().iter() {
        // Pause notée maintenant : le temps d'exécution du graphe s'arrête à la fermeture.
        if let Ok(db) = open_db(root) {
            let _ = set_status(&db, *id, GraphStatus::Paused, Some(INTERRUPTED));
        }
        runner.closing.store(true, Ordering::SeqCst);
        runner.stop.store(true, Ordering::SeqCst);
        runner.cancelled.store(true, Ordering::SeqCst);
        for pid in runner.pids.lock().unwrap().values() {
            crate::platform::stop_agent(*pid);
        }
        cancel_reviews(root, *id);
    }
}

/// Relectures de sécurité en cours dans le graphe : annulées, leur `claude` tuée. Non inscrites
/// parmi les pids du nœud, elles ne le seraient pas sans cela.
fn cancel_reviews(root: &Path, id: i64) {
    let Ok(db) = open_db(root) else { return };
    let Ok(mut stmt) = db.prepare("SELECT node_id FROM graph_nodes WHERE graph_id = ?1 AND state = 'reviewing'") else {
        return;
    };
    let nodes: Vec<String> = stmt
        .query_map([id], |r| r.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    for node in nodes {
        crate::tasks::verify::task_verify_cancel(crate::tasks::verify::node_gate_key(root, id, &node));
    }
}

/// Fin du journal des vérifications d'un nœud : étapes,
/// gates et leur sortie, écrit au fil de l'eau (voir `gates::live_mark`).
pub async fn graph_node_live(core: &Core, root: &str, id: i64, node: String) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || {
        use rusqlite::OptionalExtension;
        let task: Option<String> = crate::tasks::open_db(&root)?
            .query_row(
                "SELECT task_id FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                rusqlite::params![id, node],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?
            .flatten();
        let key = task.map_or_else(|| format!("{id}-{node}"), |t| format!("task-{t}"));
        Ok(live_tail(&crate::tasks::live_log(&root, &key)))
    })
    .await
}

/// Taille de la fin de journal renvoyée : de quoi suivre les dernières étapes.
const LIVE_TAIL: u64 = 400_000;

/// Fin d'un journal, à partir d'un début de ligne ; vide s'il n'existe pas.
fn live_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(LIVE_TAIL);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    match (start > 0, text.find('\n')) {
        (true, Some(i)) => text[i + 1..].to_string(),
        _ => text,
    }
}

/// Messages gardés dans le fil d'un agent.
const CHAT_LIMIT: usize = 600;

/// Conversation de l'agent d'un nœud (messages, outils et leurs résultats).
pub async fn graph_node_chat(
    core: &Core,
    root: &str,
    id: i64,
    node: String,
    since: Option<usize>,
) -> Result<Vec<ChatEntry>> {
    let root = guard::check(core, root)?;
    blocking(move || agent::node_chat(&root, id, &node, CHAT_LIMIT, since.unwrap_or(0))).await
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

const INTERRUPTED: &str = "Exécution interrompue (IDEuh fermé) : reprenez quand vous voulez.";

/// Dernier signe de vie d'un graphe (secondes) : événement, appel à un agent, ou écriture
/// dans le journal d'un agent.
fn last_activity(root: &Path, db: &Connection, graph: i64) -> Result<Option<i64>> {
    let logs = agent::logs_dir(root);
    let prefix = format!("graph-{graph}-");
    let log_time = std::fs::read_dir(&logs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|e| e.metadata().and_then(|m| m.modified()).ok())
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .max();
    let recorded: Option<i64> = db
        .query_row(
            "SELECT MAX(at) FROM (
             SELECT MAX(at) AS at FROM graph_events WHERE graph_id = ?1
             UNION ALL
             SELECT MAX(COALESCE(ended_at, started_at)) / 1000 FROM turns WHERE graph_id = ?1)",
            [graph],
            |r| r.get(0),
        )
        .map_err(sql)?;
    Ok(recorded.max(log_time))
}

/// Agents d'un graphe restés en vie après un plantage d'IDEuh (groupe noté en base) : arrêtés,
/// pour qu'une reprise ne lance pas un second agent sur la même session. Seuls les processus
/// qui travaillent encore dans un worktree du projet sont visés.
fn kill_orphans(root: &Path, db: &Connection, graph: i64) -> Result<()> {
    let pids: Vec<u32> = db
        .prepare("SELECT pid FROM graph_nodes WHERE graph_id = ?1 AND pid IS NOT NULL")
        .and_then(|mut s| {
            s.query_map([graph], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(sql)?;
    // Ancien dossier compris : la migration y laisse un worktree où un processus travaille encore.
    let worktrees = crate::tasks::worktree_dirs(root);
    for pid in pids {
        let cwd = crate::platform::proc_cwd(pid);
        if cwd.is_some_and(|c| worktrees.iter().any(|w| c.starts_with(w))) {
            crate::platform::terminate(pid);
        }
    }
    db.execute("UPDATE graph_nodes SET pid = NULL WHERE graph_id = ?1", [graph])
        .map_err(sql)?;
    Ok(())
}

/// Graphes « en cours » sans exécution (IDEuh fermé entre-temps) : mis en pause, leurs nœuds
/// interrompus reviennent à « prête » (ils reprendront par une vérification de leur travail).
///
/// Sans le bail du projet, rien n'est touché : ces graphes sont ceux d'une autre instance.
pub fn recover(root: &Path) -> Result<()> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(());
    }
    let Some(_lease) = crate::lease::pin(root) else {
        return Ok(());
    };
    recover_held(root)
}

/// [`recover`] pour l'appelant qui tient le bail (reprise d'un bail, voir lease.rs).
pub(crate) fn recover_held(root: &Path) -> Result<()> {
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
        // Plantage (pas de pause notée à la fermeture) : la pause datera de la dernière
        // activité connue, pas de la réouverture.
        let last = last_activity(root, &db, id)?;
        kill_orphans(root, &db, id)?;
        crate::turns::interrupt_open(&db, id)?;
        let interrupted = db.execute(&interrupt_sql(), [id]).map_err(sql)?;
        let status: GraphStatus = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)?;
        if status == GraphStatus::Running || interrupted > 0 {
            set_status(&db, id, GraphStatus::Paused, Some(INTERRUPTED))?;
            if status == GraphStatus::Running
                && let Some(at) = last
            {
                db.execute(
                    "UPDATE graph_events SET at = ?1 WHERE id = ?2",
                    params![at, db.last_insert_rowid()],
                )
                .map_err(sql)?;
            }
        }
    }
    Ok(())
}

pub async fn graph_run(core: &Core, root: &str, id: i64) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    let settings = core.settings.get();
    let c = core.clone();
    blocking(move || start(&c, &root, id, &settings)).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(())
}

/// Pause : plus aucun nœud ne démarre ; les agents en cours finissent leur tour.
/// Pause : tout s'arrête tout de suite (agents, vérifications), comme à la fermeture
/// d'IDEuh, et reprend là où c'en était : chaque agent retrouve sa session, un travail déjà
/// vérifié n'est pas revérifié. De quoi éteindre la machine entre-temps.
///
/// Renvoie `true` si l'arrêt des vérifications est confirmé (plus aucune ne tourne) ; `false` :
/// il est en cours ou non confirmé, et le message du graphe le dit.
pub(crate) fn pause(root: &Path, id: i64) -> Result<bool> {
    pause_waiting(root, id, VERIFY_STOP_WAIT)
}

/// [`pause`] avant une extinction. Un graphe annulé, terminé ou déjà en pause est laissé tel quel,
/// sauf si une pause de quota y laisse finir des agents : ils sont arrêtés.
///
/// Renvoie si l'arrêt est confirmé et, si le graphe était en cours ou en pause de quota, l'événement
/// de cette pause, à donner à [`resume_after_power_off`] si la machine reste allumée.
pub(crate) fn pause_for_power_off(root: &Path, id: i64) -> Result<(bool, Option<i64>)> {
    pause_if(root, id, VERIFY_STOP_WAIT, holds_power_off)
}

/// Le graphe est à arrêter avant une extinction (voir [`pause_for_power_off`]).
fn holds_power_off(status: GraphStatus, runner: Option<&Runner>) -> bool {
    match status {
        GraphStatus::Running => true,
        GraphStatus::Paused => {
            runner.is_some_and(|r| !r.closing.load(Ordering::SeqCst) && !r.active.lock().unwrap().is_empty())
        }
        _ => false,
    }
}

/// Le graphe tourne-t-il encore, ou de nouveau, après [`pause_for_power_off`] ? Illisible, il compte
/// comme tel.
pub(crate) fn runs_before_power_off(root: &Path, id: i64) -> bool {
    let status = open_db(root).and_then(|db| {
        db.query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)
    });
    status.map_or(true, |status| {
        holds_power_off(status, existing_runner(root, id).as_deref())
    })
}

/// Attend, jusqu'à `deadline`, que les vérifications d'un graphe dont la pause n'a pas été
/// confirmée sortent. `true` si plus aucune ne tourne ; `false` si elles tournent encore ou si le
/// graphe ne se lit pas (rien ne peut alors être confirmé).
pub(crate) fn wait_stopped(root: &Path, id: i64, deadline: Instant) -> bool {
    let Ok(db) = open_db(root) else { return false };
    let Ok(graph) = load_graph(&db, id) else { return false };
    let keys = verification_keys(root, id, &graph, false);
    loop {
        if !crate::tasks::verify::is_running(&keys) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// [`pause`] avec un délai d'attente de l'arrêt explicite (les tests le fixent).
fn pause_waiting(root: &Path, id: i64, wait: Duration) -> Result<bool> {
    pause_if(root, id, wait, |_, _| true).map(|(stopped, _)| stopped)
}

/// Met le graphe en pause si `wanted` le veut, d'après son état lu sous le plan. Renvoie si l'arrêt
/// est confirmé (`false` si rien n'a été fait) et, si le graphe était en cours ou devait reprendre
/// seul (pause de quota, que cet arrêt lève), l'événement de la pause.
fn pause_if(
    root: &Path,
    id: i64,
    wait: Duration,
    wanted: impl FnOnce(GraphStatus, Option<&Runner>) -> bool,
) -> Result<(bool, Option<i64>)> {
    let _lease = crate::lease::ensure(root)?;
    let db = open_db(root)?;
    let paused = paused_message(root, id).to_string();
    // Sous le plan : un passage de lancement en cours (il relit le statut puis insère ses fils)
    // finit d'abord. Le suivant voit la pause et ne démarre rien. L'arrêt des fils, lui, se fait
    // hors du plan, car il attend ; une reprise l'attend à son tour.
    let done = with_plan(root, id, || -> Result<Option<(Option<i64>, Option<Stopping>)>> {
        let status: GraphStatus = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .map_err(sql)?;
        let runner = existing_runner(root, id);
        if !wanted(status, runner.as_deref()) {
            return Ok(None);
        }
        set_status(&db, id, GraphStatus::Paused, Some(&paused))?;
        let quota = runner.as_ref().is_some_and(|r| r.quota_paused.load(Ordering::SeqCst));
        let event = (status == GraphStatus::Running || quota).then(|| db.last_insert_rowid());
        let stopping = runner.map(|runner| {
            runner.halt();
            Stopping::enter(root, id, runner)
        });
        Ok(Some((event, stopping)))
    })?;
    let Some((event, stopping)) = done else {
        return Ok((false, None));
    };
    let stopped = match stopping {
        Some(stopping) => stop_halted(&db, stopping, wait),
        None => stop_verifications(root, &db, id, false, wait),
    };
    if !stopped {
        let unconfirmed = with_integration_note(root, id, PAUSED_UNCONFIRMED);
        // La pause est posée : un message non écrit ne la fait pas passer pour un échec.
        if let Err(e) = db.execute(
            "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = 'paused'",
            params![unconfirmed, id],
        ) {
            eprintln!("[ideuh] message de pause du graphe {id} : {e}");
        }
        settle_stop(root, id, GraphStatus::Paused, false, unconfirmed, paused);
    }
    Ok((stopped, event))
}

/// Délai accordé en arrière-plan à un arrêt non confirmé pour aboutir.
const SETTLE_WAIT: Duration = Duration::from_secs(600);

/// Un arrêt de vérifications non confirmé se poursuit en arrière-plan : s'il aboutit, le message
/// « non confirmé » est remplacé par `confirmed`, mais seulement si le graphe est toujours dans le
/// statut `status` et porte encore ce message (une reprise ou une autre décision a pu passer).
/// `integration` : les gates d'intégration du graphe sont arrêtées aussi (annulation).
/// Attente seule : l'appelant a déjà demandé l'annulation, la redemander ici viserait les
/// vérifications d'une reprise.
fn settle_stop(root: &Path, id: i64, status: GraphStatus, integration: bool, unconfirmed: String, confirmed: String) {
    let root = root.to_path_buf();
    let lease = crate::lease::pin(&root);
    std::thread::spawn(move || {
        let _lease = lease;
        let _patient = patient();
        #[cfg(test)]
        let _settled = Settled(root.clone(), id);
        let Ok(db) = open_db(&root) else { return };
        let Ok(graph) = load_graph(&db, id) else { return };
        let keys = verification_keys(&root, id, &graph, integration);
        let t0 = Instant::now();
        while crate::tasks::verify::is_running(&keys) {
            if t0.elapsed() > SETTLE_WAIT {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = db.execute(
            "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = ?3 AND message = ?4",
            params![confirmed, id, status.as_str(), unconfirmed],
        );
    });
}

/// Fils de [`settle_stop`] terminés (racine, graphe) : point de synchronisation des tests.
#[cfg(test)]
static SETTLED: Mutex<Vec<(PathBuf, i64)>> = Mutex::new(Vec::new());

/// Inscrit le fil de [`settle_stop`] dans [`SETTLED`] à sa sortie, quelle qu'elle soit.
#[cfg(test)]
struct Settled(PathBuf, i64);

#[cfg(test)]
impl Drop for Settled {
    fn drop(&mut self) {
        SETTLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((std::mem::take(&mut self.0), self.1));
    }
}

/// Note ajoutée au message de pause quand une intégration d'une tâche du graphe est en cours :
/// la pause ne l'arrête pas (elle finit ses gates, son résultat est repris à la reprise).
const INTEGRATION_NOTE: &str = "L'intégration en cours d'une tâche du graphe n'est pas arrêtée par la pause : \
ses gates vont jusqu'au bout et son résultat sera repris à la reprise.";

/// `message`, complété de [`INTEGRATION_NOTE`] si une gate d'intégration du graphe tourne.
pub(crate) fn with_integration_note(root: &Path, id: i64, message: &str) -> String {
    if integration_running(root, id) {
        format!("{message} {INTEGRATION_NOTE}")
    } else {
        message.to_string()
    }
}

/// Une gate d'intégration d'une tâche du graphe tourne-t-elle (la pause ne l'arrête pas) ?
pub(crate) fn integration_running(root: &Path, id: i64) -> bool {
    // Attend le registre des vérifications : jamais sous le plan.
    #[cfg(test)]
    assert_outside_plan("recherche d'une intégration en cours");
    crate::tasks::verify::is_running(&[crate::tasks::verify::integration_key(root, id)])
}

const UNCONFIRMED_NOTE: &str =
    "L'arrêt des vérifications en cours n'est pas encore confirmé (un gate peut tourner encore).";

/// Annule les vérifications du graphe (gates des tâches, des nœuds de vérification, de tests et
/// shell, et avec `integration` celles de l'intégration de ses tâches) et attend leur sortie
/// réelle. Renvoie `false` si le graphe ne peut pas être lu : rien ne peut alors être confirmé.
fn stop_verifications(root: &Path, db: &Connection, id: i64, integration: bool, wait: Duration) -> bool {
    let Ok(graph) = load_graph(db, id) else {
        return false;
    };
    crate::tasks::cancel_and_wait(&verification_keys(root, id, &graph, integration), wait)
}

/// Clés, dans le registre des vérifications, de tout ce que le graphe peut faire tourner : la
/// vérification d'une tâche de ses nœuds agent, les gates des nœuds de vérification, de tests et
/// shell, et avec `integration` les gates de l'intégration de ses tâches dans le run (que seule
/// l'annulation arrête : la pause les laisse finir et le dit, voir [`INTEGRATION_NOTE`]).
fn verification_keys(root: &Path, id: i64, graph: &Graph, integration: bool) -> Vec<String> {
    graph
        .nodes
        .iter()
        .flat_map(|n| {
            let task = n.task_id.clone();
            let gate = matches!(
                n.kind,
                NodeKind::Check | NodeKind::Test | NodeKind::Shell | NodeKind::Security
            )
            .then(|| crate::tasks::verify::node_gate_key(root, id, &n.id));
            task.into_iter().chain(gate)
        })
        .chain(integration.then(|| crate::tasks::verify::integration_key(root, id)))
        .collect()
}

/// Délai accordé aux vérifications annulées pour sortir (arrêt de leur arbre de processus).
///
/// Attente bornée : pause et annulation (et leurs outils MCP) bloquent le fil appelant jusqu'à
/// ce délai, sans rien tenir pendant l'attente (ni verrou du graphe, ni connexion à transaction
/// ouverte). Au-delà, elles répondent « non confirmé ».
const VERIFY_STOP_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(30)
};

/// Arrête tout de suite les agents et vérifications en cours d'un graphe mis en pause
/// (par l'utilisateur, un point de pause ou un échec d'environnement commun) : leurs nœuds
/// redeviennent prêts, à reprendre. Les drapeaux sont déjà posés ([`Runner::halt`], sous le plan) et
/// ne sont pas reposés ici : une reprise a pu passer si elle s'est lassée d'attendre.
/// Renvoie `true` si plus aucune vérification du graphe ne tourne à la sortie.
fn stop_halted(db: &Connection, stopping: Stopping, wait: Duration) -> bool {
    for pid in stopping.runner.pids.lock().unwrap().values() {
        crate::platform::stop_agent(*pid);
    }
    // Vérifications en cours (gates des tâches et des nœuds de vérification) arrêtées aussi, et
    // attendues : sortie réelle.
    let stopped = stop_verifications(&stopping.root, db, stopping.id, false, wait);
    // Une fois les fils des nœuds sortis : leurs nœuds redeviennent prêts (à reprendre).
    let lease = crate::lease::pin(&stopping.root);
    std::thread::spawn(move || {
        // Gardé jusqu'au bout : une reprise attend que les nœuds soient remis en état.
        let Stopping { root, id, runner } = &stopping;
        let id = *id;
        // Bail retenu tant que ce fil écrit ; aucun : une autre instance pilote le projet.
        let Some(_lease) = lease else { return };
        let _patient = patient();
        let t0 = Instant::now();
        while !runner.active.lock().unwrap().is_empty() && t0.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if let Ok(db) = open_db(root) {
            let paused = db
                .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| {
                    r.get::<_, GraphStatus>(0)
                })
                .is_ok_and(|s| s == GraphStatus::Paused);
            if paused {
                let _ = db.execute(&interrupt_sql(), [id]);
            }
        }
    });
    stopped
}

const PAUSED_UNCONFIRMED: &str = "En pause : l'arrêt des vérifications en cours n'est pas encore confirmé \
(un gate peut tourner encore) ; il se poursuit en arrière-plan. Les agents reprendront là où ils en étaient.";

const CANCELLED_UNCONFIRMED: &str =
    "Exécution annulée ; l'arrêt des vérifications en cours n'est pas confirmé (un gate peut tourner encore).";

const PAUSED: &str = "En pause : les agents et vérifications en cours sont arrêtés ; ils reprendront là \
où ils en étaient (vous pouvez fermer IDEuh et éteindre la machine).";

/// Pause confirmée pendant qu'une intégration d'une tâche du graphe tourne : les vérifications
/// ne sont pas toutes sorties, l'intégration se termine.
const PAUSED_INTEGRATING: &str = "En pause : les agents sont arrêtés ; l'intégration en cours d'une tâche \
du graphe n'est pas arrêtée par la pause et se termine, son résultat sera repris à la reprise. Les agents \
reprendront là où ils en étaient.";

/// Message d'une pause confirmée : [`PAUSED_INTEGRATING`] plutôt que [`PAUSED`] (« vérifications
/// arrêtées ») tant qu'une intégration du graphe tourne.
fn paused_message(root: &Path, id: i64) -> &'static str {
    if integration_running(root, id) {
        PAUSED_INTEGRATING
    } else {
        PAUSED
    }
}

pub async fn graph_pause(core: &Core, root: &str, id: i64) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    blocking(move || pause(&root, id)).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(())
}

/// Annulation : les agents en cours sont arrêtés ; tâches et branche d'intégration restent
/// (sauf `cleanup` : worktrees et branches des nœuds supprimés).
///
/// Renvoie `true` si plus aucune vérification du graphe ne tourne ; `false` : leur arrêt n'est
/// pas confirmé (le message du graphe le dit).
pub(crate) fn cancel(root: &Path, id: i64, cleanup: bool) -> Result<bool> {
    cancel_waiting(root, id, cleanup, VERIFY_STOP_WAIT)
}

/// [`cancel`] avec un délai d'attente de l'arrêt explicite (les tests le fixent).
fn cancel_waiting(root: &Path, id: i64, cleanup: bool, wait: Duration) -> Result<bool> {
    let _lease = crate::lease::ensure(root)?;
    let db = open_db(root)?;
    // Sous le plan, comme la pause : un passage de lancement en cours finit d'abord (ses nœuds sont
    // arrêtés ensuite), le suivant voit l'annulation et ne démarre rien.
    let runner = with_plan(root, id, || -> Result<Option<Arc<Runner>>> {
        let runner = existing_runner(root, id);
        if let Some(runner) = &runner {
            runner.stop.store(true, Ordering::SeqCst);
            runner.cancelled.store(true, Ordering::SeqCst);
        }
        db.execute(&interrupt_sql(), [id]).map_err(sql)?;
        set_status(&db, id, GraphStatus::Cancelled, Some("Exécution annulée."))?;
        Ok(runner)
    })?;
    if let Some(runner) = runner {
        for pid in runner.pids.lock().unwrap().values() {
            crate::platform::stop_agent(*pid);
        }
    }
    // Les vérifications en cours (intégration de ses tâches comprise) sont annulées aussi,
    // puis attendues : sortie réelle.
    let stopped = stop_verifications(root, &db, id, true, wait);
    if !stopped {
        db.execute(
            "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = 'cancelled'",
            params![CANCELLED_UNCONFIRMED, id],
        )
        .map_err(sql)?;
        settle_stop(
            root,
            id,
            GraphStatus::Cancelled,
            true,
            CANCELLED_UNCONFIRMED.to_string(),
            "Exécution annulée.".to_string(),
        );
    }
    if cleanup {
        // Les agents arrêtés lâchent leurs worktrees.
        let t0 = Instant::now();
        while existing_runner(root, id).is_some_and(|r| !r.active.lock().unwrap().is_empty())
            && t0.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(200));
        }
        cleanup_graph(root, id)?;
    }
    Ok(stopped)
}

pub async fn graph_cancel(core: &Core, root: &str, id: i64, cleanup: Option<bool>) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    blocking(move || cancel(&root, id, cleanup.unwrap_or(false))).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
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
        /// Repartir de zéro : nouveau worktree depuis l'état intégré, tentatives remises à 0.
        Reset = "reset",
        /// Annuler la montée : retire le relais en attente d'accord, le nœud précédent reste arrêté.
        CancelClimb = "cancel_climb",
    }
}

/// Décision sur un nœud arrêté (refusée si le nœud tourne encore). Renvoie `true` quand le
/// travail validé à la main part à l'intégration : l'appelant lance alors la file et le suivi
/// du nœud (`start_integration`), graphe en pause ou non.
///
/// Le travail git (commit et ouverture du run pour « done », suppression du worktree pour « reset »)
/// se fait hors du plan, qu'il retiendrait longtemps : le nœud est réservé pendant ce temps
/// ([`Reserved`]), puis tout est relu et écrit sous le plan. Pour « done », la mise en file et l'état
/// du nœud s'écrivent dans une même transaction : l'un ne va jamais sans l'autre.
pub(crate) fn node_action(root: &Path, id: i64, node: &str, action: NodeAction) -> Result<bool> {
    let _lease = crate::lease::ensure(root)?;
    wait_finishing(root, id, node);
    if !matches!(action, NodeAction::Done | NodeAction::Reset) {
        return with_plan(root, id, || {
            refuse_active(root, id, node)?;
            node_action_held(root, id, node, action, None)
        });
    }
    let (n, _reserved) = with_plan(root, id, || -> Result<(GraphNode, Reserved)> {
        let graph = load_graph(&open_db(root)?, id)?;
        let n = decidable(&graph, node, action)?;
        let mut nodes = vec![node.to_string()];
        if action == NodeAction::Reset {
            // Ses relais travailleraient dans le worktree supprimé : ils ne partent pas non plus.
            nodes.extend(escalate::relays_after(&graph, node)?.iter().map(|r| r.id.clone()));
        }
        Ok((n, Reserved::take(root, id, nodes)?))
    })?;
    let validated = if action == NodeAction::Done {
        Some(hand_validated(root, &n)?)
    } else {
        if let Some(t) = &n.task_id {
            #[cfg(test)]
            assert_outside_plan("suppression d'un worktree");
            crate::tasks::remove(root, t, true)?;
        }
        None
    };
    with_plan(root, id, || node_action_held(root, id, node, action, validated))
}

/// Nœuds tenus le temps d'une décision qui travaille hors du plan : comptés comme lancés, ils ne
/// démarrent pas, ne s'éditent pas et refusent toute autre décision.
///
/// Autres effets, tant que la réservation dure (le temps du commit ou de la suppression) :
/// - chaque nœud réservé occupe une place de parallélisme ([`launch`]), et ses verrous de fichiers
///   retiennent les nœuds prêts qui les recouvrent ;
/// - la remise en état d'une pause ([`stop_halted`]) et la reprise qui la suit ([`start`]) attendent
///   qu'elle se termine, comme elles attendent le fil d'un nœud : 60 s au plus, puis elles continuent ;
/// - l'exécution n'est pas libérée ([`release`]) et le projet compte comme actif ([`has_activity`]).
struct Reserved {
    root: PathBuf,
    id: i64,
    runner: Arc<Runner>,
    nodes: Vec<String>,
}

impl Reserved {
    /// Plan tenu par l'appelant : aucun de ces nœuds ne démarre entre le contrôle et la réservation.
    fn take(root: &Path, id: i64, nodes: Vec<String>) -> Result<Self> {
        // Inscrits en tenant les exécutions : celle-ci ne peut pas être libérée entre les deux.
        let mut runners = RUNNERS.lock().unwrap();
        let runner = runners.entry((root.to_path_buf(), id)).or_default().clone();
        {
            let mut active = runner.active.lock().unwrap();
            if nodes.iter().any(|n| active.contains(n)) {
                return Err(Error::msg(NODE_ACTIVE));
            }
            active.extend(nodes.iter().cloned());
        }
        Ok(Reserved {
            root: root.to_path_buf(),
            id,
            runner,
            nodes,
        })
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.runner.active.lock().unwrap().retain(|n| !self.nodes.contains(n));
        release(&self.root, self.id);
    }
}

const NODE_ACTIVE: &str = "ce nœud est en cours d'exécution";

/// Attente maximale de la fin d'un fil dont le nœud est déjà arrivé.
const FINISHING_WAIT: Duration = Duration::from_secs(10);

/// Attend la fin du fil d'un nœud dont l'état d'arrivée est déjà écrit : l'utilisateur voit le nœud
/// arrêté et peut décider aussitôt, alors que son fil a encore l'alerte et le ménage à faire. Un nœud
/// qui travaille, ou réservé par une autre décision, n'est pas attendu : il reste refusé. À appeler
/// hors du plan, dont ce fil peut avoir besoin pour finir.
fn wait_finishing(root: &Path, id: i64, node: &str) {
    #[cfg(test)]
    assert_outside_plan("attente de la fin d'un nœud");
    let t0 = Instant::now();
    while existing_runner(root, id).is_some_and(|r| r.finishing.lock().unwrap().contains(node))
        && t0.elapsed() < FINISHING_WAIT
    {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Refuse une décision sur un nœud dont le fil est lancé, ou déjà réservé par une autre décision.
fn refuse_active(root: &Path, id: i64, node: &str) -> Result<()> {
    if active_nodes(root, id).contains(node) {
        return Err(Error::msg(NODE_ACTIVE));
    }
    Ok(())
}

/// Travail validé à la main hors du plan ([`hand_validated`]).
struct Validated {
    /// État du nœud avant ce travail.
    before: NodeState,
    /// Message à écrire.
    message: Option<&'static str>,
    /// Mise en file à écrire avec l'état « integrating » ; sans elle, rien à intégrer : « merged ».
    entry: Option<crate::integration::QueueEntry>,
}

/// Le nœud, s'il peut recevoir cette décision.
fn decidable(graph: &Graph, node: &str, action: NodeAction) -> Result<GraphNode> {
    let n = node_of(graph, node)?;
    let relaunch = matches!(action, NodeAction::Retry | NodeAction::Reset);
    if n.state == NodeState::Escalated && !relaunch && action != NodeAction::CancelClimb {
        // Un nœud relayé n'a plus de décision à recevoir : c'est son relais qui porte la tâche.
        let relay = graph
            .nodes
            .iter()
            .find(|r| r.climb.as_ref().is_some_and(|c| c.from == n.id))
            .map_or_else(
                || "son nœud relais".to_string(),
                |r| format!("le nœud relais « {} »", r.id),
            );
        return Err(Error::msg(format!(
            "le nœud « {node} » a passé le relais à un palier supérieur : « {} » est à faire sur {relay}",
            action.as_str(),
        )));
    }
    if action == NodeAction::Reset && n.state == NodeState::Merged {
        return Err(Error::msg("ce nœud est déjà intégré"));
    }
    Ok(n)
}

/// Écriture d'une décision ([`node_action`]), plan tenu par l'appelant : tout est relu ici.
/// `validated` : travail déjà fait hors du plan pour « done ».
fn node_action_held(
    root: &Path,
    id: i64,
    node: &str,
    action: NodeAction,
    validated: Option<Validated>,
) -> Result<bool> {
    let db = open_db(root)?;
    // « Terminé » écrit la file et le nœud ensemble. Écriture réservée dès la lecture : ce qui est relu
    // ici ne change plus avant d'être écrit. Un refus ou une erreur annule tout.
    let tx = if action == NodeAction::Done {
        Some(Transaction::new_unchecked(&db, TransactionBehavior::Immediate).map_err(sql)?)
    } else {
        None
    };
    let graph = load_graph(&db, id)?;
    let n = decidable(&graph, node, action)?;
    if action == NodeAction::CancelClimb {
        escalate::cancel_climb(&db, &graph, &n)?;
        return Ok(false);
    }
    let mut message = None;
    let mut queued = false;
    let state = match action {
        NodeAction::Retry => {
            // Un relais dont le fil vient d'être lancé est encore « prêt » en base.
            for relay in escalate::relays_after(&graph, node)? {
                refuse_active(root, id, &relay.id)?;
            }
            escalate::drop_relays(&db, &graph, &n)?;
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
        NodeAction::Done => {
            let Some(done) = validated else {
                return Err(Error::msg("travail validé à la main non préparé"));
            };
            // La file d'intégration ou une annulation a pu changer le nœud pendant ce travail.
            if n.state != done.before {
                return Err(Error::msg(format!(
                    "« {node} » a changé d'état pendant la validation ({}) : relisez-le avant de décider",
                    n.state.as_str()
                )));
            }
            message = done.message;
            if let Some(entry) = &done.entry {
                crate::integration::queue_held(&db, entry)?;
                queued = true;
                NodeState::Integrating
            } else {
                NodeState::Merged
            }
        }
        NodeAction::Skip => NodeState::Skipped,
        NodeAction::Reject => NodeState::Failed,
        NodeAction::CancelClimb => unreachable!("traité plus haut"),
        NodeAction::Reset => {
            escalate::drop_relays(&db, &graph, &n)?;
            if let Some(t) = &n.task_id {
                db.execute("DELETE FROM run_items WHERE task_id = ?1", [t])
                    .map_err(sql)?;
            }
            db.execute(
                "UPDATE graph_nodes SET task_id = NULL, attempts = 0, output = NULL, review = NULL,
                        instruction = NULL WHERE graph_id = ?1 AND node_id = ?2",
                params![id, node],
            )
            .map_err(sql)?;
            NodeState::Ready
        }
    };
    if n.kind == NodeKind::Shutdown && state == NodeState::Ready {
        // Avant l'écriture : la surveillance ne voit jamais le nœud prêt sans qu'il compte.
        crate::power::arm_node(root, id, node);
    }
    db.execute(
        "UPDATE graph_nodes SET state = ?1, message = ?2 WHERE graph_id = ?3 AND node_id = ?4",
        params![state, message, id, node],
    )
    .map_err(sql)?;
    if action == NodeAction::Reject {
        pause_point::forget_rejected(&db, id, node)?;
    }
    log_event(&db, id, Some(node), action.as_str(), "décision de l'utilisateur")?;
    if let Some(tx) = tx {
        tx.commit().map_err(sql)?;
    }
    Ok(queued)
}

/// « Terminé » sur un nœud : pour une tâche avec worktree, le travail validé à la main est
/// commité ici, puis mis dans la file d'intégration du run par [`node_action_held`], avec l'état du
/// nœud (les gates de l'agent ne sont pas relancées, celles de l'intégration oui). Le nœud passe `integrating` (graphe en pause ou non)
/// et n'est `merged` qu'une fois réellement fusionnée (voir [`follow_integration`]). Sans travail
/// à intégrer, ou sans dépôt, `merged` tout de suite. Worktree supprimé alors que sa branche a
/// des commits : refusé, rien n'est déclaré intégré à tort. Tout est vérifié avant le commit :
/// un refus de la file ne laisse pas un travail commité sur un nœud inchangé. Hors du plan : git
/// peut durer.
fn hand_validated(root: &Path, n: &GraphNode) -> Result<Validated> {
    #[cfg(test)]
    assert_outside_plan("validation du travail à la main");
    use crate::tasks::worktree::{WorkCommit, commit_work};
    let nothing = |message| {
        Ok(Validated {
            before: n.state,
            message,
            entry: None,
        })
    };
    let Some(task_id) = n.task_id.as_deref().filter(|_| n.kind.uses_repo()) else {
        return nothing(None);
    };
    let db = &open_db(root)?;
    let row = crate::tasks::find(db, task_id)?;
    let (workdir, sub) = crate::tasks::repo_paths(root, &row.repo)?;
    let task = crate::tasks::info(db, root, (&workdir, &sub), &row);
    if !task.exists {
        if task.ahead == 0 {
            return nothing(Some("rien à intégrer"));
        }
        return Err(Error::msg(format!(
            "le worktree de « {} » n'existe plus, alors que sa branche a {} commit(s) non intégré(s) : \
             rien n'a été intégré. Restaurez le worktree (git worktree add) puis validez à nouveau.",
            task.title, task.ahead
        )));
    }
    if task.ahead == 0 && task.uncommitted == 0 {
        return nothing(Some("rien à intégrer"));
    }
    if crate::integration::item_status(root, task_id)? == Some(crate::integration::ItemStatus::Integrated) {
        return Err(Error::msg(format!("« {} » est déjà intégrée au run", task.title)));
    }
    if task.uncommitted > 0 {
        // Même règle que les commits de tâche existants : `git add -A`, fichiers ignorés exclus,
        // tout le reste du worktree est embarqué.
        let wt = Path::new(&task.worktree);
        let msg = format!("{} (travail validé à la main)", task.title);
        if let WorkCommit::Unresolved(why) = commit_work(wt, &msg)? {
            return Err(Error::msg(why));
        }
    }
    Ok(Validated {
        before: n.state,
        message: Some("Validée à la main : travail commité, intégration en cours dans le run"),
        entry: Some(crate::integration::prepare_entry(root, task_id)?),
    })
}

/// Fin du suivi d'une intégration lancée à la main. Un nœud bloqué attend une décision : il
/// est consigné comme tel (`blocked`), pour que `graph_wait` le signale comme nouveau.
pub(crate) fn end_integration(
    root: &Path,
    id: i64,
    node: &str,
    state: NodeState,
    message: Option<String>,
) -> Result<()> {
    let db = open_db(root)?;
    // Garde sur l'état : une décision prise entre-temps n'est pas écrasée.
    let n = db
        .execute(
            "UPDATE graph_nodes SET state = ?1, message = ?2
             WHERE graph_id = ?3 AND node_id = ?4 AND state = 'integrating'",
            params![state, message, id, node],
        )
        .map_err(sql)?;
    if n == 0 {
        return Ok(());
    }
    if state == NodeState::Merged
        && let Some(task) = node_of(&load_graph(&db, id)?, node)?.task_id
    {
        crate::tasks::lifecycle::release_builds(root, &task);
    }
    if state == NodeState::Blocked {
        let why = message.as_deref().unwrap_or_default();
        let text = format!("intégration du travail validé à la main bloquée : {why}");
        log_event(&db, id, Some(node), "blocked", &text)
    } else {
        log_event(
            &db,
            id,
            Some(node),
            "integration",
            "intégration du travail validé à la main terminée",
        )
    }
}

/// Suit l'intégration d'un nœud validé à la main jusqu'à son terme, même graphe en pause : le
/// nœud passe `merged`, ou `blocked` (message de la file) si la fusion ou les vérifications
/// échouent. S'arrête si le nœud n'est plus `integrating` (décision de l'utilisateur, reprise).
fn follow_integration(core: Core, root: PathBuf, id: i64, node: String) {
    std::thread::spawn(move || {
        use crate::integration::ItemStatus;
        let _patient = patient();
        let end = |state: NodeState, message: Option<String>| end_integration(&root, id, &node, state, message);
        let run = || -> Result<()> {
            loop {
                // Aucune écriture sans le bail : repris par une autre instance, elle suit le nœud.
                let Some(_lease) = crate::lease::pin(&root) else {
                    return Ok(());
                };
                let db = open_db(&root)?;
                let graph = load_graph(&db, id)?;
                let n = node_of(&graph, &node)?;
                let Some(task_id) = n.task_id.as_deref().filter(|_| n.state == NodeState::Integrating) else {
                    return Ok(());
                };
                match crate::integration::item_status(&root, task_id)? {
                    Some(s) if s.is_pending() => {}
                    Some(ItemStatus::Integrated) => return end(NodeState::Merged, None),
                    Some(_) => {
                        let why = crate::integration::item_message(&root, task_id)?;
                        return end(NodeState::Blocked, Some(why));
                    }
                    None => {
                        return end(
                            NodeState::Blocked,
                            Some("Tâche absente de la file d'intégration".into()),
                        );
                    }
                }
                drop(db);
                std::thread::sleep(TICK);
            }
        };
        if let Err(e) = run() {
            eprintln!("[ideuh] suivi de l'intégration du nœud {node} : {e}");
        }
        emit_changed(&core, &root, id);
    });
}

/// Lance la file d'intégration après un « done » mis en file, et suit le nœud jusqu'au bout.
pub(crate) fn start_integration(core: &Core, root: &Path, id: i64, node: &str) {
    let settings = core.settings.get();
    crate::integration::spawn_worker(core.clone(), root.to_path_buf(), settings);
    follow_integration(core.clone(), root.to_path_buf(), id, node.to_string());
}

pub async fn graph_node_action(core: &Core, root: &str, id: i64, node: String, action: NodeAction) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    let r = root.clone();
    let name = node.clone();
    let queued = blocking(move || node_action(&r, id, &node, action)).await?;
    if queued {
        start_integration(core, &root, id, &name);
    }
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistants::AssistantId;
    use crate::core::testing::core_in;
    #[cfg(unix)]
    use crate::orchestrator::VerifyMode;
    use crate::orchestrator::{Lock, PlannedTask, Risk};
    use crate::platform::{Canonicalize, Slash};

    /// Graphe de nœuds agent tenus par un faux assistant (un script, sans modèle), dont la seule
    /// place de vérification est prise par « un autre projet » (rendue avec la valeur). La gate
    /// du projet et les `checks` écrivent dans `gates` ; la consigne de chaque agent est gardée.
    #[cfg(unix)]
    struct Fake {
        root: PathBuf,
        out: PathBuf,
        id: i64,
        core: Core,
        settings: Settings,
    }

    /// L'agent d'un nœud écrit `casse`, celui d'une correction `repare`.
    #[cfg(unix)]
    const BREAKS: &str = "case \"$0\" in *'en échec : '*) echo x > repare;; *) echo x > casse;; esac;";

    /// Relecteur qui note chacun de ses appels dans `reviews`, attend le fichier `release`, puis
    /// approuve (`OUT` est le dossier de sortie du test).
    #[cfg(unix)]
    const REVIEW_WAITS: &str = "echo relecture >> 'OUT/reviews'; while [ ! -e 'OUT/release' ]; do sleep 0.1; done; \
        echo '{\"verdict\":\"approve\",\"summary\":\"ok\",\"findings\":[]}'";

    #[cfg(unix)]
    impl Fake {
        fn start(
            verify: VerifyMode,
            nodes: &[&str],
        ) -> (
            Self,
            crate::gates::SlotGuard<'static>,
            std::sync::MutexGuard<'static, ()>,
        ) {
            Self::with(verify, nodes, &[("projet", "true")], "")
        }

        /// Gates `gates` (nom, commande ; chacune note son nom dans `gates` avant), et `work` en plus
        /// dans le tour de chaque agent.
        fn with(
            verify: VerifyMode,
            nodes: &[&str],
            gates: &[(&str, &str)],
            work: &str,
        ) -> (
            Self,
            crate::gates::SlotGuard<'static>,
            std::sync::MutexGuard<'static, ()>,
        ) {
            Self::harness(verify, nodes, gates, work, None)
        }

        /// Relecture activée (`REVIEW_WAITS`), gates du projet `projet` seul.
        fn reviewed(
            verify: VerifyMode,
            nodes: &[&str],
        ) -> (
            Self,
            crate::gates::SlotGuard<'static>,
            std::sync::MutexGuard<'static, ()>,
        ) {
            Self::harness(verify, nodes, &[("projet", "true")], "", Some(REVIEW_WAITS))
        }

        /// [`Fake::with`], et `review` : script du relecteur déclaré (`OUT` : dossier de sortie) ;
        /// sans lui, la relecture est désactivée.
        fn harness(
            verify: VerifyMode,
            nodes: &[&str],
            gates: &[(&str, &str)],
            work: &str,
            review: Option<&str>,
        ) -> (
            Self,
            crate::gates::SlotGuard<'static>,
            std::sync::MutexGuard<'static, ()>,
        ) {
            let registry = crate::assistants::registry_lock();
            let root = std::env::temp_dir().join(format!("ideuh-verify-{}", uuid::Uuid::new_v4()));
            let out = root.with_extension("out");
            std::fs::create_dir_all(root.join(".ideuh")).unwrap();
            std::fs::create_dir_all(&out).unwrap();
            let lc = crate::git_cli::LOCAL_TIMEOUT;
            std::fs::write(root.join("README.md"), "x\n").unwrap();
            for a in [
                &["init", "-q", "-b", "main"][..],
                &["config", "user.email", "t@t"],
                &["config", "user.name", "T"],
                &["config", "commit.gpgsign", "false"],
                &["add", "README.md"],
                &["commit", "-qm", "init"],
            ] {
                crate::git_cli::git(&root, a, lc).unwrap();
            }
            let toml: String = gates
                .iter()
                .map(|(name, command)| {
                    let log = format!("echo {name} >> '{}/gates'", out.display());
                    format!("[[gate]]\nname = \"{name}\"\ncommand = \"{log}; {command}\"\n")
                })
                .collect();
            std::fs::write(root.join(".ideuh/gates.toml"), toml).unwrap();
            // $0 : la consigne ; chaque agent écrit un fichier au nom de son worktree.
            let script = format!(
                "printf '%s' \"$0\" > '{0}/'\"$(basename \"$PWD\")\".prompt; echo x > \"$(basename \"$PWD\")\".txt; {work} echo fini",
                out.display()
            );
            let mut settings = Settings::default();
            settings.tasks.review = if review.is_some() {
                crate::settings::ReviewMode::Advisory
            } else {
                crate::settings::ReviewMode::Off
            };
            settings.tasks.serial_tests = true;
            settings.tasks.memory_max = String::new();
            settings.assistants.escalation = false;
            settings.assistants.correction_rungs = vec![0, 1];
            if review.is_some() {
                settings.assistants.review = AssistantId::stored("essai-verif").unwrap();
            }
            settings.assistants.custom = vec![crate::assistants::Declaration {
                id: "essai-verif".into(),
                name: "Essai".into(),
                binary: "/bin/sh".into(),
                stream: "text".into(),
                command: vec!["-c".into(), script, "{prompt}".into()],
                oneshot_command: review
                    .map(|s| vec!["-c".into(), s.replace("OUT", &out.display().to_string())])
                    .unwrap_or_default(),
                ..Default::default()
            }];
            let (core, _) = core_in(&root);
            core.assistants.declare(&settings.assistants.custom);
            let cfg = crate::orchestrator::GraphConfig {
                pause_at: 0,
                parallelism: 1,
                verify,
                executor: AssistantId::stored("essai-verif").unwrap(),
                autonomy: crate::tasks::Autonomy::Bypass,
                ..Default::default()
            };
            let db = open_db(&root).unwrap();
            db.execute(
                "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
                [serde_json::to_string(&cfg).unwrap()],
            )
            .unwrap();
            let id = db.last_insert_rowid();
            let fake = Self {
                root,
                out,
                id,
                core,
                settings,
            };
            nodes.iter().for_each(|n| fake.add(n));
            let held = crate::tasks::SLOTS.acquire(1, crate::gates::Owner::what("autre projet"));
            fake.run();
            (fake, held, registry)
        }

        /// Nœud agent ajouté au plan.
        fn add(&self, n: &str) {
            let mut task = node(n, &[]).task;
            task.goal = format!("écrire {n}");
            task.checks = vec![format!("echo check-{n} >> '{}/gates'", self.out.display())];
            let spec = serde_json::to_string(&task).unwrap();
            with_plan(&self.root, self.id, || {
                open_db(&self.root)
                    .unwrap()
                    .execute(
                        "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state)
                         VALUES (?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM graph_nodes), ?3, 'pending')",
                        params![self.id, n, spec],
                    )
                    .unwrap();
            });
        }

        fn run(&self) {
            start(&self.core, &self.root, self.id, &self.settings).unwrap();
        }

        fn graph(&self) -> Graph {
            load_graph(&open_db(&self.root).unwrap(), self.id).unwrap()
        }

        fn node(&self, id: &str) -> GraphNode {
            node_of(&self.graph(), id).unwrap()
        }

        /// Le graphe est fini, ou le nœud final attend une décision.
        fn wait_end(&self) -> GraphNode {
            let ended =
                wait_until(|| self.graph().status == GraphStatus::Done || self.node(FINAL).state == NodeState::Blocked);
            assert!(ended, "{:?}", self.states());
            self.node(FINAL)
        }

        /// Gates lancées, dans l'ordre.
        fn gates(&self) -> Vec<String> {
            self.read("gates").lines().map(String::from).collect()
        }

        fn states(&self) -> Vec<NodeState> {
            let db = open_db(&self.root).unwrap();
            let mut s = db
                .prepare("SELECT state FROM graph_nodes WHERE graph_id = ?1 ORDER BY position")
                .unwrap();
            s.query_map([self.id], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        }

        fn wait_all(&self, state: NodeState) {
            let t0 = Instant::now();
            while !self.states().iter().all(|s| *s == state) && t0.elapsed() < Duration::from_secs(90) {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(self.states().iter().all(|s| *s == state), "{:?}", self.states());
        }

        fn read(&self, file_end: &str) -> String {
            std::fs::read_dir(&self.out)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().ends_with(file_end))
                .map(|p| std::fs::read_to_string(p).unwrap())
                .collect()
        }

        fn end(self) {
            let _ = cancel(&self.root, self.id, false);
            let t0 = Instant::now();
            while has_activity(&self.root) && t0.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(100));
            }
            crate::test_util::remove_dir(self.root);
            crate::test_util::remove_dir(self.out);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_final_graph_integrates_without_any_gate_or_queue() {
        let (fake, held, _registry) = Fake::start(VerifyMode::Final, &["a"]);
        // La seule place de vérification reste prise : le nœud s'intègre quand même.
        assert!(
            wait_until(|| fake.node("a").state == NodeState::Merged),
            "{:?}",
            fake.states()
        );
        assert_eq!(fake.read("gates"), "", "ni gate du projet ni check lancé par IDEuh");
        let prompt = fake.read(".prompt");
        assert!(
            prompt.contains("à lancer et à faire passer") && prompt.contains("echo check-a"),
            "{prompt}"
        );
        // Le nœud final, ajouté au lancement, passe la gate du projet quand la place se libère.
        assert_eq!(fake.node(FINAL).depends, ["a"]);
        drop(held);
        fake.wait_all(NodeState::Merged);
        assert_eq!(fake.gates(), ["projet"]);
        fake.end();
    }

    #[cfg(unix)]
    const FINAL: &str = "verification-finale";

    /// Un nœud ajouté pendant la vérification finale : elle repart après lui, sans relancer les
    /// gates si l'arbre qu'elle vient de vérifier le contenait déjà. Une reprise non plus.
    #[cfg(unix)]
    #[test]
    fn the_final_check_follows_late_nodes_and_never_runs_twice_on_a_tree() {
        let (fake, held, _registry) = Fake::start(VerifyMode::Final, &["a"]);
        assert!(wait_until(|| fake.node(FINAL).state == NodeState::Verifying));
        fake.add("b");
        assert!(wait_until(|| fake.node("b").state == NodeState::Merged));
        drop(held);
        assert_eq!(fake.wait_end().state, NodeState::Merged);
        assert_eq!(fake.node(FINAL).depends, ["a", "b"]);
        assert_eq!(fake.gates(), ["projet"]);

        assert!(wait_until(|| existing_runner(&fake.root, fake.id).is_none()));
        let db = open_db(&fake.root).unwrap();
        set_status(&db, fake.id, GraphStatus::Paused, None).unwrap();
        set_state(&db, fake.id, FINAL, NodeState::Ready, None).unwrap();
        fake.run();
        assert_eq!(fake.wait_end().state, NodeState::Merged);
        assert_eq!(fake.gates(), ["projet"], "même arbre, mêmes gates");
        fake.end();
    }

    /// Échec de la vérification finale : toutes les gates passent quand même, la correction part
    /// seule avec tout le rapport, puis la vérification réussit et le run peut être fusionné.
    #[cfg(unix)]
    #[test]
    fn a_failed_final_check_is_corrected_then_passes() {
        let gates = [
            ("une", "echo SORTIE-UNE; test ! -e casse || test -e repare"),
            ("deux", "echo SORTIE-DEUX; test ! -e casse || test -e repare"),
        ];
        let (fake, held, _registry) = Fake::with(VerifyMode::Final, &["a"], &gates, BREAKS);
        drop(held);
        let last = fake.wait_end();
        assert_eq!(last.state, NodeState::Merged, "{:?}", last.message);
        let fix = fake.node("verification-finale-correction-1");
        assert_eq!(fix.state, NodeState::Merged);
        for part in ["SORTIE-UNE", "SORTIE-DEUX", "- a : ", "casse"] {
            assert!(fix.goal.contains(part), "{part} : {}", fix.goal);
        }
        assert_eq!(fake.graph().nodes.len(), 3, "une seule correction");
        // Vérification, base du run, puis vérification après la correction.
        assert_eq!(fake.gates(), ["une", "deux"].repeat(3));
        assert_eq!(crate::integration::merge_blocker(&fake.root, "").unwrap(), None);
        fake.end();
    }

    /// Corrections sans effet : pas plus que de paliers dans `correction_rungs`, puis le nœud attend
    /// l'utilisateur.
    #[cfg(unix)]
    #[test]
    fn corrections_stop_after_the_planned_count() {
        let (fake, held, _registry) = Fake::with(
            VerifyMode::Final,
            &["a"],
            &[("projet", "test ! -e casse")],
            "echo x > casse;",
        );
        drop(held);
        let last = fake.wait_end();
        assert_eq!(last.state, NodeState::Blocked);
        assert!(last.message.unwrap().contains("en échec sur l'état intégré : projet"));
        let fixes = fake
            .graph()
            .nodes
            .iter()
            .filter(|n| n.id.contains("-correction-"))
            .count();
        assert_eq!(fixes, 2);
        let refused = crate::integration::merge_blocker(&fake.root, "").unwrap().unwrap();
        assert!(refused.contains("manque : projet"), "{refused}");
        fake.end();
    }

    /// Erreur d'environnement, ou gate qui échoue aussi sur la base du run : une correction n'y peut
    /// rien, le nœud attend l'utilisateur avec la raison.
    #[cfg(unix)]
    #[test]
    fn nothing_to_correct_blocks_the_final_check() {
        for (command, reason) in [
            ("exit 127", "environnement"),
            ("test -e jamais", "aussi sur la base du run"),
        ] {
            let (fake, held, _registry) = Fake::with(VerifyMode::Final, &["a"], &[("projet", command)], "");
            drop(held);
            let last = fake.wait_end();
            assert_eq!(last.state, NodeState::Blocked);
            let message = last.message.unwrap();
            assert!(message.to_lowercase().contains(reason), "{message}");
            assert_eq!(fake.graph().nodes.len(), 2, "aucune correction");
            fake.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_node_being_verified_lets_the_next_one_start() {
        // Parallélisme 1 : le second agent part pendant que le premier attend ses gates.
        let (fake, held, _registry) = Fake::start(VerifyMode::Each, &["a", "b"]);
        fake.wait_all(NodeState::Verifying);
        assert_eq!(fake.read("gates"), "");
        drop(held);
        fake.wait_all(NodeState::Merged);
        assert!(fake.read("gates").contains("check-b"));
        fake.end();
    }

    /// Relecture activée, parallélisme 1 : le nœud relu garde sa place pendant la relecture. Le
    /// second nœud ne part pas, et ne relit pas à côté ; tous deux finissent une fois la relecture
    /// rendue.
    #[cfg(unix)]
    #[test]
    fn a_node_being_reviewed_keeps_its_place() {
        let (fake, held, _registry) = Fake::reviewed(VerifyMode::Each, &["a", "b"]);
        // Les deux nœuds vérifient, sans tenir de place : le second est parti pendant les gates du
        // premier. Quand elles réussissent, le premier relit ; le second, prêt, attend sa place.
        fake.wait_all(NodeState::Verifying);
        drop(held);
        assert!(
            wait_until(|| fake.read("reviews").lines().count() == 1),
            "{:?}",
            fake.states()
        );
        // Laisse le second nœud le temps de relire s'il le peut.
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(fake.read("reviews").lines().count(), 1, "deux relectures à la fois");
        assert_eq!(fake.node("b").state, NodeState::Verifying);
        std::fs::write(fake.out.join("release"), "").unwrap();
        fake.wait_all(NodeState::Merged);
        assert_eq!(fake.read("reviews").lines().count(), 2);
        fake.end();
    }

    fn node(id: &str, locks: &[(&str, LockMode)]) -> GraphNode {
        GraphNode {
            task: PlannedTask {
                id: id.into(),
                title: id.into(),
                goal: String::new(),
                kind: NodeKind::Agent,
                repo: String::new(),
                climb: None,
                effort: None,
                tier: None,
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
                read_only_paths: vec![],
                power_off: Default::default(),
                risk: Risk::Low,
            },
            model: None,
            executor: None,
            state: NodeState::Ready,
            attempts: 0,
            message: None,
            task_id: None,
            output: None,
            x: None,
            y: None,
            review: None,
            instruction: None,
            pause_after: false,
            launched: false,
            since: None,
        }
    }

    /// Projet piloté par une autre « instance » (second bail) : la reprise ne touche à rien,
    /// aucun agent n'est arrêté et toute action d'orchestration est refusée. Bail libéré : repris,
    /// et le graphe orphelin est alors mis en pause.
    #[test]
    fn project_leased_elsewhere_is_read_only() {
        let root = std::env::temp_dir().join(format!("ideuh-leased-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        git2::Repository::init(&root).unwrap();
        let task = node("t1", &[]).task;
        let id = crate::orchestrator::create_graph(&root, "g", "", &[task])
            .unwrap()
            .graph
            .id;
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        set_state(&db, id, "t1", NodeState::Running, None).unwrap();
        // L'agent de l'autre instance, dans un worktree du projet.
        #[cfg(unix)]
        let mut agent = {
            use std::os::unix::process::CommandExt;
            let cwd = root.join(crate::tasks::WORKTREES_DIR).join("t1");
            std::fs::create_dir_all(&cwd).unwrap();
            let child = std::process::Command::new("sleep")
                .arg("30")
                .current_dir(&cwd)
                .process_group(0)
                .spawn()
                .unwrap();
            db.execute(
                "UPDATE graph_nodes SET pid = ?1 WHERE graph_id = ?2",
                params![child.id(), id],
            )
            .unwrap();
            child
        };
        crate::lease::tests::forget(&root);
        let other = crate::lease::tests::other_instance(&root);

        recover(&root).unwrap();
        crate::orchestrator::store::list_graphs(&root).unwrap();
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(graph.status, GraphStatus::Running);
        assert_eq!(graph.nodes[0].state, NodeState::Running);
        #[cfg(unix)]
        assert!(agent.try_wait().unwrap().is_none(), "agent arrêté");

        let refused = |r: Result<()>| {
            let e = r.expect_err("action acceptée").to_string();
            assert!(e.contains("autre instance"), "{e}");
        };
        let request: FixRequest = serde_json::from_str("{}").unwrap();
        refused(start(&core_in(&root).0, &root, id, &Settings::default()));
        refused(pause(&root, id).map(drop));
        refused(cancel(&root, id, true).map(drop));
        refused(node_action(&root, id, "t1", NodeAction::Skip).map(drop));
        refused(stop_node(&root, id, "t1").map(drop));
        refused(take_over(&root, id, "t1").map(drop));
        refused(fix(&root, id, "t1", &request, &[]).map(drop));
        refused(instruct(&root, id, "t1", "consigne"));
        refused(crate::orchestrator::create_graph(&root, "h", "", &[]).map(drop));
        refused(crate::orchestrator::save_graph(&root, id, &[]).map(drop));
        refused(crate::orchestrator::store::delete(&root, id, true));
        refused(crate::orchestrator::store::set_config(&root, id, &Default::default()));
        refused(crate::orchestrator::store::rename_graph(&root, id, "autre", ""));
        refused(crate::integration::merge_run(&root, "", true, false).map(drop));
        refused(crate::integration::abandon(&root, ""));
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Running);

        // Fermeture ou plantage de l'autre instance.
        drop(other);
        recover(&root).unwrap();
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(graph.status, GraphStatus::Paused);
        assert_eq!(graph.nodes[0].state, NodeState::Ready);
        #[cfg(unix)]
        agent.wait().unwrap();
        pause(&root, id).unwrap();
        crate::lease::tests::forget(&root);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Une migration incomplète n'empêche pas le lancement : la suite du lancement est atteinte
    /// (ici le refus d'un graphe terminé) et l'avertissement est dans le journal du graphe.
    #[test]
    fn start_is_not_blocked_by_partial_migration() {
        let root = std::env::temp_dir().join(format!("ideuh-start-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        git2::Repository::init(&root).unwrap();
        std::fs::create_dir_all(root.join(crate::tasks::LEGACY_WORKTREES_DIR).join("t1")).unwrap();
        std::fs::create_dir_all(root.join(crate::tasks::WORKTREES_DIR).join("t1")).unwrap();
        let id = crate::orchestrator::create_graph(&root, "g", "", &[]).unwrap().graph.id;
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Done, None).unwrap();
        let err = start(&core_in(&root).0, &root, id, &Settings::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("terminé"), "{err}");
        let warning: String = db
            .query_row(
                "SELECT text FROM graph_events WHERE graph_id = ?1 AND kind = 'warning'",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(warning.contains("t1") && warning.contains("existe déjà"), "{warning}");
        assert!(root.join(crate::tasks::LEGACY_WORKTREES_DIR).join("t1").exists());
        crate::test_util::remove_dir(root);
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
        // Même chemin dans deux dépôts : aucun conflit.
        let mut front = node("f", &[("src/api/**", Exclusive)]);
        front.task.repo = "front".into();
        assert!(!conflicts(&a, &front));
        assert!(overlap("./package.json", "package.json"));
        assert!(!overlap("src/a.ts", "src/b.ts"));
    }

    #[test]
    fn overlap_compares_segments() {
        assert!(!overlap("src/locales/*/a.json", "src/locales/*/b.json"));
        assert!(overlap("src/locales/fr/a.json", "src/locales/*/a.json"));
        assert!(overlap("src/**", "src/lib/x.ts"));
        assert!(overlap("src/lib", "src/lib/x.ts"));
        assert!(overlap("src/lib/", "./src/lib/x.ts"));
        assert!(!overlap("src/a/**", "src/b/**"));
        assert!(overlap("*.json", "package.json"));
        assert!(!overlap("*.json", "package.toml"));
        assert!(overlap("**/x.ts", "src/lib/x.ts"));
        assert!(!overlap("src/lib/x.ts", "src/lib/y.ts"));
        assert!(!overlap("src/lib", "src/libs/x.ts"));
        assert!(overlap("src/[ab].ts", "src/a.ts"));
        assert!(!overlap("src/[ab].ts", "src/c.ts"));
        assert!(!overlap("src/*.ts", "src/*.rs"));
        assert!(overlap("src/a*.ts", "src/*b.ts"));
    }

    #[test]
    fn overlap_splits_on_backslashes() {
        assert!(overlap(r"src\lib\x.ts", "src/lib/x.ts"));
        assert!(overlap(r".\src\**", "src/lib/x.ts"));
        assert!(!overlap(r"src\a\**", "src/b/x.ts"));
    }

    #[test]
    fn overlap_case_follows_file_system() {
        // Windows et macOS ignorent la casse des noms de fichiers ; Linux non.
        let insensitive = cfg!(any(windows, target_os = "macos"));
        assert_eq!(overlap("src/Lib/X.ts", "src/lib/x.ts"), insensitive);
        assert_eq!(overlap("SRC/*.TS", "src/a.ts"), insensitive);
        assert!(overlap("src/lib/x.ts", "src/lib/x.ts"));
    }

    #[test]
    fn wait_reason_names_lock_and_holder() {
        use LockMode::*;
        let held = node("i5", &[("src/locales/*/app.json", Exclusive)]);
        let free = node("i6", &[("src/locales/*/orchestrator.json", Exclusive)]);
        let blocked = node("i7", &[("src/locales/fr/app.json", Shared)]);
        assert_eq!(lock_wait(&[&held], &free), None);
        assert_eq!(
            lock_wait(&[&held], &blocked).as_deref(),
            Some("en attente : verrou src/locales/fr/app.json tenu par i5")
        );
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
            dismissed: vec![],
            landings: vec![],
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
        // Assistant qui n'applique pas les verrous : signalé, seulement s'il y en a.
        let warn = |states, id: AssistantId| unenforced_locks(&graph(states), "t1", &*id.assistant());
        let locked = [Running, Pending, Running];
        let text = warn(locked, AssistantId::CODEX).unwrap();
        assert!(text.contains("Codex") && text.contains("README.md"), "{text}");
        assert!(warn(locked, AssistantId::LOCAL).is_some());
        assert_eq!(warn(locked, AssistantId::CLAUDE), None);
        assert_eq!(warn([Running, Pending, Merged], AssistantId::CODEX), None);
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
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: command.map(String::from),
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: checks.iter().map(|c| c.to_string()).collect(),
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: crate::orchestrator::Risk::Low,
        };
        let nodes = [
            t("gen", NodeKind::Shell, &[], Some("echo produit > gen.txt"), &[]),
            t("ok", NodeKind::Check, &["gen"], None, &["test -f gen.txt"]),
            t("tests", NodeKind::Test, &["ok"], Some("grep -q produit gen.txt"), &[]),
            t("info", NodeKind::Notify, &["tests"], None, &[]),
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
        start(&core_in(&root).0, &root, id, &Settings::default()).unwrap();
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
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert_eq!(std::fs::read_to_string(cwd.join("gen.txt")).unwrap().trim(), "produit");
        assert_eq!(state("gen").0, "merged");
        let (ok, report) = state("ok");
        assert_eq!(ok, "merged");
        assert!(report.unwrap().contains("OK : vérification 1"));
        // Nœud de tests : sa commande, à défaut de `checks`.
        let (tests, report) = state("tests");
        assert_eq!(tests, "merged");
        assert!(report.unwrap().contains("OK : test 1"));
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
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Dépôt temporaire, graphe de deux nœuds (agent `a` avec sa tâche, human `h`).
    fn done_fixture(tag: &str) -> (PathBuf, i64, String) {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-done-{tag}-{}", uuid::Uuid::new_v4()));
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
        let (branch, _) = crate::integration::open_or_create(&root, "").unwrap();
        let created = crate::tasks::create(
            &root,
            crate::tasks::NewTask {
                title: "Travail".into(),
                prompt: String::new(),
                base: Some(branch),
                model: None,
                autonomy: crate::tasks::Autonomy::Auto,
                executor: None,
                repo: Some(String::new()),
                paths: Vec::new(),
            },
        )
        .unwrap();
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', '', '', 'paused', '{}', 0)",
            [],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        for (i, (nid, kind)) in [("a", NodeKind::Agent), ("h", NodeKind::Human)].into_iter().enumerate() {
            let mut n = node(nid, &[]).task;
            n.kind = kind;
            let spec = serde_json::to_string(&PlannedTask { ..n }).unwrap();
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id) VALUES (?1, ?2, ?3, ?4, 'blocked', ?5)",
                params![id, nid, i as i64, spec, (nid == "a").then(|| created.task.id.clone())],
            )
            .unwrap();
        }
        (root, id, created.task.id)
    }

    fn node_row(root: &Path, id: i64, node: &str) -> (String, Option<String>) {
        open_db(root)
            .unwrap()
            .query_row(
                "SELECT state, message FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                params![id, node],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn done_integrates_uncommitted_agent_work() {
        let (root, id, task_id) = done_fixture("work");
        let task = crate::tasks::info(
            &open_db(&root).unwrap(),
            &root,
            (&root, Path::new("")),
            &crate::tasks::find(&open_db(&root).unwrap(), &task_id).unwrap(),
        );
        std::fs::write(Path::new(&task.worktree).join("new.txt"), "travail").unwrap();
        // Travail mis en file : l'appelant doit lancer l'intégration.
        assert!(node_action(&root, id, "a", NodeAction::Done).unwrap());
        // Pas encore intégré : le nœud l'indique, même graphe en pause.
        assert_eq!(node_row(&root, id, "a").0, "integrating");
        assert_eq!(
            crate::integration::item_status(&root, &task_id).unwrap(),
            Some(crate::integration::ItemStatus::Queued)
        );
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        let log = crate::git_cli::git(Path::new(&task.worktree), &["log", "-1", "--format=%s"], lc).unwrap();
        assert!(log.contains("validé à la main"), "{log}");
        crate::integration::process(&root, &Settings::default(), &Default::default(), &|| {}).unwrap();
        assert_eq!(
            crate::integration::item_status(&root, &task_id).unwrap(),
            Some(crate::integration::ItemStatus::Integrated)
        );
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert_eq!(std::fs::read_to_string(cwd.join("new.txt")).unwrap(), "travail");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn exceeded_budget_alerts_once_and_leaves_active_nodes() {
        let (root, id, core, recorder) = project_with_core("budget", &[small_node("a", NodeKind::Agent, None, &[])]);
        let big = root.join(".ideuh/media/gros");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        std::fs::write(&big, vec![7u8; 2 << 20]).unwrap();
        open_db(&root)
            .unwrap()
            .execute("UPDATE graphs SET status = 'running' WHERE id = ?1", [id])
            .unwrap();
        let ctx = Ctx {
            core,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: Default::default(),
        };
        recorder.take_calls();
        check_budget(&ctx, 1 << 20).unwrap();
        check_budget(&ctx, 1 << 20).unwrap();
        assert!(graph_message(&root, id).starts_with(BUDGET_PREFIX));
        let alerts = recorder.take_calls().into_iter().filter(|c| c.starts_with("notify "));
        assert_eq!(alerts.count(), 1, "une alerte par dépassement");
        assert!(big.exists(), "seuls les builds sont supprimés");
        // Repassé sous le budget : le message disparaît.
        check_budget(&ctx, 1 << 30).unwrap();
        assert_eq!(graph_message(&root, id), "");
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Projet Git temporaire ouvert dans un onglet d'un contexte sans Tauri, et son graphe. Les
    /// dossiers du contexte sont à part : le dépôt ne contient que le projet.
    fn project_with_core(
        tag: &str,
        nodes: &[PlannedTask],
    ) -> (PathBuf, i64, crate::core::Core, Arc<crate::core::testing::Recorder>) {
        let base = std::env::temp_dir().join(format!("ideuh-core-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("projet")).unwrap();
        let root = base.join("projet").canonical().unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            crate::git_cli::git(&root, args, crate::git_cli::LOCAL_TIMEOUT).unwrap();
        }
        let planned = crate::orchestrator::create_graph(&root, "g", "", nodes).unwrap();
        assert!(planned.errors.is_empty(), "{:?}", planned.errors);
        let config = crate::orchestrator::GraphConfig {
            // Ni lecture de quota ni bac à sable : le test ne dépend pas de la machine.
            pause_at: 0,
            autonomy: crate::tasks::Autonomy::Bypass,
            ..Default::default()
        };
        crate::orchestrator::store::set_config(&root, planned.graph.id, &config).unwrap();
        let (core, recorder) = core_in(&base);
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        (root, planned.graph.id, core, recorder)
    }

    fn small_node(id: &str, kind: NodeKind, command: Option<&str>, deps: &[&str]) -> PlannedTask {
        PlannedTask {
            title: format!("Nœud {id}"),
            goal: "Écrire un fichier".into(),
            kind,
            command: command.map(String::from),
            depends: deps.iter().map(|d| d.to_string()).collect(),
            ..node(id, &[]).task
        }
    }

    fn graph_events(recorder: &crate::core::testing::Recorder, root: &Path) -> Vec<&'static str> {
        let events = recorder.take_events().into_iter();
        events
            .filter(|e| matches!(e.scope(), crate::core::Scope::Project(r) if r == root))
            .map(|e| e.name())
            .collect()
    }

    /// Relecture de sécurité avec un faux `claude` : lancée dans un clone où `origin/HEAD` est la
    /// base du run, supprimé ensuite, sans toucher aux références du dépôt ; un faux succès à
    /// 0 tour et un autre assistant arrêtent le nœud.
    #[cfg(unix)]
    #[test]
    fn security_review_runs_in_a_throwaway_clone() {
        use std::os::unix::fs::PermissionsExt;
        let report = r##"{"type":"result","subtype":"success","is_error":false,"num_turns":4,"result":"# Vuln 1: XSS: `gen.txt:1`\n\n* Severity: High\n* Description: x"}"##;
        let fake =
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"fatal: bad revision"}"#;
        for (reply, executor) in [(report, None), (fake, None), (report, Some(AssistantId::CODEX))] {
            let nodes = [
                small_node("gen", NodeKind::Shell, Some("echo produit > gen.txt"), &[]),
                small_node("secu", NodeKind::Security, None, &["gen"]),
            ];
            let (root, id, core, _) = project_with_core("secu", &nodes);
            let base = root.parent().unwrap();
            let seen = base.join("vu");
            std::fs::write(base.join("reponse"), reply).unwrap();
            let claude = base.join("claude");
            std::fs::write(
                &claude,
                format!(
                    "#!/bin/sh\n{{ pwd; git rev-parse origin/HEAD; git diff --name-only origin/HEAD...; }} > '{}'\ncat '{}'\n",
                    seen.display(),
                    base.join("reponse").display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut settings = Settings::default();
            settings.claude.binary = claude.slash();
            if let Some(executor) = executor {
                open_db(&root)
                    .unwrap()
                    .execute(
                        "UPDATE graph_nodes SET executor = ?1 WHERE graph_id = ?2 AND node_id = 'secu'",
                        params![executor, id],
                    )
                    .unwrap();
            }
            // Référence que l'utilisateur a déjà : elle ne doit pas bouger.
            let lc = crate::git_cli::LOCAL_TIMEOUT;
            let git = |args: &[&str]| crate::git_cli::git(&root, args, lc).unwrap();
            git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
            git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
            let main = git(&["rev-parse", "main"]);

            start(&core, &root, id, &settings).unwrap();
            assert!(
                wait_until(|| matches!(node_row(&root, id, "secu").0.as_str(), "merged" | "blocked" | "failed")),
                "{:?}",
                node_row(&root, id, "secu")
            );
            let (state, message) = node_row(&root, id, "secu");
            assert_eq!(state, "blocked", "{message:?}");
            let message = message.unwrap_or_default();
            assert_eq!(
                git(&["symbolic-ref", "refs/remotes/origin/HEAD"]).trim(),
                "refs/remotes/origin/main"
            );
            assert_eq!(git(&["rev-parse", "origin/main", "main"]), format!("{main}{main}"));
            let node = node_of(&load_graph(&open_db(&root).unwrap(), id).unwrap(), "secu").unwrap();
            if executor.is_some() {
                assert!(message.contains("demande Claude Code"), "{message}");
                assert!(!seen.exists());
            } else {
                let seen = std::fs::read_to_string(&seen).unwrap();
                let lines: Vec<&str> = seen.lines().collect();
                let run = crate::integration::run_info(&root, "").unwrap().unwrap();
                assert!(lines[0].contains("ideuh-security-"), "{seen}");
                assert!(!Path::new(lines[0]).exists(), "clone supprimé");
                assert_eq!(lines[1], run.base_sha);
                assert_eq!(lines[2], "gen.txt");
                if reply == report {
                    assert!(message.starts_with("Relecture de sécurité : 1 point"), "{message}");
                    assert_eq!(node.review.unwrap().findings[0].file, "gen.txt");
                } else {
                    assert!(message.contains("0 échange"), "{message}");
                    assert!(node.review.is_none());
                }
            }
            crate::test_util::remove_dir(base);
        }
    }

    /// Relecture (de sécurité, ou de tout le travail) : des points, puis un échec de la relecture
    /// suivante, puis un point écarté. L'échec n'hérite pas des anciens points : il ne se valide
    /// pas, le nœud reste arrêté sans point à écarter.
    #[cfg(unix)]
    #[test]
    fn a_failed_review_keeps_no_old_points() {
        use std::os::unix::fs::PermissionsExt;
        let security = r##"{"type":"result","subtype":"success","is_error":false,"num_turns":4,"result":"# Vuln 1: XSS: `gen.txt:1`\n\n* Severity: High\n* Description: x"}"##;
        let review = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":4,"result":"{\"verdict\":\"changes\",\"summary\":\"s\",\"findings\":[{\"severity\":\"blocker\",\"file\":\"gen.txt\",\"line\":1,\"title\":\"XSS\",\"detail\":\"x\"}]}"}"#;
        let failure =
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"fatal: bad revision"}"#;
        for (kind, points) in [(NodeKind::Security, security), (NodeKind::Review, review)] {
            let nodes = [
                small_node("gen", NodeKind::Shell, Some("echo produit > gen.txt"), &[]),
                small_node("rel", kind, None, &["gen"]),
            ];
            let (root, id, core, _) = project_with_core("relecture-echec", &nodes);
            let base = root.parent().unwrap();
            std::fs::write(base.join("reponse"), points).unwrap();
            std::fs::write(base.join("reponse-echec"), failure).unwrap();
            // Faux `claude` : des points, puis un échec une fois le fichier `echec` posé.
            let claude = base.join("claude");
            std::fs::write(
                &claude,
                format!(
                    "#!/bin/sh\nif [ -e '{}' ]; then cat '{}'; else cat '{}'; fi\n",
                    base.join("echec").display(),
                    base.join("reponse-echec").display(),
                    base.join("reponse").display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut settings = Settings::default();
            settings.claude.binary = claude.slash();

            start(&core, &root, id, &settings).unwrap();
            assert!(
                wait_until(|| matches!(node_row(&root, id, "rel").0.as_str(), "merged" | "blocked" | "failed")),
                "{:?}",
                node_row(&root, id, "rel")
            );
            let first = node_of(&load_graph(&open_db(&root).unwrap(), id).unwrap(), "rel").unwrap();
            assert_eq!(first.review.map(|r| r.findings.len()), Some(1), "{:?}", kind);

            std::fs::write(base.join("echec"), "").unwrap();
            set_state(&open_db(&root).unwrap(), id, "rel", NodeState::Ready, None).unwrap();
            start(&core, &root, id, &settings).unwrap();
            assert!(
                wait_until(|| matches!(node_row(&root, id, "rel").0.as_str(), "merged" | "blocked" | "failed")),
                "{:?}",
                node_row(&root, id, "rel")
            );
            let (state, message) = node_row(&root, id, "rel");
            assert_ne!(state, "merged", "{message:?}");
            let node = node_of(&load_graph(&open_db(&root).unwrap(), id).unwrap(), "rel").unwrap();
            assert!(node.review.is_none(), "anciens points gardés : {:?}", node.review);

            // Un point écarté : il n'y en a plus, le nœud ne se valide pas sur les anciens.
            let request = crate::scheduler::interact::FixRequest {
                dismiss: vec![(0, "hors sujet".into())],
                ..Default::default()
            };
            let _ = crate::scheduler::interact::fix(&root, id, "rel", &request, &[]);
            assert_ne!(node_row(&root, id, "rel").0, "merged", "{kind:?}");
            crate::test_util::remove_dir(base);
        }
    }

    /// Fermeture d'IDEuh pendant une relecture de sécurité : sa commande, lancée sous la clé du
    /// nœud, est tuée. Sans cela elle continuerait seule.
    #[cfg(unix)]
    #[test]
    fn closing_cancels_a_running_review() {
        let nodes = [small_node("rel", NodeKind::Security, None, &[])];
        let (root, id, _core, _) = project_with_core("fermeture-relecture", &nodes);
        set_state(&open_db(&root).unwrap(), id, "rel", NodeState::Reviewing, None).unwrap();
        let registration = crate::tasks::verify::Registration::with(
            &crate::tasks::verify::node_gate_key(&root, id, "rel"),
            crate::process::Cancel::new(),
        );
        let cancel = registration.cancel.clone();
        let started = Instant::now();
        let worker = std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("60");
            crate::process::Run::new("relecture de test", Duration::from_secs(120))
                .cancel(&cancel)
                .exec(cmd)
                .is_err()
        });
        std::thread::sleep(Duration::from_millis(500));
        cancel_reviews(&root, id);
        assert!(worker.join().unwrap(), "la commande a continué");
        assert!(started.elapsed() < Duration::from_secs(30));
        drop(registration);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Un petit graphe, lancé comme le fait l'interface, va jusqu'au bout avec un contexte sans
    /// Tauri : commandes commitées sur la branche d'intégration, graphe terminé, interface prévenue.
    #[test]
    fn small_graph_runs_end_to_end_without_tauri() {
        use crate::core::executor::block_on;
        let nodes = [
            small_node("gen", NodeKind::Shell, Some("echo produit > gen.txt"), &[]),
            small_node("suite", NodeKind::Shell, Some("cat gen.txt > suite.txt"), &["gen"]),
        ];
        let (root, id, core, recorder) = project_with_core("shell", &nodes);
        recorder.take_events();
        // Un projet qui n'est ouvert dans aucun onglet reste refusé.
        let elsewhere = std::env::temp_dir().slash();
        assert!(block_on(graph_run(&core, &elsewhere, id)).is_err());

        block_on(graph_run(&core, &root.slash(), id)).unwrap();
        let graph = || load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert!(
            wait_until(|| graph().status == GraphStatus::Done && existing_runner(&root, id).is_none()),
            "{:?} {:?}",
            graph().status,
            graph_message(&root, id)
        );
        assert!(graph().nodes.iter().all(|n| n.state == NodeState::Merged));
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert_eq!(
            std::fs::read_to_string(cwd.join("suite.txt")).unwrap().trim(),
            "produit"
        );
        let seen = graph_events(&recorder, &root);
        assert!(
            seen.contains(&"graph:changed") && seen.contains(&"tasks:queue"),
            "{seen:?}"
        );
        // Graphe terminé : alerte de bureau, par l'interface qui héberge le cœur.
        assert!(recorder.take_calls().iter().any(|c| c.starts_with("notify ")));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    fn edits_of(root: &Path, id: i64) -> Vec<crate::orchestrator::NodeEdit> {
        let graph = load_graph(&open_db(root).unwrap(), id).unwrap();
        graph.nodes.iter().map(crate::orchestrator::NodeEdit::of).collect()
    }

    fn new_edit(task: PlannedTask) -> crate::orchestrator::NodeEdit {
        crate::orchestrator::NodeEdit {
            task,
            model: None,
            executor: None,
            x: None,
            y: None,
        }
    }

    /// Graphe en cours : un nœud ajouté part sans relance, un nœud en attente change et se
    /// supprime, un nœud démarré refuse, une modification invalide n'enregistre rien.
    #[test]
    fn a_running_graph_is_edited_live() {
        use crate::orchestrator::save_graph;
        let nodes = [
            small_node("h", NodeKind::Human, None, &[]),
            small_node("b", NodeKind::Shell, Some("echo avant > b.txt"), &["h"]),
            small_node("c", NodeKind::Shell, Some("echo c > c.txt"), &["b"]),
        ];
        let (root, id, core, _recorder) = project_with_core("hot", &nodes);
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| awaits_decision(&root, id, "h")));
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        assert_eq!(status(), GraphStatus::Running);

        // Ajout : pris par l'ordonnanceur qui tourne déjà.
        let mut edits = edits_of(&root, id);
        edits.push(new_edit(small_node("n", NodeKind::Shell, Some("echo n > n.txt"), &[])));
        save_graph(&root, id, &edits).unwrap();
        assert!(
            wait_until(|| node_row(&root, id, "n").0 == "merged"),
            "{:?}",
            node_row(&root, id, "n")
        );

        // Modification d'un nœud en attente, suppression d'un autre.
        let mut edits = edits_of(&root, id);
        edits.retain(|e| e.task.id != "c");
        edits.iter_mut().find(|e| e.task.id == "b").unwrap().task.command = Some("echo après > b.txt".into());
        let out = save_graph(&root, id, &edits).unwrap();
        assert!(out.warnings.is_empty() && out.graph.nodes.iter().all(|n| n.id != "c"));

        // Démarré : ni suppression, ni modification.
        let mut without = edits_of(&root, id);
        without.retain(|e| e.task.id != "h");
        let err = save_graph(&root, id, &without).unwrap_err().to_string();
        assert!(err.contains("déjà démarré"), "{err}");
        let mut changed = edits_of(&root, id);
        changed.iter_mut().find(|e| e.task.id == "h").unwrap().task.goal = "autre chose".into();
        let out = save_graph(&root, id, &changed).unwrap();
        assert_eq!((out.warnings.len(), out.warnings[0].node.as_str()), (1, "h"));
        assert_eq!(out.graph.nodes[0].goal, "Écrire un fichier");

        // Cycle, dépendance inconnue ou supprimée : tout est refusé, rien n'est enregistré.
        for bad in [vec!["x"], vec!["zz"], vec!["c"]] {
            let mut edits = edits_of(&root, id);
            edits.push(new_edit(small_node("x", NodeKind::Notify, None, &bad)));
            let err = save_graph(&root, id, &edits).unwrap_err().to_string();
            assert!(err.contains("le graphe tourne"), "{err}");
            assert_eq!(edits_of(&root, id).len(), 3);
        }

        node_action(&root, id, "h", NodeAction::Done).unwrap();
        assert!(wait_until(
            || status() == GraphStatus::Done && existing_runner(&root, id).is_none()
        ));
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert_eq!(std::fs::read_to_string(cwd.join("b.txt")).unwrap().trim(), "après");
        assert!(!cwd.join("c.txt").exists());
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Nœud marqué intégré : le graphe se met en pause avant ses dépendants, la marque est
    /// consommée, l'interface prévenue ; la reprise va au bout.
    #[test]
    fn a_graph_pauses_at_the_end_of_a_marked_node() {
        let nodes = [
            small_node("a", NodeKind::Shell, Some("echo a > a.out"), &[]),
            small_node("b", NodeKind::Shell, Some("echo b > b.out"), &["a"]),
        ];
        let (root, id, core, recorder) = project_with_core("pause-after", &nodes);
        pause_point::set(&root, id, "a", true).unwrap();
        // Enregistrée : relue de la base, et conservée par une modification du graphe.
        crate::orchestrator::save_graph(&root, id, &edits_of(&root, id)).unwrap();
        let graph = || load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert!(graph().nodes[0].pause_after && !graph().nodes[1].pause_after);
        recorder.take_events();

        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(
            wait_until(|| graph().status == GraphStatus::Paused && existing_runner(&root, id).is_none()),
            "{:?}",
            graph().status
        );
        assert_eq!(node_row(&root, id, "a").0, "merged");
        assert_eq!(node_row(&root, id, "b").0, "pending");
        assert!(graph_message(&root, id).contains("« Nœud a »"));
        assert!(!graph().nodes[0].pause_after);
        assert!(graph_events(&recorder, &root).contains(&"graph:pauseAfter"));
        // Terminé : plus rien à marquer.
        assert!(pause_point::set(&root, id, "a", true).is_err());

        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(
            || graph().status == GraphStatus::Done && existing_runner(&root, id).is_none()
        ));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Reprise demandée dès que la pause est enregistrée, pendant que ses suites (hors du plan) se
    /// font encore : le graphe repart vraiment, et la pause n'a été déclenchée qu'une fois.
    #[test]
    fn a_pause_point_fires_once_even_when_resumed_at_once() {
        let nodes = [
            small_node("a", NodeKind::Shell, Some("echo a > a.out"), &[]),
            small_node("b", NodeKind::Shell, Some("echo b > b.out"), &["a"]),
        ];
        let (root, id, core, recorder) = project_with_core("pause-once", &nodes);
        pause_point::set(&root, id, "a", true).unwrap();
        recorder.take_events();
        let db = open_db(&root).unwrap();
        let status = || load_graph(&db, id).unwrap().status;
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| status() == GraphStatus::Paused));
        // Pause et marque retirée : enregistrées ensemble.
        assert!(!load_graph(&db, id).unwrap().nodes[0].pause_after);
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(
            wait_until(|| status() == GraphStatus::Done && existing_runner(&root, id).is_none()),
            "{:?}",
            status()
        );
        let pauses: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM graph_events WHERE graph_id = ?1 AND node_id IS NULL AND kind = 'paused'",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pauses, 1);
        let announced = graph_events(&recorder, &root);
        assert_eq!(announced.iter().filter(|e| **e == "graph:pauseAfter").count(), 1);
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Point de pause et enregistrements en parallèle : tous prennent le bail puis le plan (vérifié
    /// à chaque prise de bail par [`assert_outside_plan`]), aucun n'attend l'autre sans fin.
    #[test]
    fn pause_points_and_edits_share_one_lock_order() {
        use crate::orchestrator::save_graph;
        use crate::orchestrator::store::{rename_graph, save_changes};
        let nodes = [
            small_node("a", NodeKind::Human, None, &[]),
            small_node("b", NodeKind::Human, None, &["a"]),
        ];
        let (root, id, _core, _recorder) = project_with_core("lock-order", &nodes);
        type Work = fn(&Path, i64, usize) -> Result<()>;
        let works: [Work; 4] = [
            |root, id, i| pause_point::set(root, id, "a", i.is_multiple_of(2)),
            |root, id, _| save_graph(root, id, &edits_of(root, id)).map(drop),
            |root, id, _| {
                let edits = edits_of(root, id);
                save_changes(root, id, &edits, &edits).map(drop)
            },
            |root, id, i| rename_graph(root, id, &format!("g{i}"), ""),
        ];
        let (done, finished) = std::sync::mpsc::channel();
        for work in works {
            let (root, done) = (root.clone(), done.clone());
            std::thread::spawn(move || {
                let result = (0..20).try_for_each(|i| work(&root, id, i));
                let _ = done.send(result.map_err(|e| e.to_string()));
            });
        }
        drop(done);
        for _ in works {
            // Délai dépassé : interblocage ; canal fermé : un fil a paniqué (ordre non respecté).
            let result = finished.recv_timeout(Duration::from_secs(60));
            assert_eq!(result, Ok(Ok(())));
        }
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Prêt en base, mais son fil est lancé : l'interface le sait, et l'enregistrement le refuse.
    #[test]
    fn a_launched_node_is_reported_and_not_editable() {
        use crate::graph_model::edit::node_editable;
        use crate::orchestrator::{save_graph, store::load_live};
        let nodes = [
            small_node("a", NodeKind::Human, None, &[]),
            small_node("b", NodeKind::Human, None, &[]),
        ];
        let (root, id, _core, _recorder) = project_with_core("launched", &nodes);
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graph_nodes SET state = 'ready' WHERE graph_id = ?1", [id])
            .unwrap();
        set_status(&db, id, GraphStatus::Paused, None).unwrap();
        runner(&root, id).active.lock().unwrap().insert("a".into());
        let editable = |graph: &Graph| -> Vec<bool> {
            let nodes = graph.nodes.iter();
            nodes
                .map(|n| node_editable(graph.status, n.state, n.launched))
                .collect()
        };
        assert_eq!(editable(&load_live(&root, id).unwrap()), [false, true]);
        let mut edits = edits_of(&root, id);
        for e in &mut edits {
            e.task.goal = "autre chose".into();
        }
        let saved = save_graph(&root, id, &edits).unwrap();
        assert_eq!((saved.warnings.len(), saved.warnings[0].node.as_str()), (1, "a"));
        assert_eq!(editable(&saved.graph), [false, true]);
        edits.remove(0);
        let err = save_graph(&root, id, &edits).unwrap_err().to_string();
        assert!(err.contains("déjà démarré"), "{err}");
        runner(&root, id).active.lock().unwrap().clear();
        release(&root, id);
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Marque posée pendant que le graphe tourne : sur un nœud déjà arrêté, elle attend sa
    /// prochaine fin ; un nœud qui s'arrête en attendant une décision met aussi en pause.
    #[test]
    fn a_pause_point_waits_for_the_next_end_of_a_stopped_node() {
        let nodes = [
            small_node("h", NodeKind::Human, None, &[]),
            small_node("k", NodeKind::Human, None, &["h"]),
        ];
        let (root, id, core, _recorder) = project_with_core("pause-stopped", &nodes);
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| awaits_decision(&root, id, "h")));
        pause_point::set(&root, id, "h", true).unwrap();
        // Plusieurs passages de l'ordonnanceur : la marque n'a pas compté.
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(status(), GraphStatus::Running);
        node_action(&root, id, "h", NodeAction::Done).unwrap();
        assert!(wait_until(
            || status() == GraphStatus::Paused && existing_runner(&root, id).is_none()
        ));
        assert_eq!(node_row(&root, id, "k").0, "pending");

        pause_point::set(&root, id, "k", true).unwrap();
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(
            || status() == GraphStatus::Paused && existing_runner(&root, id).is_none()
        ));
        assert_eq!(node_row(&root, id, "k").0, "blocked");
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Pause posée pendant un passage de lancement (qui a relu le statut et va insérer un fil) :
    /// elle attend la fin de ce passage, puis arrête les fils, dont celui qu'il a inséré.
    #[test]
    fn a_pause_waits_for_the_launch_pass_it_interrupts() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, _core, _recorder) = project_with_core("pause-launch", &nodes);
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        let run = runner(&root, id);
        let handle = with_plan(&root, id, || {
            // Passage de lancement : statut relu (en cours), puis insertion d'un fil.
            assert_eq!(status(), GraphStatus::Running);
            let handle = {
                let root = root.clone();
                std::thread::spawn(move || pause_waiting(&root, id, Duration::from_secs(5)))
            };
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(status(), GraphStatus::Running, "la pause attend la fin du passage");
            run.active.lock().unwrap().insert("a".into());
            handle
        });
        // Le passage a fini : la pause pose le statut et arrête les fils, dont celui inséré.
        assert!(handle.join().unwrap().unwrap());
        assert_eq!(status(), GraphStatus::Paused);
        assert!(run.stop.load(Ordering::SeqCst));
        run.active.lock().unwrap().clear();
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Annulation demandée pendant un passage de lancement : elle attend sa fin, puis arrête aussi le
    /// nœud qu'il a inséré. Aucun nœud ne démarre après elle.
    #[test]
    fn a_cancel_waits_for_the_launch_pass_it_interrupts() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("cancel-launch", &nodes);
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        db.execute("UPDATE graph_nodes SET state = 'ready' WHERE graph_id = ?1", [id])
            .unwrap();
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        let run = runner(&root, id);
        let handle = with_plan(&root, id, || {
            let handle = {
                let root = root.clone();
                std::thread::spawn(move || cancel_waiting(&root, id, false, Duration::from_secs(5)))
            };
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(status(), GraphStatus::Running, "l'annulation attend la fin du passage");
            handle
        });
        assert!(handle.join().unwrap().unwrap());
        assert_eq!(status(), GraphStatus::Cancelled);
        assert!(run.stop.load(Ordering::SeqCst) && run.cancelled.load(Ordering::SeqCst));
        // Passage suivant : rien ne part.
        let ctx = test_ctx(&core, &root, id, &run);
        with_plan(&root, id, || launch(&ctx)).unwrap();
        assert!(run.active.lock().unwrap().is_empty());
        release(&root, id);
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    fn test_ctx(core: &Core, root: &Path, id: i64, runner: &Arc<Runner>) -> Ctx {
        Ctx {
            core: core.clone(),
            root: root.to_path_buf(),
            graph: id,
            settings: Settings::default(),
            runner: runner.clone(),
        }
    }

    /// Reprise pendant que l'arrêt d'un nœud parallèle se fait encore : elle l'attend, et cet arrêt
    /// ne touche plus à la nouvelle boucle.
    #[test]
    fn a_resume_waits_for_the_stop_in_progress() {
        let nodes = [
            small_node("h", NodeKind::Human, None, &[]),
            small_node("p", NodeKind::Human, None, &["h"]),
        ];
        let (root, id, core, _recorder) = project_with_core("resume-stopping", &nodes);
        let run = runner(&root, id);
        run.active.lock().unwrap().insert("p".into());
        test_ctx(&core, &root, id, &run).pause_run("pause".into()).unwrap();
        assert!(
            run.stopping.load(Ordering::SeqCst) > 0,
            "compté avant de rendre la main"
        );
        let resume = {
            let (core, root) = (core.clone(), root.clone());
            std::thread::spawn(move || start(&core, &root, id, &Settings::default()).map_err(|e| e.to_string()))
        };
        std::thread::sleep(Duration::from_millis(800));
        assert!(!resume.is_finished(), "la reprise attend la fin de l'arrêt");
        run.active.lock().unwrap().clear();
        resume.join().unwrap().unwrap();
        assert_eq!(run.stopping.load(Ordering::SeqCst), 0);
        assert!(wait_until(|| awaits_decision(&root, id, "h")));
        // Arrêt tardif (reprise lassée d'attendre) : il ne repose pas les drapeaux.
        let db = open_db(&root).unwrap();
        let current = existing_runner(&root, id).unwrap();
        stop_halted(&db, Stopping::enter(&root, id, current.clone()), Duration::ZERO);
        for flag in [&current.stop, &current.closing, &current.cancelled] {
            assert!(!flag.load(Ordering::SeqCst));
        }
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Running);
        cancel(&root, id, false).unwrap();
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Point de pause atteint pendant qu'un autre nœud tourne, puis reprise immédiate : le graphe va
    /// au bout.
    #[test]
    fn a_point_pause_resumed_at_once_with_a_parallel_node_completes() {
        let nodes = [
            small_node("a", NodeKind::Notify, None, &[]),
            small_node("p", NodeKind::Shell, Some("sleep 3; echo p > p.out"), &[]),
            small_node("b", NodeKind::Notify, None, &["a", "p"]),
        ];
        let (root, id, core, _recorder) = project_with_core("resume-parallel", &nodes);
        pause_point::set(&root, id, "a", true).unwrap();
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| status() == GraphStatus::Paused));
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(
            wait_until(|| status() == GraphStatus::Done && existing_runner(&root, id).is_none()),
            "{:?} {:?}",
            status(),
            node_row(&root, id, "p")
        );
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Deux projets ouverts, chacun avec son graphe 1 et un nœud de même nom : la pause de l'un
    /// n'annule pas la commande de l'autre et ne l'attend pas.
    #[test]
    fn a_pause_leaves_the_same_node_of_another_project_alone() {
        let nodes = [small_node("meme-nom", NodeKind::Shell, Some("sleep 8"), &[])];
        let (paused, id, paused_core, _r1) = project_with_core("same-node-a", &nodes);
        let (other, other_id, other_core, _r2) = project_with_core("same-node-b", &nodes);
        assert_eq!(id, other_id);
        let running = |root: &Path| {
            let live = crate::tasks::live_log(root, &format!("{id}-meme-nom"));
            std::fs::read_to_string(live).is_ok_and(|t| t.contains("\"start\""))
        };
        start(&other_core, &other, id, &Settings::default()).unwrap();
        assert!(wait_until(|| running(&other)));
        start(&paused_core, &paused, id, &Settings::default()).unwrap();
        assert!(wait_until(|| running(&paused)));
        // Les deux commandes tournent en même temps : aucune n'attend l'autre.
        assert!(existing_runner(&other, id).is_some_and(|r| r.active.lock().unwrap().contains("meme-nom")));
        let log = std::fs::read_to_string(crate::tasks::live_log(&other, &format!("{id}-meme-nom"))).unwrap();
        assert!(!log.contains("\"end\""), "l'autre commande a dû finir d'abord : {log}");
        pause(&paused, id).unwrap();
        let status = || load_graph(&open_db(&other).unwrap(), id).unwrap().status;
        assert!(
            wait_until(|| status() == GraphStatus::Done && existing_runner(&other, id).is_none()),
            "{:?} {:?}",
            status(),
            node_row(&other, id, "meme-nom")
        );
        assert_eq!(
            load_graph(&open_db(&paused).unwrap(), id).unwrap().status,
            GraphStatus::Paused
        );
        assert!(wait_until(|| existing_runner(&paused, id).is_none()));
        for root in [paused, other] {
            crate::test_util::remove_dir(root.parent().unwrap());
        }
    }

    /// Verrou d'écriture tenu plus longtemps que l'attente d'une commande (disque saturé : une
    /// écriture garde le verrou pendant ses `fsync`) au moment où un nœud écrit sa fin : le nœud
    /// l'attend et le graphe va au bout, sans décision à prendre.
    #[test]
    fn a_node_outlasts_a_lock_held_longer_than_the_command_wait() {
        let nodes = [
            small_node("p", NodeKind::Shell, Some("sleep 1"), &[]),
            small_node("n", NodeKind::Notify, None, &["p"]),
        ];
        let (root, id, core, _recorder) = project_with_core("node-busy", &nodes);
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| node_row(&root, id, "p").0 == "running"));
        let writer = open_db(&root).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        // La commande finit pendant ce temps, et sa première écriture dépasse le délai court.
        std::thread::sleep(crate::tasks::BUSY_WAIT + Duration::from_secs(3));
        writer.execute_batch("ROLLBACK").unwrap();
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        assert!(
            wait_until(|| status() == GraphStatus::Done && existing_runner(&root, id).is_none()),
            "{:?} {:?}",
            status(),
            node_row(&root, id, "p")
        );
        let blocked: i64 = writer
            .query_row("SELECT count(*) FROM graph_events WHERE kind = 'blocked'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(blocked, 0);
        drop(writer);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// La lecture du quota a duré : une annulation ou une pause manuelle survenue entre-temps garde
    /// son état et son message.
    #[test]
    fn a_quota_pause_never_overwrites_a_newer_decision() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("quota-late", &nodes);
        let db = open_db(&root).unwrap();
        let run = Arc::new(Runner::default());
        let ctx = test_ctx(&core, &root, id, &run);
        let mut graph = load_graph(&db, id).unwrap();
        graph.config.pause_at = 80;
        let status = || load_graph(&db, id).unwrap().status;
        let quota = || run.quota_paused.load(Ordering::SeqCst);

        // Annulé pendant la lecture : pas de pause de quota.
        set_status(&db, id, GraphStatus::Cancelled, Some("annulé")).unwrap();
        assert!(!apply_quota(&ctx, &graph, "Claude", 90).unwrap());
        assert_eq!((status(), quota()), (GraphStatus::Cancelled, false));

        // Cas normal : pause, puis reprise.
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        assert!(!apply_quota(&ctx, &graph, "Claude", 90).unwrap());
        assert_eq!((status(), quota()), (GraphStatus::Paused, true));
        assert!(graph_message(&root, id).starts_with("Quota Claude à 90 %"));
        assert!(apply_quota(&ctx, &graph, "Claude", 10).unwrap());
        assert_eq!((status(), quota()), (GraphStatus::Running, false));

        // Annulé pendant la pause de quota : pas de reprise.
        apply_quota(&ctx, &graph, "Claude", 90).unwrap();
        set_status(&db, id, GraphStatus::Cancelled, Some("annulé")).unwrap();
        assert!(!apply_quota(&ctx, &graph, "Claude", 10).unwrap());
        assert_eq!(status(), GraphStatus::Cancelled);

        // Arrêt demandé, statut pas encore écrit (fermeture d'IDEuh) : rien n'est écrit non plus.
        set_status(&db, id, GraphStatus::Paused, Some("manuelle")).unwrap();
        run.stop.store(true, Ordering::SeqCst);
        assert!(!apply_quota(&ctx, &graph, "Claude", 10).unwrap());
        assert_eq!(
            (status(), graph_message(&root, id).as_str()),
            (GraphStatus::Paused, "manuelle")
        );
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Graphe repris (déjà « en cours ») alors que la pause de quota est encore notée : la baisse du
    /// quota la lève quand même, au lieu de la laisser posée pour toujours.
    #[test]
    fn a_quota_drop_clears_the_pause_of_a_graph_already_running() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("quota-running", &nodes);
        let db = open_db(&root).unwrap();
        let run = Arc::new(Runner::default());
        let ctx = test_ctx(&core, &root, id, &run);
        let mut graph = load_graph(&db, id).unwrap();
        graph.config.pause_at = 80;
        run.quota_paused.store(true, Ordering::SeqCst);
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        assert!(apply_quota(&ctx, &graph, "Claude", 10).unwrap());
        assert!(!run.quota_paused.load(Ordering::SeqCst));
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Running);
        // La pause de quota peut se poser à nouveau.
        apply_quota(&ctx, &graph, "Claude", 90).unwrap();
        assert!(run.quota_paused.load(Ordering::SeqCst));
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Reprise manuelle pendant une pause de quota, boucle toujours en marche : les nœuds prêts
    /// démarrent.
    #[test]
    fn a_manual_resume_lifts_the_quota_pause() {
        let nodes = [
            small_node("h", NodeKind::Human, None, &[]),
            small_node("k", NodeKind::Human, None, &["h"]),
        ];
        let (root, id, core, _recorder) = project_with_core("quota-resume", &nodes);
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| awaits_decision(&root, id, "h")));
        let run = existing_runner(&root, id).unwrap();
        let db = open_db(&root).unwrap();
        with_plan(&root, id, || {
            run.quota_paused.store(true, Ordering::SeqCst);
            set_status(&db, id, GraphStatus::Paused, Some("Quota")).unwrap();
        });
        node_action(&root, id, "h", NodeAction::Done).unwrap();
        let waiting = ("ready".to_string(), Some("en attente : quota".to_string()));
        assert!(wait_until(|| node_row(&root, id, "k") == waiting));
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(!run.quota_paused.load(Ordering::SeqCst));
        assert!(
            wait_until(|| node_row(&root, id, "k").0 == "blocked"),
            "le graphe repart"
        );
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Running);
        pause(&root, id).unwrap();
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        drop((db, run));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Nœud arrêté dont le fil n'est pas tout à fait terminé : une décision, une correction ou une
    /// consigne attend sa fin au lieu d'être refusée. Un nœud qui travaille reste refusé aussitôt.
    #[test]
    fn a_decision_waits_for_the_end_of_a_stopped_node() {
        type Decide = fn(&Path, i64) -> Result<()>;
        let decisions: [(&str, NodeKind, Decide); 3] = [
            ("done", NodeKind::Human, |root, id| {
                node_action(root, id, "h", NodeAction::Done).map(|_| ())
            }),
            ("fix", NodeKind::Human, |root, id| {
                let request = FixRequest {
                    instruction: "corrige".into(),
                    ..Default::default()
                };
                fix(root, id, "h", &request, &[]).map(|_| ())
            }),
            ("instruct", NodeKind::Agent, |root, id| {
                instruct(root, id, "h", "continue")
            }),
        ];
        for (name, kind, decide) in decisions {
            let nodes = [small_node("h", kind, None, &[])];
            let (root, id, core, _recorder) = project_with_core(&format!("finishing-{name}"), &nodes);
            let run = runner(&root, id);
            run.active.lock().unwrap().insert("h".into());
            let ctx = test_ctx(&core, &root, id, &run);

            ctx.set("h", NodeState::Running, None).unwrap();
            let t0 = Instant::now();
            let err = decide(&root, id).unwrap_err().to_string();
            assert!(err.contains("en cours d'exécution"), "{name} : {err}");
            assert!(t0.elapsed() < FINISHING_WAIT, "{name} : refusé sans attendre");

            ctx.block("h", AlertKind::Action, "à vous").unwrap();
            let decision = {
                let root = root.clone();
                std::thread::spawn(move || decide(&root, id).map_err(|e| e.to_string()))
            };
            std::thread::sleep(Duration::from_millis(300));
            assert!(!decision.is_finished(), "{name} : attend la fin du fil");
            run.ended("h");
            assert_eq!(decision.join().unwrap(), Ok(()), "{name}");
            release(&root, id);
            crate::test_util::remove_dir(root.parent().unwrap());
        }
    }

    /// Lecture des marques : aucune écriture sans marque à réarmer, et une base occupée ne fait que
    /// remettre le passage au suivant.
    #[test]
    fn reading_pause_marks_does_not_write_and_tolerates_a_busy_database() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("marks-busy", &nodes);
        let ctx = test_ctx(&core, &root, id, &Arc::new(Runner::default()));
        let (db, writer) = (open_db(&root).unwrap(), open_db(&root).unwrap());
        db.execute_batch("PRAGMA busy_timeout = 0;").unwrap();
        let mark = |value: i64, state: &str| {
            writer
                .execute(
                    "UPDATE graph_nodes SET pause_after = ?1, state = ?2 WHERE graph_id = ?3",
                    params![value, state, id],
                )
                .unwrap();
        };
        // Marque armée, ou posée sur un nœud toujours arrêté : lecture seule, même base verrouillée.
        for (value, state, expected) in [(1, "merged", 1), (2, "blocked", 0)] {
            mark(value, state);
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
            assert_eq!(pause_point::reached(&db, id).unwrap().len(), expected);
            writer.execute_batch("ROLLBACK").unwrap();
        }
        // Nœud reparti : la marque est à réarmer, la base occupée le refuse pour cette fois.
        mark(2, "ready");
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let busy = pause_point::reached(&db, id);
        assert!(busy.is_err());
        assert!(unless_busy(&ctx, busy).unwrap().is_none());
        writer.execute_batch("ROLLBACK").unwrap();
        assert!(pause_point::reached(&db, id).unwrap().is_empty());
        mark(1, "merged");
        assert_eq!(pause_point::reached(&db, id).unwrap(), ["a"]);
        // Toute autre erreur reste une erreur.
        assert!(unless_busy::<()>(&ctx, Err(Error::msg("graphe introuvable"))).is_err());
        assert!(unless_busy::<()>(&ctx, Err(Error::msg("database is locked"))).is_err());
        // Occupée sans interruption au-delà de la limite : l'erreur est rendue.
        let busy = || {
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
            let refused = db.execute("DELETE FROM graph_events", []).map_err(sql);
            writer.execute_batch("ROLLBACK").unwrap();
            refused
        };
        let since = |ago: Duration| *ctx.runner.busy_since.lock().unwrap() = Instant::now().checked_sub(ago);
        since(BUSY_LIMIT / 2);
        assert!(unless_busy(&ctx, busy()).unwrap().is_none());
        since(BUSY_LIMIT + Duration::from_secs(1));
        assert!(unless_busy(&ctx, busy()).is_err());
        // Une étape réussie ne suffit pas (une lecture passe toujours), un passage complet si.
        since(BUSY_LIMIT / 2);
        unless_busy(&ctx, Ok(())).unwrap();
        assert!(ctx.runner.busy_since.lock().unwrap().is_some());
        ctx.runner.pass_done();
        assert!(ctx.runner.busy_since.lock().unwrap().is_none());
        drop((db, writer));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Nœud arrêté, marqué puis refusé : la marque part avec lui.
    #[test]
    fn rejecting_a_stopped_node_drops_its_pause_point() {
        let (root, id, _) = done_fixture("reject-mark");
        let marked = || {
            let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
            node_of(&graph, "h").unwrap().pause_after
        };
        pause_point::set(&root, id, "h", true).unwrap();
        assert!(marked());
        node_action(&root, id, "h", NodeAction::Reject).unwrap();
        assert_eq!(node_row(&root, id, "h").0, "failed");
        assert!(!marked());
        crate::test_util::remove_dir(root);
    }

    /// « Terminé » : le commit (retenu ici par un hook) se fait hors du plan. Le graphe reste
    /// modifiable, et le nœud, réservé, refuse une autre décision.
    #[cfg(unix)]
    #[test]
    fn hand_validation_commits_outside_the_plan() {
        use std::os::unix::fs::PermissionsExt;
        let (root, id, task_id) = done_fixture("outside-plan");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        std::fs::write(Path::new(&task.worktree).join("new.txt"), "travail").unwrap();
        let (started, go) = (root.join(".git/started"), root.join(".git/go"));
        let hook = root.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let script = format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
            started.display(),
            go.display()
        );
        std::fs::write(&hook, script).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let done = {
            let root = root.clone();
            std::thread::spawn(move || node_action(&root, id, "a", NodeAction::Done).map_err(|e| e.to_string()))
        };
        assert!(wait_until(|| started.exists()), "le commit n'a pas démarré");
        // Le plan est libre pendant le commit.
        pause_point::set(&root, id, "h", true).unwrap();
        let err = node_action(&root, id, "a", NodeAction::Retry).unwrap_err().to_string();
        assert!(err.contains("en cours d'exécution"), "{err}");
        assert!(!done.is_finished());
        std::fs::write(&go, "").unwrap();
        assert_eq!(done.join().unwrap(), Ok(true));
        assert_eq!(node_row(&root, id, "a").0, "integrating");
        assert!(existing_runner(&root, id).is_none(), "nœud rendu");
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// L'écriture finale de « Terminé » échoue : la tâche n'est pas en file non plus, et valider à
    /// nouveau reprend le travail déjà commité.
    #[test]
    fn a_failed_hand_validation_leaves_nothing_queued() {
        let (root, id, task_id) = done_fixture("rollback");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        std::fs::write(Path::new(&task.worktree).join("new.txt"), "travail").unwrap();
        db.execute_batch(
            "CREATE TRIGGER refus BEFORE UPDATE OF state ON graph_nodes WHEN NEW.state = 'integrating'
             BEGIN SELECT RAISE(ABORT, 'refusé'); END",
        )
        .unwrap();
        let queued = || crate::integration::item_status(&root, &task_id).unwrap();
        let err = node_action(&root, id, "a", NodeAction::Done).unwrap_err().to_string();
        assert!(err.contains("refusé"), "{err}");
        assert_eq!((node_row(&root, id, "a").0.as_str(), queued()), ("blocked", None));
        db.execute_batch("DROP TRIGGER refus").unwrap();
        assert!(node_action(&root, id, "a", NodeAction::Done).unwrap());
        assert_eq!(node_row(&root, id, "a").0, "integrating");
        assert_eq!(queued(), Some(crate::integration::ItemStatus::Queued));
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// « Repartir de zéro » : worktree supprimé hors du plan (vérifié par [`assert_outside_plan`]),
    /// puis nœud remis à neuf.
    #[test]
    fn reset_removes_the_worktree_outside_the_plan() {
        let (root, id, task_id) = done_fixture("reset");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        assert!(!node_action(&root, id, "a", NodeAction::Reset).unwrap());
        assert!(!Path::new(&task.worktree).exists());
        let graph = load_graph(&db, id).unwrap();
        let a = node_of(&graph, "a").unwrap();
        assert_eq!((a.state, a.task_id), (NodeState::Ready, None));
        assert!(existing_runner(&root, id).is_none(), "nœud rendu");
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Marque posée, nœud terminé pendant une pause manuelle : la reprise pose la pause de point
    /// avant que ses dépendants ne démarrent, au lieu d'effacer la marque.
    #[test]
    fn a_pause_point_survives_a_manual_pause() {
        let nodes = [
            small_node("h", NodeKind::Human, None, &[]),
            small_node("k", NodeKind::Human, None, &["h"]),
        ];
        let (root, id, core, _recorder) = project_with_core("pause-survives", &nodes);
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| awaits_decision(&root, id, "h")));
        pause_point::set(&root, id, "h", true).unwrap();
        assert!(pause(&root, id).unwrap());
        assert!(wait_until(|| status() == GraphStatus::Paused));
        // « h » se termine pendant la pause.
        node_action(&root, id, "h", NodeAction::Done).unwrap();
        assert_eq!(node_row(&root, id, "h").0, "merged");
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(
            || status() == GraphStatus::Paused && existing_runner(&root, id).is_none()
        ));
        assert!(graph_message(&root, id).contains("point de pause"));
        assert_eq!(node_row(&root, id, "k").0, "pending");
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Pause de quota en cours : une pause de point ne remplace ni son état ni son message, et sa
    /// marque attend la reprise du quota.
    #[test]
    fn a_point_pause_does_not_overwrite_a_quota_pause() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("pause-quota", &nodes);
        let db = open_db(&root).unwrap();
        db.execute(
            "UPDATE graph_nodes SET state = 'merged', pause_after = 1 WHERE graph_id = ?1",
            [id],
        )
        .unwrap();
        let quota = "Quota Claude à 90 % (seuil 80 %) : pause, reprise automatique quand il redescend.";
        set_status(&db, id, GraphStatus::Paused, Some(quota)).unwrap();
        let runner = Arc::new(Runner::default());
        runner.quota_paused.store(true, Ordering::SeqCst);
        let ctx = Ctx {
            core,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: runner.clone(),
        };
        let graph = load_graph(&db, id).unwrap();
        assert!(pause_point::pause_if_reached(&ctx, &db, &graph).unwrap().is_none());
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(
            (graph.status, graph_message(&root, id).as_str()),
            (GraphStatus::Paused, quota)
        );
        assert!(graph.nodes[0].pause_after, "la marque attend la reprise du quota");
        // Quota repassé : la pause de point se pose, avec son propre message.
        runner.quota_paused.store(false, Ordering::SeqCst);
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let graph = load_graph(&db, id).unwrap();
        assert!(pause_point::pause_if_reached(&ctx, &db, &graph).unwrap().is_some());
        assert!(graph_message(&root, id).contains("point de pause"));
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Gabarit : le titre et l'objectif d'un graphe ne réécrivent pas un nœud dont le fil est lancé,
    /// même encore « prêt » en base (même règle que l'enregistrement).
    #[test]
    fn rename_keeps_the_spec_of_a_launched_node() {
        let goal = format!("Traiter {}", crate::templates::PLACEHOLDER);
        let nodes = [
            small_node("a", NodeKind::Human, None, &[]),
            small_node("b", NodeKind::Human, None, &[]),
        ];
        let (root, id, _core, _recorder) = project_with_core("rename-launched", &nodes);
        let db = open_db(&root).unwrap();
        // Gabarit posé en base : la création refuse un {objectif} non rempli.
        for node in ["a", "b"] {
            let mut task = load_graph(&db, id)
                .unwrap()
                .nodes
                .iter()
                .find(|n| n.id == node)
                .unwrap()
                .task
                .clone();
            task.goal = goal.clone();
            db.execute(
                "UPDATE graph_nodes SET spec = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                params![serde_json::to_string(&task).unwrap(), id, node],
            )
            .unwrap();
        }
        db.execute("UPDATE graph_nodes SET state = 'ready' WHERE graph_id = ?1", [id])
            .unwrap();
        set_status(&db, id, GraphStatus::Paused, None).unwrap();
        let run = runner(&root, id);
        run.active.lock().unwrap().insert("a".into());
        crate::orchestrator::store::rename_graph(&root, id, "Autre titre", "le plan").unwrap();
        let graph = load_graph(&db, id).unwrap();
        let goal_of = |node: &str| graph.nodes.iter().find(|n| n.id == node).unwrap().task.goal.clone();
        assert_eq!(goal_of("a"), goal, "nœud lancé : spec inchangée");
        assert_eq!(goal_of("b"), "Traiter le plan", "nœud non lancé : objectif appliqué");
        run.active.lock().unwrap().clear();
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Relais d'une escalade : il hérite du point de pause, et le rend s'il est retiré.
    #[test]
    fn a_pause_point_follows_the_relay() {
        let nodes = [
            small_node("a", NodeKind::Human, None, &[]),
            small_node("r", NodeKind::Human, None, &[]),
        ];
        let (root, id, _core, _recorder) = project_with_core("pause-relay", &nodes);
        let db = open_db(&root).unwrap();
        let marks = || -> Vec<bool> {
            let graph = load_graph(&db, id).unwrap();
            graph.nodes.iter().map(|n| n.pause_after).collect()
        };
        pause_point::hand_over(&db, id, "a", "r").unwrap();
        assert_eq!(marks(), [false, false]);
        pause_point::set(&root, id, "a", true).unwrap();
        pause_point::hand_over(&db, id, "a", "r").unwrap();
        assert_eq!(marks(), [false, true]);
        pause_point::give_back(&db, id, "a").unwrap();
        assert!(marks()[0]);
        drop(db);
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Un nœud d'agent passe par la file d'intégration en tâche de fond (`spawn_worker`), sans
    /// Tauri. Un script tient lieu de `claude`.
    #[cfg(unix)]
    #[test]
    fn agent_node_goes_through_the_queue_without_tauri() {
        use std::os::unix::fs::PermissionsExt;
        let (root, id, core, recorder) = project_with_core("agent", &[small_node("a", NodeKind::Agent, None, &[])]);
        let claude = root.parent().unwrap().join("claude");
        std::fs::write(
            &claude,
            "#!/bin/sh\necho travail > agent.txt\necho '{\"type\":\"result\",\"is_error\":false,\"result\":\"fait\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = Settings::default();
        settings.claude.binary = claude.slash();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        recorder.take_events();

        start(&core, &root, id, &settings).unwrap();
        assert!(
            wait_until(|| matches!(node_row(&root, id, "a").0.as_str(), "merged" | "blocked" | "failed")),
            "{:?}",
            node_row(&root, id, "a")
        );
        assert_eq!(node_row(&root, id, "a"), ("merged".into(), None));
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert_eq!(
            std::fs::read_to_string(cwd.join("agent.txt")).unwrap().trim(),
            "travail"
        );
        // La file s'arrête d'elle-même une fois vide.
        assert!(wait_until(|| !crate::integration::is_processing(&root)));
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        assert!(graph_events(&recorder, &root).contains(&"tasks:queue"));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Travail validé à la main, graphe à l'arrêt : la file et le suivi du nœud tournent avec un
    /// contexte sans Tauri.
    #[test]
    fn done_runs_the_queue_without_tauri() {
        let (root, id, task_id) = done_fixture("core");
        let root = root.canonical().unwrap();
        let task = crate::tasks::list(&root).unwrap().remove(0);
        std::fs::write(Path::new(&task.worktree).join("new.txt"), "travail").unwrap();
        let base = std::env::temp_dir().join(format!("ideuh-core-done-{}", uuid::Uuid::new_v4()));
        let (core, recorder) = core_in(&base);
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        recorder.take_events();

        let shown = root.slash();
        let done = graph_node_action(&core, &shown, id, "a".into(), NodeAction::Done);
        crate::core::executor::block_on(done).unwrap();
        assert!(
            wait_until(|| node_row(&root, id, "a").0 != "integrating"),
            "{:?}",
            node_row(&root, id, "a")
        );
        assert_eq!(node_row(&root, id, "a").0, "merged");
        assert_eq!(
            crate::integration::item_status(&root, &task_id).unwrap(),
            Some(crate::integration::ItemStatus::Integrated)
        );
        assert!(wait_until(|| !crate::integration::is_processing(&root)));
        let seen = graph_events(&recorder, &root);
        assert!(
            seen.contains(&"graph:changed") && seen.contains(&"tasks:queue"),
            "{seen:?}"
        );
        crate::test_util::remove_dir(root);
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn escalated_node_refuses_verdicts() {
        let (root, id, _) = done_fixture("relay");
        let db = open_db(&root).unwrap();
        db.execute(
            "UPDATE graph_nodes SET state = 'escalated' WHERE graph_id = ?1 AND node_id = 'a'",
            [id],
        )
        .unwrap();
        let graph = load_graph(&db, id).unwrap();
        let mut spec = node_of(&graph, "a").unwrap().task.clone();
        spec.id = "a-relais".into();
        spec.climb = Some(crate::orchestrator::Climb {
            rung: 1,
            from: "a".into(),
            reason: "test".into(),
        });
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, 'a-relais', 99, ?2, 'pending')",
            params![id, serde_json::to_string(&spec).unwrap()],
        )
        .unwrap();
        for action in [NodeAction::Done, NodeAction::Skip, NodeAction::Reject] {
            let err = node_action(&root, id, "a", action).unwrap_err().to_string();
            assert!(err.contains("a-relais"), "{err}");
            assert_eq!(node_row(&root, id, "a").0, "escalated");
        }
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn same_env_failure_on_two_nodes_pauses_the_graph() {
        use crate::orchestrator::PlannedTask;
        let (root, id, _) = done_fixture("envpause");
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'running' WHERE id = ?1", [id])
            .unwrap();
        for (i, nid) in ["b", "c", "d"].into_iter().enumerate() {
            let spec = serde_json::to_string(&PlannedTask { ..node(nid, &[]).task }).unwrap();
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'running')",
                params![id, nid, 10 + i as i64, spec],
            )
            .unwrap();
        }
        let ctx = Ctx {
            core: core_in(&root).0,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: Arc::new(Runner::default()),
        };
        let broken = |gate: &str| crate::gates::GateResult {
            name: gate.into(),
            command: "cmd".into(),
            passed: false,
            code: Some(127),
            duration_ms: 0,
            output: String::new(),
            env_error: true,
            failures: Vec::new(),
            note: None,
            cause: Default::default(),
            cleanup_confirmed: true,
            process: None,
        };
        let status = || -> String {
            open_db(&root)
                .unwrap()
                .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        let sig = crate::tasks::env_signature(&[broken("tests")]).unwrap();
        // Un premier nœud : bloqué, signature retenue, graphe inchangé.
        ctx.block_env("a", &[broken("tests")]).unwrap();
        assert_eq!(status(), "running");
        assert_eq!(node_row(&root, id, "a").0, "blocked");
        assert!(ctx.runner.env_failures.lock().unwrap().contains_key(&sig));
        // Un nœud avec une autre signature : toujours pas de pause.
        ctx.block_env("b", &[broken("lint")]).unwrap();
        assert_eq!(status(), "running");
        // Le même échec sur un second nœud : pause, signature retirée.
        ctx.block_env("c", &[broken("tests")]).unwrap();
        assert_eq!(status(), "paused");
        assert!(!ctx.runner.env_failures.lock().unwrap().contains_key(&sig));
        // Comme une pause manuelle : agents arrêtés, nœuds en cours remis à reprendre.
        assert!(ctx.runner.stop.load(Ordering::SeqCst));
        assert!(ctx.runner.cancelled.load(Ordering::SeqCst));
        let t0 = Instant::now();
        while node_row(&root, id, "d").0 != "ready" && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(node_row(&root, id, "d").0, "ready");
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn done_without_work_is_merged_directly() {
        let (root, id, task_id) = done_fixture("empty");
        // Rien à intégrer : pas de file, donc rien à lancer.
        assert!(!node_action(&root, id, "a", NodeAction::Done).unwrap());
        assert_eq!(
            node_row(&root, id, "a"),
            ("merged".into(), Some("rien à intégrer".into()))
        );
        assert_eq!(crate::integration::item_status(&root, &task_id).unwrap(), None);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn done_on_human_node_is_unchanged() {
        let (root, id, _) = done_fixture("human");
        assert!(!node_action(&root, id, "h", NodeAction::Done).unwrap());
        assert_eq!(node_row(&root, id, "h"), ("merged".into(), None));
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn done_refuses_a_missing_worktree_with_commits() {
        let (root, id, task_id) = done_fixture("lost");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        std::fs::write(Path::new(&task.worktree).join("new.txt"), "travail").unwrap();
        crate::git_cli::git(Path::new(&task.worktree), &["add", "-A"], lc).unwrap();
        crate::git_cli::git(Path::new(&task.worktree), &["commit", "-qm", "travail"], lc).unwrap();
        // Worktree supprimé, branche intacte : rien n'est déclaré intégré à tort.
        crate::git_cli::git(&root, &["worktree", "remove", "--force", &task.worktree], lc).unwrap();
        let err = node_action(&root, id, "a", NodeAction::Done).unwrap_err();
        assert!(err.to_string().contains("n'existe plus"), "{err}");
        assert_eq!(node_row(&root, id, "a").0, "blocked");
        assert_eq!(crate::integration::item_status(&root, &task_id).unwrap(), None);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn done_refuses_a_merge_left_in_conflict() {
        let (root, id, task_id) = done_fixture("conflict");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        let wt = Path::new(&task.worktree);
        // La même ligne modifiée sur main et dans la tâche, puis main fusionnée dans la tâche.
        std::fs::write(root.join("a.txt"), "main").unwrap();
        crate::git_cli::git(&root, &["commit", "-qam", "main"], lc).unwrap();
        std::fs::write(wt.join("a.txt"), "tache").unwrap();
        crate::git_cli::git(wt, &["commit", "-qam", "tache"], lc).unwrap();
        assert!(crate::git_cli::git(wt, &["merge", "main"], lc).is_err());
        let head = crate::git_cli::git(wt, &["rev-parse", "HEAD"], lc).unwrap();
        // Conflit non résolu : refusé, rien n'est commité ni mis en file.
        let err = node_action(&root, id, "a", NodeAction::Done).unwrap_err().to_string();
        assert!(err.contains("a.txt") && err.contains("conflit"), "{err}");
        assert_eq!(node_row(&root, id, "a").0, "blocked");
        assert_eq!(crate::integration::item_status(&root, &task_id).unwrap(), None);
        assert_eq!(crate::git_cli::git(wt, &["rev-parse", "HEAD"], lc).unwrap(), head);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn done_with_missing_worktree_and_no_commit_is_merged() {
        let (root, id, task_id) = done_fixture("gone");
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        crate::git_cli::git(
            &root,
            &["worktree", "remove", "--force", &task.worktree],
            crate::git_cli::LOCAL_TIMEOUT,
        )
        .unwrap();
        assert!(!node_action(&root, id, "a", NodeAction::Done).unwrap());
        assert_eq!(
            node_row(&root, id, "a"),
            ("merged".into(), Some("rien à intégrer".into()))
        );
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn stopped_node_model_reaches_the_agent() {
        let (root, _, task_id) = done_fixture("model");
        let db = open_db(&root).unwrap();
        let start = |model: Option<&str>| {
            // Démarrage d'un tour : le modèle du nœud est repris par la tâche, puis passé à l'agent.
            agent::sync_model(&db, &task_id, model).unwrap();
            let row = crate::tasks::find(&db, &task_id).unwrap();
            let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
            let (args, _) =
                crate::assistants::claude::launch::agent_options(&row, &task, &Settings::default(), "", true, &[])
                    .unwrap();
            args.windows(2).any(|w| w[0] == "--model" && w[1] == "opus")
        };
        assert!(!start(None));
        // Nœud arrêté passé à « opus » : au prochain démarrage, l'agent part sur opus.
        assert!(start(Some("opus")));
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn read_only_dirs_reach_the_agent_as_read_only() {
        let (root, _, task_id) = done_fixture("readonly");
        // Hors du projet : un dossier du dépôt serait refusé.
        let dir = PathBuf::from(format!("{}-autre-projet", root.display()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = open_db(&root).unwrap();
        let row = crate::tasks::find(&db, &task_id).unwrap();
        let task = crate::tasks::info(&db, &root, (&root, Path::new("")), &row);
        let read_only = crate::orchestrator::read_only_dirs(&root, &[dir.to_string_lossy().into_owned()], &[]).unwrap();
        let (args, _) =
            crate::assistants::claude::launch::agent_options(&row, &task, &Settings::default(), "", true, &read_only)
                .unwrap();
        // `--add-dir` suivi de son dossier, puis d'un autre drapeau (il ne doit pas avaler la consigne).
        let at = args.iter().position(|a| a == "--add-dir").expect("--add-dir");
        assert_eq!(args[at + 1], read_only[0], "{args:?}");
        assert!(args[at + 2].starts_with("--"), "{args:?}");
        // Réglages : écriture refusée dans le dossier, lecture et bac à sable en lecture seule.
        let settings = args.iter().skip_while(|a| *a != "--settings").nth(1).unwrap();
        let text = std::fs::read_to_string(settings).unwrap_or_else(|_| settings.clone());
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let deny = json["permissions"]["deny"].to_string();
        // Même syntaxe que les règles de permission (`//c/...` sous Windows).
        let abs = crate::assistants::claude::hooks::permission_path(&read_only[0]);
        assert!(deny.contains(&format!("Edit({abs}/**)")), "{deny}");
        assert!(!deny.contains("Read("), "{deny}");
        assert_eq!(
            json["sandbox"]["filesystem"]["denyWrite"],
            serde_json::json!([read_only[0]])
        );
        assert_eq!(
            json["sandbox"]["filesystem"]["allowRead"],
            serde_json::json!([read_only[0]])
        );
        drop(db);
        crate::test_util::remove_dir(root);
        crate::test_util::remove_dir(dir);
    }

    #[test]
    fn recovers_after_crash() {
        let root = std::env::temp_dir().join(format!("ideuh-crash-{}", uuid::Uuid::new_v4()));
        let wt = crate::tasks::worktrees_dir(&root).join("t1");
        std::fs::create_dir_all(&wt).unwrap();
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', '', '', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        // Agent resté en vie (IDEuh planté) : processus dans le worktree, chef de son groupe.
        #[cfg(unix)]
        let mut agent = std::process::Command::new("sleep");
        #[cfg(unix)]
        agent.arg("60");
        #[cfg(windows)]
        let mut agent = crate::platform::sh();
        #[cfg(windows)]
        agent.args(["-c", "sleep 60"]);
        agent.current_dir(&wt);
        let mut agent = crate::platform::new_group(&mut agent).spawn().unwrap();
        let spec = serde_json::to_string(&node("t1", &[]).task).unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, pid) VALUES (?1, 't1', 0, ?2, 'running', ?3)",
            params![id, spec, agent.id()],
        )
        .unwrap();
        let turn = crate::turns::Turn::of_model("sonnet").graph(id, Some("t1"));
        crate::turns::begin(&db, crate::turns::TurnKind::Agent, &turn).unwrap();
        // Lancé à t = 1000 s, dernier signe de vie de l'agent à t = 2000 s.
        log_event(&db, id, None, "running", "").unwrap();
        db.execute("UPDATE graph_events SET at = 1000", []).unwrap();
        db.execute("UPDATE turns SET started_at = 2000000", []).unwrap();

        recover(&root).unwrap();
        // L'agent orphelin est arrêté, le nœud prêt à reprendre, son tour marqué interrompu.
        let t0 = Instant::now();
        while agent.try_wait().unwrap().is_none() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(agent.try_wait().unwrap().is_some());
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(
            (graph.status, graph.nodes[0].state),
            (GraphStatus::Paused, NodeState::Ready)
        );
        assert!(crate::turns::last_agent_interrupted(&db, id, "t1").unwrap());
        // Temps d'exécution arrêté au dernier signe de vie, pas à la réouverture.
        assert_eq!(crate::turns::graph_stats(&root, id).unwrap().running_secs, 1000);
        let pid: Option<u32> = db
            .query_row("SELECT pid FROM graph_nodes WHERE graph_id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(pid, None);
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Un agent resté dans l'ancien dossier des worktrees (migration reportée) est arrêté aussi.
    #[test]
    fn kill_orphans_in_legacy_worktrees() {
        let root = std::env::temp_dir().join(format!("ideuh-orphan-{}", uuid::Uuid::new_v4()));
        let wt = root.join(crate::tasks::LEGACY_WORKTREES_DIR).join("t1");
        std::fs::create_dir_all(&wt).unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let wt = crate::platform::Canonicalize::canonical(wt.as_path()).unwrap();
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', '', '', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        #[cfg(unix)]
        let mut agent = std::process::Command::new("sleep");
        #[cfg(unix)]
        agent.arg("60");
        #[cfg(windows)]
        let mut agent = crate::platform::sh();
        #[cfg(windows)]
        agent.args(["-c", "sleep 60"]);
        agent.current_dir(&wt);
        let mut agent = crate::platform::new_group(&mut agent).spawn().unwrap();
        let spec = serde_json::to_string(&node("t1", &[]).task).unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, pid) VALUES (?1, 't1', 0, ?2, 'running', ?3)",
            params![id, spec, agent.id()],
        )
        .unwrap();
        kill_orphans(&root, &db, id).unwrap();
        let t0 = Instant::now();
        while agent.try_wait().unwrap().is_none() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(agent.try_wait().unwrap().is_some());
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Bout en bout avec de vrais agents (Codex CLI connecté) : `cargo test end_to_end -- --ignored`.
    #[test]
    #[ignore]
    fn codex_agents_end_to_end() {
        agents_end_to_end(AssistantId::CODEX, "");
    }

    /// Graphe d'un seul nœud de tests, dans un dépôt vide ; renvoie (racine, graphe, clé de ses gates).
    fn graph_with_test_node(tag: &str) -> (PathBuf, i64, String) {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        git2::Repository::init(&root).unwrap();
        let node = PlannedTask {
            // Identifiant propre au test : le registre des vérifications est commun à tous les tests.
            id: tag.into(),
            title: "Tests".into(),
            goal: "tests".into(),
            kind: NodeKind::Test,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: Some("true".into()),
            depends: vec![],
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: crate::orchestrator::Risk::Low,
        };
        let id = crate::orchestrator::create_graph(&root, "g", "", &[node])
            .unwrap()
            .graph
            .id;
        let key = crate::tasks::verify::node_gate_key(&root, id, tag);
        (root, id, key)
    }

    fn graph_message(root: &Path, id: i64) -> String {
        open_db(root)
            .unwrap()
            .query_row("SELECT COALESCE(message, '') FROM graphs WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    /// Le nœud attend une décision. Son fil peut être encore en train de se terminer : une décision
    /// prise tout de suite l'attend ([`wait_finishing`]).
    fn awaits_decision(root: &Path, id: i64, node: &str) -> bool {
        node_row(root, id, node).0 == "blocked"
    }

    fn wait_until(what: impl Fn() -> bool) -> bool {
        let t0 = Instant::now();
        while !what() && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        what()
    }

    /// Une gate « held » (scope encore inscrit, hors registre) compte comme une vérification en
    /// cours : la pause ne confirme pas, le dit, puis remplace le message quand la gate sort.
    #[test]
    fn pause_waits_for_a_held_gate_and_settles_its_message() {
        let (root, id, key) = graph_with_test_node("pause-held");
        let db = open_db(&root).unwrap();
        // Sans rien en cours : arrêt confirmé tout de suite.
        assert!(pause(&root, id).unwrap());
        assert_eq!(graph_message(&root, id), PAUSED);
        // Une gate confiée en arrière-plan : son scope reste inscrit pour la clé du nœud.
        let lease = crate::platform::register_scope("ideuh-gate-0-0-held", 0, &key, "tests", "cargo test");
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        assert!(!pause(&root, id).unwrap(), "une gate held n'est pas « sortie »");
        assert_eq!(graph_message(&root, id), PAUSED_UNCONFIRMED);
        // Elle sort en arrière-plan : le message normal revient, le graphe étant toujours en pause.
        drop(lease);
        assert!(
            wait_until(|| graph_message(&root, id) == PAUSED),
            "{}",
            graph_message(&root, id)
        );
        crate::test_util::remove_dir(root);
    }

    /// Le message « non confirmé » n'écrase pas une décision plus récente (reprise, annulation).
    #[test]
    fn a_late_stop_does_not_overwrite_a_newer_message() {
        let (root, id, key) = graph_with_test_node("pause-late");
        let db = open_db(&root).unwrap();
        let lease = crate::platform::register_scope("ideuh-gate-0-0-late", 0, &key, "tests", "cargo test");
        assert!(!pause(&root, id).unwrap());
        set_status(&db, id, GraphStatus::Running, Some("repris")).unwrap();
        // Tant que la gate tient son scope, le fil d'arrière-plan attend : il n'a rien conclu.
        assert!(
            !settled(&root, id),
            "le fil d'attente ne conclut pas gate encore vivante"
        );
        drop(lease);
        // Attente bornée sur la condition : le fil de `settle_stop` de ce graphe sort une fois la
        // gate sortie ; sa condition (graphe en pause, message non confirmé) est alors évaluée,
        // et fausse.
        assert!(wait_until(|| settled(&root, id)), "le fil d'attente n'a pas conclu");
        assert_eq!(graph_message(&root, id), "repris");
        let status: String = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "running", "la décision plus récente reste en place");
        crate::test_util::remove_dir(root);
    }

    /// Le fil de [`settle_stop`] de ce graphe est-il sorti ?
    fn settled(root: &Path, id: i64) -> bool {
        SETTLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(r, g)| r == root && *g == id)
    }

    /// Ajoute au graphe un nœud `kind` en cours, de commande `command`.
    fn add_running_node(root: &Path, id: i64, nid: &str, kind: NodeKind, command: &str) {
        use crate::orchestrator::PlannedTask;
        let mut n = node(nid, &[]);
        n.task.kind = kind;
        n.task.command = Some(command.into());
        let spec = serde_json::to_string(&PlannedTask { ..n.task.clone() }).unwrap();
        open_db(root)
            .unwrap()
            .execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, 50, ?3, 'running')",
                params![id, nid, spec],
            )
            .unwrap();
    }

    /// Une commande de nœud shell en cours à la pause : inscrite comme une vérification, elle est
    /// annulée et attendue ; « arrêt confirmé » veut dire que son scope est sorti.
    #[test]
    fn pause_stops_and_waits_for_a_running_shell_node() {
        let (root, id, _) = done_fixture("pause-shell");
        // Identifiant propre au test : le registre des vérifications est commun à tous les tests.
        let nid = format!("shell-{}", uuid::Uuid::new_v4().simple());
        add_running_node(&root, id, &nid, NodeKind::Shell, "sleep 300");
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let key = vec![crate::tasks::verify::node_gate_key(&root, id, &nid)];
        let ctx = Ctx {
            core: core_in(&root).0,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: Arc::new(Runner::default()),
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let shell = {
            let nid = nid.clone();
            std::thread::spawn(move || {
                let out = nodes::run_node(&ctx, &nid);
                let _ = done_tx.send(());
                out
            })
        };
        assert!(
            wait_until(|| crate::platform::any_live_scope_for(&key)),
            "la commande shell n'a pas démarré sous la clé de son nœud"
        );
        assert!(crate::tasks::verify::is_running(&key));
        // Sans fil d'exécution du graphe : la pause passe par l'arrêt des vérifications seul. La
        // commande est tuée par l'annulation : l'attente, bornée seulement par la condition (sortie
        // du scope), doit confirmer l'arrêt, sans dépendre de la vitesse de la machine.
        assert!(
            pause_waiting(&root, id, Duration::from_secs(30)).unwrap(),
            "arrêt non confirmé alors que la commande est annulée"
        );
        assert!(
            !crate::tasks::verify::is_running(&key),
            "scope encore vivant après « arrêt confirmé »"
        );
        assert!(
            done_rx.recv_timeout(Duration::from_secs(30)).is_ok(),
            "le fil du nœud shell n'est pas sorti"
        );
        let _ = shell.join();
        assert_eq!(graph_message(&root, id), PAUSED);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Pause sur un échec d'environnement commun : `block_env` rend la main sans attendre l'arrêt,
    /// qui se fait en arrière-plan ; non confirmé (gate encore inscrite), il le dit, puis remet
    /// le message de pause quand la gate sort.
    #[test]
    fn env_pause_stops_in_background_and_settles_its_message() {
        let (root, id, task_id) = done_fixture("envpause-async");
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let ctx = Ctx {
            core: core_in(&root).0,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: Arc::new(Runner::default()),
        };
        let broken = crate::gates::GateResult {
            name: "tests".into(),
            command: "cmd".into(),
            passed: false,
            code: Some(127),
            duration_ms: 0,
            output: String::new(),
            env_error: true,
            failures: Vec::new(),
            note: None,
            cause: Default::default(),
            cleanup_confirmed: true,
            process: None,
        };
        // Une gate de la tâche du nœud « a », confiée en arrière-plan : scope encore inscrit.
        let unit = format!("ideuh-gate-0-0-{}", uuid::Uuid::new_v4().simple());
        let lease = crate::platform::register_scope(&unit, 0, &task_id, "tests", "cargo test");
        ctx.block_env("a", std::slice::from_ref(&broken)).unwrap();
        ctx.block_env("h", std::slice::from_ref(&broken)).unwrap();
        // La pause est posée tout de suite, sans attendre l'arrêt.
        let status: String = db
            .query_row("SELECT status FROM graphs WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "paused");
        assert!(ctx.runner.cancelled.load(Ordering::SeqCst));
        // Arrêt non confirmé en arrière-plan : il est dit dans le message.
        assert!(
            wait_until(|| graph_message(&root, id).ends_with(UNCONFIRMED_NOTE)),
            "{}",
            graph_message(&root, id)
        );
        // La gate sort : le message de pause revient, sans la note.
        drop(lease);
        assert!(
            wait_until(|| {
                let m = graph_message(&root, id);
                m.starts_with("Graphe mis en pause") && !m.contains(UNCONFIRMED_NOTE)
            }),
            "{}",
            graph_message(&root, id)
        );
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// L'attente d'un arrêt distingue une vérification en cours, sa sortie, et une base illisible
    /// (rien n'est alors confirmé, même si plus rien ne tourne).
    #[test]
    fn wait_stopped_confirms_the_exit_but_never_an_unreadable_base() {
        let (root, id, key) = graph_with_test_node("wait-stopped");
        let soon = || Instant::now() + Duration::from_millis(100);
        let reg = crate::tasks::verify::Registration::with(&key, crate::process::Cancel::new());
        assert!(!wait_stopped(&root, id, soon()), "la vérification tourne encore");
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait_stopped(&root, id, Instant::now() + Duration::from_secs(30)));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!waiting.is_finished(), "elle est attendue");
            drop(reg);
            assert!(waiting.join().unwrap(), "elle est sortie");
        });
        let dir = root.join(crate::tasks::STATE_DIR);
        for journal in ["ideuh.db-wal", "ideuh.db-shm"] {
            let _ = std::fs::remove_file(dir.join(journal));
        }
        std::fs::write(dir.join("ideuh.db"), "pas une base ".repeat(100)).unwrap();
        assert!(!wait_stopped(&root, id, soon()), "base illisible");
        crate::test_util::remove_dir(root);
    }

    /// Avant une extinction, un graphe en pause de quota sans agent garde son message et sa reprise
    /// automatique ; un graphe annulé dont un nœud sort encore reste annulé.
    #[test]
    fn a_power_off_pause_only_touches_a_running_graph() {
        let (root, id, _) = graph_with_test_node("power-pause");
        let db = open_db(&root).unwrap();
        let run = runner(&root, id);
        run.quota_paused.store(true, Ordering::SeqCst);
        set_status(&db, id, GraphStatus::Paused, Some("Quota")).unwrap();
        assert_eq!(pause_for_power_off(&root, id).unwrap(), (false, None));
        assert_eq!(graph_message(&root, id), "Quota");
        assert!(run.quota_paused.load(Ordering::SeqCst));

        run.active.lock().unwrap().insert("n".into());
        set_status(&db, id, GraphStatus::Cancelled, Some("annulé")).unwrap();
        assert_eq!(pause_for_power_off(&root, id).unwrap(), (false, None));
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Cancelled);
        run.active.lock().unwrap().clear();

        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let (stopped, event) = pause_for_power_off(&root, id).unwrap();
        assert!(stopped);
        let graph = load_graph(&db, id).unwrap();
        assert!(still_paused_by(&db, &graph, event.unwrap()).unwrap());
        pause(&root, id).unwrap();
        assert!(
            !still_paused_by(&db, &graph, event.unwrap()).unwrap(),
            "pause de l'utilisateur"
        );
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Pause de quota avec un agent qui finit : l'extinction l'arrête, puis le graphe repart si la
    /// machine reste allumée. Une pause de l'utilisateur n'est pas reprise.
    #[test]
    fn a_quota_pause_stopped_for_a_power_off_resumes() {
        let nodes = [small_node("a", NodeKind::Human, None, &[])];
        let (root, id, core, _recorder) = project_with_core("power-quota", &nodes);
        let db = open_db(&root).unwrap();
        start(&core, &root, id, &Settings::default()).unwrap();
        assert!(wait_until(|| awaits_decision(&root, id, "a")));
        assert!(wait_until(|| active_nodes(&root, id).is_empty()));
        let run = existing_runner(&root, id).unwrap();
        with_plan(&root, id, || {
            run.quota_paused.store(true, Ordering::SeqCst);
            run.active.lock().unwrap().insert("agent".into());
            set_status(&db, id, GraphStatus::Paused, Some("Quota")).unwrap();
        });
        assert!(runs_before_power_off(&root, id));
        let (stopped, event) = pause_for_power_off(&root, id).unwrap();
        assert!(stopped);
        assert!(!runs_before_power_off(&root, id));
        run.ended("agent");
        resume_after_power_off(&core, &root, id, event.expect("à reprendre")).unwrap();
        assert_eq!(load_graph(&db, id).unwrap().status, GraphStatus::Running);
        let run = existing_runner(&root, id).unwrap();
        assert!(run.scheduling.load(Ordering::SeqCst), "sa boucle tourne");

        // En pause par l'utilisateur, avec un nœud réservé par une décision en cours.
        pause(&root, id).unwrap();
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        let run = runner(&root, id);
        run.active.lock().unwrap().insert("a".into());
        assert_eq!(pause_for_power_off(&root, id).unwrap(), (true, None));
        run.ended("a");
        assert!(wait_until(|| existing_runner(&root, id).is_none()));
        drop((db, run));
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Gates de l'intégration d'une tâche du graphe : la pause ne les arrête pas et le dit ;
    /// l'annulation les annule et, tant que l'inscription est tenue, ne confirme pas l'arrêt.
    #[test]
    fn integration_gates_are_named_by_pause_and_stopped_by_cancel() {
        let (root, id, _) = graph_with_test_node("integration-key");
        let key = crate::tasks::verify::integration_key(&root, id);
        // Gate tenue ouverte jusqu'à `drop(reg)` : l'issue des appels ci-dessous en découle.
        let reg = crate::tasks::verify::Registration::with(&key, crate::process::Cancel::new());
        assert!(pause(&root, id).unwrap(), "la pause n'attend pas l'intégration");
        assert_eq!(graph_message(&root, id), PAUSED_INTEGRATING);
        assert!(!reg.cancel.requested(), "la pause ne doit pas annuler l'intégration");
        assert!(!cancel(&root, id, false).unwrap(), "l'intégration tourne encore");
        assert!(reg.cancel.requested(), "l'annulation doit viser l'intégration");
        assert_eq!(graph_message(&root, id), CANCELLED_UNCONFIRMED);
        drop(reg);
        assert!(
            wait_until(|| graph_message(&root, id) == "Exécution annulée."),
            "{}",
            graph_message(&root, id)
        );
        crate::test_util::remove_dir(root);
    }

    /// L'annulation attend la sortie réelle de l'intégration : la gate est tenue ouverte jusqu'au
    /// signal d'annulation, l'appel reste bloqué tant qu'elle n'est pas sortie, puis confirme.
    #[test]
    fn cancel_confirms_once_the_integration_gate_has_exited() {
        let (root, id, _) = graph_with_test_node("integration-exit");
        let key = crate::tasks::verify::integration_key(&root, id);
        let reg = crate::tasks::verify::Registration::with(&key, crate::process::Cancel::new());
        let handle = {
            let root = root.clone();
            std::thread::spawn(move || cancel_waiting(&root, id, false, Duration::from_secs(60)))
        };
        // Le signal d'annulation est la condition : la gate le voit, puis reste « en cours ».
        assert!(
            wait_until(|| reg.cancel.requested()),
            "l'annulation n'a pas visé l'intégration"
        );
        assert!(!handle.is_finished(), "l'annulation n'attend pas la sortie de la gate");
        drop(reg);
        assert!(
            handle.join().unwrap().unwrap(),
            "arrêt confirmé une fois la gate sortie"
        );
        assert_eq!(graph_message(&root, id), "Exécution annulée.");
        crate::test_util::remove_dir(root);
    }

    /// Reprise d'un graphe en pause : un scope de gate de cette instance que plus personne
    /// n'enregistre est arrêté (il ne bloque pas la file). Sans systemd utilisateur : sans objet.
    #[cfg(target_os = "linux")]
    #[test]
    fn resume_stops_unowned_gate_scopes() {
        let (root, id, _) = graph_with_test_node("resume-orphan");
        let unit = crate::platform::gate_unit(&uuid::Uuid::new_v4().simple().to_string());
        let spawned = std::process::Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                "--quiet",
                &format!("--unit={unit}"),
                "sleep",
                "300",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else { return };
        let active = || {
            std::process::Command::new("systemctl")
                .args(["--user", "is-active", "--quiet", &format!("{unit}.scope")])
                .status()
                .is_ok_and(|s| s.success())
        };
        if !wait_until_short(&active) {
            // Pas de systemd utilisateur ici : rien à vérifier.
            let _ = child.kill();
            crate::test_util::remove_dir(root);
            return;
        }
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Paused, Some(PAUSED)).unwrap();
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        let _ = start(&core_in(&root).0, &root, id, &settings);
        let stopped = wait_until(|| !active());
        let _ = cancel(&root, id, false);
        let _ = child.kill();
        let _ = child.wait();
        assert!(stopped, "le scope sans propriétaire devait être arrêté à la reprise");
        crate::test_util::remove_dir(root);
    }

    #[cfg(target_os = "linux")]
    fn wait_until_short(what: &dyn Fn() -> bool) -> bool {
        let t0 = Instant::now();
        while !what() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        what()
    }

    /// Un agent (assistant déclaré, sans modèle) qui dépasse sa limite de mémoire : son nœud échoue
    /// avec la limite dans le message, celui d'à côté va au bout de son tour.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_agent_out_of_memory_only_fails_its_node() {
        use crate::orchestrator::PlannedTask;
        if !crate::platform::scope_available(crate::platform::SYSTEMD_RUN, "60M") {
            eprintln!("ignoré : systemd-run --user --scope indisponible sur ce système");
            return;
        }
        let _registry = crate::assistants::registry_lock();
        let root = std::env::temp_dir().join(format!("ideuh-oom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        std::fs::write(root.join("README.md"), "x\n").unwrap();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
            &["add", "-A"],
            &["commit", "-qm", "init"],
        ] {
            crate::git_cli::git(&root, a, lc).unwrap();
        }
        // La consigne choisit le comportement : `tail` garde en mémoire une ligne sans fin.
        let script = "case \"$0\" in *GOURMAND*) exec tail /dev/zero ;; *) echo x > sobre.txt; echo fini ;; esac";
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        settings.tasks.memory_max = "60M".into();
        settings.assistants.escalation = false;
        settings.assistants.custom = vec![crate::assistants::Declaration {
            id: "essai-memoire".into(),
            name: "Essai".into(),
            binary: "/bin/sh".into(),
            stream: "text".into(),
            command: vec!["-c".into(), script.into(), "{prompt}".into()],
            ..Default::default()
        }];
        let (core, _) = core_in(&root);
        core.assistants.declare(&settings.assistants.custom);
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            parallelism: 2,
            executor: crate::assistants::AssistantId::stored("essai-memoire").unwrap(),
            autonomy: crate::tasks::Autonomy::Bypass,
            ..Default::default()
        };
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        for (i, (n, goal)) in [("gourmand", "GOURMAND"), ("sobre", "rien")].iter().enumerate() {
            let task = PlannedTask {
                id: n.to_string(),
                title: n.to_string(),
                goal: goal.to_string(),
                kind: NodeKind::Agent,
                repo: String::new(),
                climb: None,
                effort: None,
                tier: None,
                command: None,
                depends: vec![],
                paths: vec![format!("{n}.txt")],
                locks: vec![],
                acceptance: vec![],
                checks: vec![],
                read_only_paths: vec![],
                power_off: Default::default(),
                risk: crate::orchestrator::Risk::Low,
            };
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
                params![id, n, i as i64, serde_json::to_string(&task).unwrap()],
            )
            .unwrap();
        }
        let node = |n: &str| -> (NodeState, Option<String>) {
            db.query_row(
                "SELECT state, message FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                params![id, n],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        start(&core, &root, id, &settings).unwrap();
        // Au-delà de `MemoryHigh`, le noyau freine l'agent avant que `MemoryMax` ne le tue : de 20 à 60 s
        // selon la charge de la machine.
        let t0 = Instant::now();
        while (node("gourmand").0 != NodeState::Blocked || node("sobre").0 != NodeState::Merged)
            && t0.elapsed() < Duration::from_secs(240)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        let (state, message) = node("gourmand");
        assert_eq!(state, NodeState::Blocked, "{message:?}");
        assert!(
            message
                .as_deref()
                .is_some_and(|m| m.contains("tué faute de mémoire, limite 60M")),
            "{message:?}"
        );
        assert_eq!(node("sobre").0, NodeState::Merged, "{:?}", node("sobre").1);
        let _ = cancel(&root, id, false);
        let t1 = Instant::now();
        while has_activity(&root) && t1.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Même parcours sous Claude (modèle haiku, peu coûteux).
    /// Pause pendant que les agents travaillent : ils s'arrêtent tout de suite, leurs nœuds
    /// redeviennent prêts, et la reprise relance leurs sessions jusqu'au bout.
    #[test]
    #[ignore]
    fn pause_stops_agents_then_resumes() {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-pause-{}", uuid::Uuid::new_v4()));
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
        std::fs::write(root.join("README.md"), "x\n").unwrap();
        crate::git_cli::git(&root, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&root, &["commit", "-qm", "init"], lc).unwrap();
        let task = |id: &str| PlannedTask {
            id: id.into(),
            title: format!("Fichier {id}"),
            goal: format!("Lance d'abord la commande `sleep 25`, puis crée le fichier {id}.txt contenant le mot {id}."),
            kind: NodeKind::Agent,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: vec![],
            paths: vec![format!("{id}.txt")],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: crate::orchestrator::Risk::Low,
        };
        let db = open_db(&root).unwrap();
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            agent_model: "haiku".into(),
            parallelism: 3,
            autonomy: crate::tasks::Autonomy::Bypass,
            ..Default::default()
        };
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        for (i, n) in ["a", "b", "c"].iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
                params![id, n, i as i64, serde_json::to_string(&task(n)).unwrap()],
            )
            .unwrap();
        }
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        let states = || -> Vec<(String, NodeState)> {
            let db = open_db(&root).unwrap();
            let mut s = db
                .prepare("SELECT node_id, state FROM graph_nodes WHERE graph_id = ?1 ORDER BY position")
                .unwrap();
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let t0 = Instant::now();
        while existing_runner(&root, id).is_none_or(|r| r.pids.lock().unwrap().len() < 3)
            && t0.elapsed() < Duration::from_secs(120)
        {
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_secs(8));
        let pids: Vec<u32> = existing_runner(&root, id)
            .unwrap()
            .pids
            .lock()
            .unwrap()
            .values()
            .copied()
            .collect();
        eprintln!("avant pause : {:?} / agents {pids:?}", states());
        let paused_at = Instant::now();
        pause(&root, id).unwrap();
        // Agents arrêtés vite (pas d'attente de la fin de leur tour) ; nœuds prêts, pas bloqués.
        while states().iter().any(|(_, s)| s.is_active()) && paused_at.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let stopped_in = paused_at.elapsed();
        eprintln!("après pause ({stopped_in:?}) : {:?}", states());
        // SAFETY: test d'existence du groupe.
        #[cfg(unix)]
        let alive = |p: &u32| unsafe { libc::kill(-(*p as i32), 0) } == 0;
        #[cfg(windows)]
        let alive = |p: &u32| crate::platform::alive(*p);
        assert!(pids.iter().all(|p| !alive(p)), "agents encore en vie");
        assert!(states().iter().all(|(_, s)| *s == NodeState::Ready), "{:?}", states());
        assert!(stopped_in < Duration::from_secs(20), "{stopped_in:?}");
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let t2 = Instant::now();
        while !states().iter().all(|(_, s)| *s == NodeState::Merged) && t2.elapsed() < Duration::from_secs(600) {
            std::thread::sleep(Duration::from_millis(500));
        }
        let interrupted: i64 = open_db(&root)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM turns WHERE graph_id = ?1 AND outcome = 'interrupted'",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        eprintln!("fin : {:?} / tours interrompus {interrupted}", states());
        assert!(states().iter().all(|(_, s)| *s == NodeState::Merged), "{:?}", states());
        assert_eq!(interrupted, 3);
        crate::test_util::remove_dir(root);
    }

    /// Pause, fermeture d'IDEuh, réouverture puis reprise : les nœuds terminés ne repartent pas.
    #[test]
    #[ignore]
    fn resumes_after_restart_without_redoing_nodes() {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-resume-{}", uuid::Uuid::new_v4()));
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
        std::fs::write(root.join("README.md"), "x\n").unwrap();
        // Gate lente : des nœuds attendent la file d'intégration à la fermeture.
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"lente\"\ncommand = \"sleep 3\"\n",
        )
        .unwrap();
        crate::git_cli::git(&root, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&root, &["commit", "-qm", "init"], lc).unwrap();
        let task = |id: &str| PlannedTask {
            id: id.into(),
            title: format!("Fichier {id}"),
            goal: format!("Crée le fichier {id}.txt contenant le mot {id}, rien d'autre."),
            kind: NodeKind::Agent,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: vec![],
            paths: vec![format!("{id}.txt")],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: crate::orchestrator::Risk::Low,
        };
        let db = open_db(&root).unwrap();
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            agent_model: "haiku".into(),
            parallelism: 4,
            autonomy: crate::tasks::Autonomy::Bypass,
            ..Default::default()
        };
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        let ids = ["a", "b", "c", "d", "e"];
        for (i, n) in ids.iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
                params![id, n, i as i64, serde_json::to_string(&task(n)).unwrap()],
            )
            .unwrap();
        }
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        let states = || -> Vec<(String, NodeState)> {
            let db = open_db(&root).unwrap();
            let mut s = db
                .prepare("SELECT node_id, state FROM graph_nodes WHERE graph_id = ?1 ORDER BY position")
                .unwrap();
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        let verifications = || -> i64 {
            open_db(&root)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM verifications", [], |r| r.get(0))
                .unwrap()
        };
        let turns = || -> Vec<(String, i64)> {
            let db = open_db(&root).unwrap();
            let mut s = db
                .prepare("SELECT node_id, COUNT(*) FROM turns WHERE graph_id = ?1 AND kind = 'agent' GROUP BY node_id ORDER BY node_id")
                .unwrap();
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let t0 = Instant::now();
        while states().iter().filter(|(_, s)| *s == NodeState::Merged).count() < 2
            && t0.elapsed() < Duration::from_secs(600)
        {
            std::thread::sleep(Duration::from_millis(500));
        }
        // Pause, puis fermeture d'IDEuh pendant que des agents travaillent encore.
        pause(&root, id).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        eprintln!("avant fermeture : {:?} / tours {:?}", states(), turns());
        shutdown();
        let t1 = Instant::now();
        while existing_runner(&root, id).is_some_and(|r| !r.active.lock().unwrap().is_empty())
            && t1.elapsed() < Duration::from_secs(60)
        {
            std::thread::sleep(Duration::from_millis(200));
        }
        RUNNERS.lock().unwrap().clear();
        // Réouverture puis reprise.
        recover(&root).unwrap();
        let before = states();
        let turns_before = turns();
        let verified = verifications();
        let queued = before.iter().filter(|(_, s)| *s == NodeState::Ready).count();
        eprintln!("après réouverture : {before:?} / tours {turns_before:?}");
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let t2 = Instant::now();
        while !states().iter().all(|(_, s)| *s == NodeState::Merged) && t2.elapsed() < Duration::from_secs(600) {
            std::thread::sleep(Duration::from_millis(500));
        }
        let after = turns();
        eprintln!(
            "fin : {:?} / tours {after:?} / vérifications {verified} -> {} ({queued} nœuds repris)",
            states(),
            verifications()
        );
        for (node, state) in &before {
            if *state == NodeState::Merged {
                let count = |t: &[(String, i64)]| t.iter().find(|(n, _)| n == node).map_or(0, |x| x.1);
                assert_eq!(count(&turns_before), count(&after), "nœud {node} relancé");
            }
        }
        assert!(states().iter().all(|(_, s)| *s == NodeState::Merged), "{:?}", states());
        crate::test_util::remove_dir(root);
    }

    #[test]
    #[ignore]
    fn claude_agents_end_to_end() {
        agents_end_to_end(AssistantId::CLAUDE, "haiku");
    }

    /// Un assistant déclaré exécute un nœud d'agent : commande du gabarit dans le worktree, sortie
    /// en texte brut, vérification puis intégration.
    #[cfg(unix)]
    #[test]
    fn declared_assistant_runs_a_node() {
        let _lock = crate::assistants::registry_lock();
        let registry = crate::assistants::AssistantRegistry::shared();
        registry.declare(&[crate::assistants::Declaration {
            id: "script".into(),
            binary: "/bin/sh".into(),
            stream: "text".into(),
            command: ["-c", "printf '%s' \"$1\" > fait.txt; echo terminé", "sh", "{prompt}"]
                .map(String::from)
                .to_vec(),
            ..Default::default()
        }]);
        let executor = AssistantId::parse("script").unwrap();
        let root = std::env::temp_dir().join(format!("ideuh-declared-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
        ] {
            crate::git_cli::git(&root, a, lc).unwrap();
        }
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"fait\"\ncommand = \"grep -q 'Écris le fichier' fait.txt\"\n",
        )
        .unwrap();
        crate::git_cli::git(&root, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&root, &["commit", "-qm", "init"], lc).unwrap();
        let mut node = small_node("fait", NodeKind::Agent, None, &[]);
        node.goal = "Écris le fichier".into();
        let db = open_db(&root).unwrap();
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            executor,
            ..Default::default()
        };
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, 'fait', 0, ?2, 'pending')",
            params![id, serde_json::to_string(&node).unwrap()],
        )
        .unwrap();
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let t0 = Instant::now();
        let (state, message) = loop {
            let (state, message) = node_row(&root, id, "fait");
            if ["merged", "blocked", "failed"].contains(&state.as_str()) || t0.elapsed() > Duration::from_secs(60) {
                break (state, message);
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        registry.declare(&[]);
        assert_eq!(state, "merged", "{message:?}");
    }

    fn agents_end_to_end(executor: AssistantId, model: &str) {
        use crate::orchestrator::PlannedTask;
        let root = std::env::temp_dir().join(format!("ideuh-codex-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
        ] {
            crate::git_cli::git(&root, a, lc).unwrap();
        }
        std::fs::write(root.join("m.py"), "def add(a, b):\n    return a - b\n").unwrap();
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"add\"\ncommand = \"python3 -c 'import m; assert m.add(2, 3) == 5'\"\n",
        )
        .unwrap();
        crate::git_cli::git(&root, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&root, &["commit", "-qm", "init"], lc).unwrap();
        let task = |id: &str, goal: &str| PlannedTask {
            id: id.into(),
            title: format!("Nœud {id}"),
            goal: goal.into(),
            kind: NodeKind::Agent,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: vec![],
            paths: vec!["m.py".into()],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: crate::orchestrator::Risk::Low,
        };
        let db = open_db(&root).unwrap();
        let cfg = crate::orchestrator::GraphConfig {
            pause_at: 0,
            executor,
            agent_model: model.into(),
            ..Default::default()
        };
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'o', 's', 'draft', ?1, 0)",
            [serde_json::to_string(&cfg).unwrap()],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        let nodes = [
            (
                task("fix", "Corrige la fonction add de m.py : elle doit renvoyer a + b."),
                None,
            ),
            (task("local", "Ne fais rien."), Some(AssistantId::LOCAL)),
        ];
        for (i, (n, executor)) in nodes.iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, executor) VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
                params![id, n.id, i as i64, serde_json::to_string(n).unwrap(), executor],
            )
            .unwrap();
        }
        let mut settings = Settings::default();
        settings.tasks.review = crate::settings::ReviewMode::Off;
        start(&core_in(&root).0, &root, id, &settings).unwrap();
        let state = |node: &str| -> (NodeState, Option<String>) {
            open_db(&root)
                .unwrap()
                .query_row(
                    "SELECT state, message FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                    params![id, node],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        let t0 = Instant::now();
        while !matches!(state("fix").0, NodeState::Merged | NodeState::Blocked)
            && t0.elapsed() < Duration::from_secs(600)
        {
            std::thread::sleep(Duration::from_millis(500));
        }
        let (fix, message) = state("fix");
        assert_eq!(fix, NodeState::Merged, "{message:?}");
        // Modèle local sans Ollama : arrêt propre, message clair.
        let (local, message) = state("local");
        assert_eq!(local, NodeState::Blocked);
        assert!(message.unwrap_or_default().contains("Ollama"));
        // Session de Codex retenue, tour noté avec ses jetons (et son coût), correctif intégré.
        // Ce que l'assistant sait faire (capacités) : la session retenue, et le coût.
        let caps = executor.assistant().capabilities();
        let db = open_db(&root).unwrap();
        if caps.resume {
            let session: Option<String> = db
                .query_row(
                    "SELECT executor_session FROM tasks WHERE executor = ?1",
                    params![executor],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(session.is_some());
        }
        let stats = crate::turns::graph_stats(&root, id).unwrap();
        let fix_stats = stats.nodes.iter().find(|n| n.node_id == "fix").unwrap();
        assert!(fix_stats.calls >= 1 && fix_stats.input_tokens > 0, "{stats:?}");
        assert_eq!(fix_stats.cost_usd > 0.0, caps.reports_cost, "{stats:?}");
        let (_, cwd) = crate::integration::open_or_create(&root, "").unwrap();
        assert!(std::fs::read_to_string(cwd.join("m.py")).unwrap().contains("a + b"));
        let log = agent::node_log(&root, id, "fix", 100).unwrap();
        assert!(log.iter().any(|e| e.kind == "result"), "{log:?}");
        crate::test_util::remove_dir(root);
    }
}

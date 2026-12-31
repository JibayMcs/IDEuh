//! Nœud « Extinction » : éteint la machine une fois ses liens satisfaits, une fois le run du graphe
//! fusionné, ou à une date et une heure.
//!
//! Le nœud n'est pas lancé par l'ordonnanceur : le graphe se termine sans lui. Un seul fil
//! ([`watch`]) relit les graphes des projets ouverts et décide. Trois règles protègent
//! l'utilisateur :
//! - l'extinction n'a lieu que si cette instance l'a vue attendre ([`ARMED`]) : une heure passée
//!   pendant qu'IDEuh était fermé ou la machine en veille n'éteint rien au réveil ;
//! - un compte à rebours ([`DELAY`]) s'affiche d'abord, et s'annule ;
//! - des fichiers non enregistrés l'empêchent.
//!
//! Une extinction annulée ou refusée l'est d'abord en mémoire ([`SETTLED`]) ; la base ne fait que la
//! garder. Une écriture qui échoue est refaite au passage suivant et ne mène jamais à une extinction.
//!
//! Tout cela est revérifié juste avant l'ordre ([`last_check`]), quel que soit le chemin suivi. Une
//! veille pendant le compte à rebours ou les attentes qui le suivent ([`Clock`]) fait ignorer une
//! extinction à heure dite ; sans heure, le compte à rebours est annoncé de nouveau, en entier.
//!
//! Sans heure, elle attend aussi que le reste du travail d'IDEuh soit fini : tout ce qui retient la
//! fermeture de l'application ([`activity::working`]), et les conversations. Un graphe qui n'attend
//! que l'utilisateur (validation, décision, pause manuelle) ne la retient pas : c'est voulu. Un
//! graphe en pause de quota, qui reprendra seul, la retient. Avec une heure, elle a lieu à l'heure
//! dite : les graphes en cours sont mis en pause et reprendront où ils en étaient. Une conversation,
//! une planification ou la vérification d'une tâche hors graphe ne la retient pas : elle est coupée,
//! et le compte à rebours le dit ([`Interrupted`]).
//!
//! Chaque arrêt doit être confirmé avant l'extinction (voir [`UNCONFIRMED_WAIT`]) ; sinon la
//! machine reste allumée et le nœud dit pourquoi. Machine restée allumée, quelle qu'en soit la
//! raison : les graphes que l'extinction a mis en pause, et eux seuls, sont repris
//! ([`resume_all`]). La pause n'arrête ni l'intégration d'une tâche ni
//! la fusion d'un run : leur fin est attendue, dans tous les projets, sans les interrompre et au
//! plus [`INTEGRATION_WAIT`]. Le nœud le dit pendant ce temps, et l'annulation reste possible.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::alerts::{AlertKind, alert};
use crate::core::{Core, CoreEvent};
use crate::error::{Error, Result};
use crate::handoff::Activity;
use crate::i18n::Lang;
use crate::integration::RunStatus;
use crate::orchestrator::activity::{self, ProjectActivity};
use crate::orchestrator::{Graph, GraphNode, GraphStatus, NodeKind, NodeState, load_graph};
use crate::tasks::{open_db, sql};

/// Temps laissé pour annuler.
pub const DELAY: Duration = Duration::from_secs(120);
/// Entre deux lectures des graphes.
const EVERY: Duration = Duration::from_secs(5);
/// Au-delà de ce retard, une heure passée entre deux lectures l'a été pendant une veille.
/// De même entre deux lectures de l'heure pendant une extinction ([`Clock::tick`]).
const LATE: TimeDelta = TimeDelta::minutes(5);
/// Échéance de confirmation des arrêts, fixée avant les pauses : une fois passée, un arrêt encore
/// non confirmé n'est plus attendu. Elle ne borne pas la durée totale : chaque pause attend
/// elle-même ses vérifications (jusqu'à 30 s par graphe) avant que l'échéance soit consultée.
const UNCONFIRMED_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(60)
};
/// Attente, au plus, de la fin des intégrations et fusions de run en cours avant d'éteindre.
const INTEGRATION_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(15 * 60)
};
/// Entre deux regards sur une intégration attendue.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1000 });
/// Programme lancé à la place de l'extinction (essais).
const PROGRAM_ENV: &str = "IDEUH_POWEROFF_BIN";

const MISSED: &str = "Heure passée sans qu'IDEuh soit là pour éteindre : extinction ignorée.";
const CANCELED: &str = "Extinction annulée.";
const DROPPED: &str = "Extinction abandonnée : elle n'est plus due, ou du travail a repris.";
const SLEPT: &str = "La machine s'est mise en veille avant de s'éteindre : le compte à rebours reprend \
en entier.";
const INTEGRATING: &str = "Attend la fin de l'intégration ou de la fusion en cours avant d'éteindre \
(15 minutes au plus, annulable).";

/// Quand éteindre, en plus des dépendances du nœud. Tout ce qui est demandé doit être vrai.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PowerOff {
    /// Pas avant cette heure locale (`2026-12-31T23:30`).
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "write_at",
        deserialize_with = "read_at"
    )]
    pub at: Option<NaiveDateTime>,
    /// Une fois le run du graphe fusionné.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub after_merge: bool,
}

impl PowerOff {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn write_at<S: Serializer>(at: &Option<NaiveDateTime>, s: S) -> std::result::Result<S::Ok, S::Error> {
    at.map(|at| at.format("%Y-%m-%dT%H:%M").to_string()).serialize(s)
}

fn read_at<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<NaiveDateTime>, D::Error> {
    let Some(text) = Option::<String>::deserialize(d)?.filter(|t| !t.trim().is_empty()) else {
        return Ok(None);
    };
    parse_date_time(&text).map(Some).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "heure d'extinction illisible « {text} » (attendu : 2026-12-31T23:30)"
        ))
    })
}

fn parse_date_time(text: &str) -> Option<NaiveDateTime> {
    const FORMATS: [&str; 5] = [
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%d/%m/%Y %H:%M",
        "%d/%m/%Y %Hh%M",
    ];
    let text = text.trim();
    let parse = |format| NaiveDateTime::parse_from_str(text, format).ok();
    // « 31/12/26 » se lirait comme l'an 26.
    FORMATS
        .into_iter()
        .find_map(parse)
        .filter(|at| at.date() >= year_2000())
}

fn year_2000() -> NaiveDate {
    NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or_default()
}

/// Date et heure saisies ; une heure seule est la prochaine à venir après `now`.
pub fn parse_at(text: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let clock = |format| NaiveTime::parse_from_str(text.trim(), format).ok();
    let Some(time) = clock("%H:%M").or_else(|| clock("%Hh%M")) else {
        return parse_date_time(text);
    };
    let today = now.date().and_time(time);
    Some(if today > now { today } else { today + TimeDelta::days(1) })
}

/// L'heure telle qu'elle se saisit.
pub fn format_at(at: NaiveDateTime, lang: Lang) -> String {
    let format = match lang {
        Lang::Fr => "%d/%m/%Y %H:%M",
        Lang::En => "%Y-%m-%d %H:%M",
    };
    at.format(format).to_string()
}

/// Extinction annoncée à l'utilisateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Countdown {
    /// Titre du graphe.
    pub graph: String,
    pub delay: Duration,
    /// Travail encore en cours, que l'extinction coupera.
    pub interrupts: Vec<Interrupted>,
}

/// Travail qui ne se met pas en pause : l'extinction le coupe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupted {
    Conversation,
    Planning,
    /// Vérification d'une tâche hors graphe.
    Verification,
}

impl Interrupted {
    fn message(self) -> &'static str {
        match self {
            Self::Conversation => "Une conversation travaille encore, elle sera interrompue.",
            Self::Planning => "Une planification est en cours, elle sera perdue.",
            Self::Verification => "La vérification d'une tâche est en cours, elle sera interrompue.",
        }
    }
}

/// Projet, graphe et nœud.
type Key = (PathBuf, i64, String);

/// Extinctions vues en attente par cette instance.
static ARMED: LazyLock<Mutex<HashSet<Key>>> = LazyLock::new(Default::default);
/// Extinctions qui n'auront plus lieu, et l'état à écrire dans leur nœud : gardées ici jusqu'à ce que
/// la base l'ait enregistré. Seul l'utilisateur, en relançant le nœud, revient dessus.
static SETTLED: LazyLock<Mutex<HashMap<Key, (NodeState, String)>>> = LazyLock::new(Default::default);
/// L'utilisateur annule le compte à rebours en cours.
static CANCEL: AtomicBool = AtomicBool::new(false);

fn armed() -> MutexGuard<'static, HashSet<Key>> {
    ARMED.lock().unwrap_or_else(|e| e.into_inner())
}

fn settled() -> MutexGuard<'static, HashMap<Key, (NodeState, String)>> {
    SETTLED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Annule l'extinction annoncée.
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn canceled() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

fn waits(node: &GraphNode) -> bool {
    node.kind == NodeKind::Shutdown && node.state.is_editable()
}

/// Tout ce que le nœud attend est arrivé.
fn is_due(graph: &Graph, node: &GraphNode, now: NaiveDateTime) -> bool {
    let done = |id: &String| graph.nodes.iter().any(|n| n.id == *id && n.state.is_done());
    let merged = || {
        let mut landings = graph.landings.iter();
        graph.status == GraphStatus::Done && landings.all(|l| l.status == RunStatus::Merged)
    };
    node.depends.iter().all(done)
        && (!node.power_off.after_merge || merged())
        && node.power_off.at.is_none_or(|at| now >= at)
}

/// Graphe lancé ou repris : ses extinctions comptent dès maintenant, même si ce qu'elles attendent
/// arrive avant la première lecture. Pas celles dont l'heure est déjà passée.
pub(crate) fn arm(root: &Path, graph: &Graph) {
    let now = Local::now().naive_local();
    let future = |n: &&GraphNode| waits(n) && n.power_off.at.is_none_or(|at| at > now);
    let keys = graph.nodes.iter().filter(future);
    armed().extend(keys.map(|n| (root.to_path_buf(), graph.id, n.id.clone())));
}

/// Extinction relancée par l'utilisateur : elle compte, même si IDEuh a redémarré depuis son échec ou
/// si son heure est passée.
pub(crate) fn arm_node(root: &Path, graph: i64, node: &str) {
    let key: Key = (root.to_path_buf(), graph, node.to_string());
    settled().remove(&key);
    armed().insert(key);
}

/// Extinction à faire.
struct Due {
    key: Key,
    title: String,
    /// À l'heure dite : le travail en cours ne la retient pas.
    timed: bool,
}

/// Ce qui travaille encore dans IDEuh, `None` si rien.
fn busy(core: &Core) -> Option<String> {
    let mut projects = activity::working(core);
    projects.retain(|project| counted(&project.root));
    projects.sort_by(|a, b| a.root.cmp(&b.root));
    if let Some(project) = projects.first() {
        return Some(work_of(project));
    }
    conversation_working(core).then(|| "une conversation".into())
}

/// Nomme un travail d'un projet occupé.
fn work_of(project: &ProjectActivity) -> String {
    if let Some(graph) = project.graphs.first() {
        format!("le graphe « {} »", graph.title)
    } else if project.planning {
        "une planification".into()
    } else if project.merge {
        "la fusion d'un run".into()
    } else if project.integration {
        "une intégration".into()
    } else if let Some(task) = project.verifications.first() {
        format!("la vérification de « {task} »")
    } else {
        "un projet".into()
    }
}

/// Ce que l'extinction coupera sans pouvoir le mettre en pause.
fn interrupted(core: &Core) -> Vec<Interrupted> {
    let mut projects = activity::running(core);
    projects.retain(|project| counted(&project.root));
    let planning = projects.iter().any(|project| project.planning);
    let verifying = projects
        .iter()
        .any(|project| !project.verifications.is_empty() && activity::verifies_outside_graphs(&project.root));
    [
        (conversation_working(core), Interrupted::Conversation),
        (planning, Interrupted::Planning),
        (verifying, Interrupted::Verification),
    ]
    .into_iter()
    .filter_map(|(working, what)| working.then_some(what))
    .collect()
}

fn conversation_working(core: &Core) -> bool {
    let sessions = crate::handoff::open_sessions(core);
    sessions.values().any(|activity| *activity == Some(Activity::Working))
}

/// En test, les graphes, intégrations et fusions des autres tests du processus ne comptent pas.
fn counted(root: &Path) -> bool {
    !cfg!(test) || root.to_string_lossy().contains("ideuh-power-")
}

/// Une intégration ou une fusion de run est-elle en cours, dans un projet quelconque ? Une base
/// illisible compte comme telle : rien ne peut alors être confirmé.
fn integrating(core: &Core, due: &Due) -> bool {
    let processing = crate::integration::processing_roots();
    let merging = crate::integration::merging_roots();
    if processing.iter().chain(&merging).any(|root| counted(root)) {
        return true;
    }
    // Gates d'intégration encore inscrites sous la clé d'un graphe (arrêt non confirmé, gate
    // confiée en arrière-plan).
    let mut roots = crate::tabs::roots(core);
    roots.extend(crate::scheduler::active_roots());
    roots.push(due.key.0.clone());
    roots.sort();
    roots.dedup();
    roots.iter().filter(|root| counted(root)).any(|root| {
        if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
            return false;
        }
        let ids: Result<Vec<i64>> = open_db(root).and_then(|db| {
            db.prepare("SELECT id FROM graphs")
                .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
                .map_err(sql)
        });
        ids.map_or(true, |ids| {
            let keys: Vec<String> = ids
                .into_iter()
                .map(|id| crate::tasks::verify::integration_key(root, id))
                .collect();
            crate::tasks::verify::is_running(&keys)
        })
    })
}

/// Graphes du projet qui ont une extinction en attente.
fn graphs(root: &Path) -> Result<Vec<Graph>> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    let db = open_db(root)?;
    let ids: Vec<i64> = db
        .prepare(
            "SELECT DISTINCT g.id FROM graphs g JOIN graph_nodes n ON n.graph_id = g.id
             WHERE g.status IN ('running', 'paused', 'done') AND n.state IN ('pending', 'ready')
             AND json_extract(n.spec, '$.kind') = 'shutdown'",
        )
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(sql)?;
    ids.into_iter().map(|id| load_graph(&db, id)).collect()
}

/// Écrit l'état d'une extinction et prévient l'interface.
fn set(core: &Core, key: &Key, state: NodeState, message: &str) -> Result<()> {
    let (root, graph, node) = key;
    crate::scheduler::with_plan(root, *graph, || {
        crate::scheduler::set_state(&open_db(root)?, *graph, node, state, Some(message))
    })?;
    crate::scheduler::emit_changed(core, root, *graph);
    Ok(())
}

/// Écrit `message` et l'état que rend `state` pour le nœud relu sous le plan ; `None` : rien n'est
/// écrit.
fn update(core: &Core, key: &Key, message: &str, state: impl FnOnce(&GraphNode) -> Option<NodeState>) -> Result<()> {
    let (root, graph, node) = key;
    crate::scheduler::with_plan(root, *graph, || {
        let db = open_db(root)?;
        let current = load_graph(&db, *graph)?;
        let state = current.nodes.iter().find(|n| n.id == *node).and_then(state);
        state.map_or(Ok(()), |state| {
            crate::scheduler::set_state(&db, *graph, node, state, Some(message))
        })
    })?;
    crate::scheduler::emit_changed(core, root, *graph);
    Ok(())
}

/// Change le message d'une extinction, sans toucher à son état.
fn set_message(core: &Core, key: &Key, message: &str) -> Result<()> {
    update(core, key, message, |n| Some(n.state))
}

/// L'extinction n'aura plus lieu : c'est acquis en mémoire tout de suite, puis écrit dans le nœud.
fn settle(core: &Core, key: &Key, state: NodeState, message: String) -> Result<()> {
    settled().insert(key.clone(), (state, message));
    armed().remove(key);
    write_settled(core, key)
}

/// Écrit l'issue retenue dans [`SETTLED`], qui l'oublie une fois enregistrée. Un nœud que
/// l'utilisateur a ignoré ou relancé entre-temps est laissé tel quel ; « fusionné » a pu être écrit
/// par [`turn_off`] juste avant que la machine reste allumée.
fn write_settled(core: &Core, key: &Key) -> Result<()> {
    let Some((state, message)) = settled().get(key).cloned() else {
        return Ok(());
    };
    update(core, key, &message, |n| {
        let ours = waits(n) || n.state == NodeState::Merged;
        (ours && settled().contains_key(key)).then_some(state)
    })?;
    settled().remove(key);
    Ok(())
}

/// Dit pourquoi une extinction due attend encore, sauf si l'utilisateur l'a ignorée depuis la lecture
/// de `node`.
fn note(core: &Core, key: &Key, node: &GraphNode, message: &str) -> Result<()> {
    if node.message.as_deref() == Some(message) {
        return Ok(());
    }
    update(core, key, message, |n| waits(n).then_some(n.state))
}

/// Lit les graphes des projets ouverts. `since` : lecture précédente.
fn scan(core: &Core, since: NaiveDateTime, now: NaiveDateTime) -> Option<Due> {
    let mut found = None;
    for root in crate::tabs::roots(core) {
        // Projet mené par une autre instance : c'est elle qui éteint.
        let Some(_lease) = crate::lease::pin(&root) else {
            continue;
        };
        // Issues que la base n'a pas pu enregistrer.
        let unwritten: Vec<Key> = settled().keys().filter(|key| key.0 == root).cloned().collect();
        for key in unwritten {
            if let Err(e) = write_settled(core, &key) {
                eprintln!("[ideuh] extinction, état non enregistré : {e}");
            }
        }
        // Base occupée ou illisible : relue au passage suivant.
        let Ok(graphs) = graphs(&root) else { continue };
        for graph in &graphs {
            for node in graph.nodes.iter().filter(|n| waits(n)) {
                match examine(core, &root, graph, node, since, now) {
                    Ok(due) => found = found.or(due),
                    Err(e) => eprintln!("[ideuh] extinction ({}) : {e}", graph.title),
                }
            }
        }
    }
    found
}

fn examine(
    core: &Core,
    root: &Path,
    graph: &Graph,
    node: &GraphNode,
    since: NaiveDateTime,
    now: NaiveDateTime,
) -> Result<Option<Due>> {
    let key: Key = (root.to_path_buf(), graph.id, node.id.clone());
    if settled().contains_key(&key) {
        return Ok(None);
    }
    if !is_due(graph, node, now) {
        armed().insert(key);
        return Ok(None);
    }
    let asleep = |at: NaiveDateTime| at > since && now - at > LATE;
    if !armed().contains(&key) || node.power_off.at.is_some_and(asleep) {
        armed().remove(&key);
        set(core, &key, NodeState::Skipped, MISSED)?;
        return Ok(None);
    }
    let timed = node.power_off.at.is_some();
    if !timed && let Some(work) = busy(core) {
        note(
            core,
            &key,
            node,
            &format!("Attend la fin du travail en cours : {work}."),
        )?;
        return Ok(None);
    }
    Ok(Some(Due {
        key,
        title: graph.title.clone(),
        timed,
    }))
}

/// L'extinction est toujours due à `now` : ni ignorée par l'utilisateur, ni dans un graphe annulé,
/// ni repoussée (heure, lien ajouté, fusion retirée).
fn still_wanted(key: &Key, now: NaiveDateTime) -> bool {
    let (root, graph, node) = key;
    let graph = open_db(root).and_then(|db| load_graph(&db, *graph));
    // Base occupée : le doute ne retient pas le compte à rebours, relu à la seconde suivante.
    graph.is_ok_and(|graph| {
        let live = !matches!(graph.status, GraphStatus::Cancelled | GraphStatus::Deleted);
        live && graph
            .nodes
            .iter()
            .any(|n| n.id == *node && waits(n) && is_due(&graph, n, now))
    })
}

/// L'heure, relue pendant une extinction pour y voir une veille : le temps de `sleep` et d'`Instant`
/// ne s'écoule pas pendant une veille sous Linux.
struct Clock<'a> {
    read: Box<dyn Fn() -> NaiveDateTime + 'a>,
    /// Dernière lecture sans veille.
    last: NaiveDateTime,
}

impl<'a> Clock<'a> {
    fn new(read: impl Fn() -> NaiveDateTime + 'a) -> Self {
        let last = read();
        Self {
            read: Box::new(read),
            last,
        }
    }

    /// L'heure, et si la machine a dormi depuis la lecture précédente. `last` reste alors avant la
    /// veille : les autres extinctions dont l'heure est passée pendant qu'elle dormait se
    /// reconnaissent encore.
    fn tick(&mut self) -> (NaiveDateTime, bool) {
        let now = (self.read)();
        let slept = now - self.last > LATE;
        if !slept {
            self.last = now;
        }
        (now, slept)
    }
}

/// Pourquoi l'extinction annoncée n'a plus lieu d'être, `None` si elle tient toujours : annulée, plus
/// due, du travail a repris (sans heure), ou la machine a dormi.
fn given_up(core: &Core, due: &Due, clock: &mut Clock) -> Option<Outcome> {
    if canceled() {
        return Some(Outcome::Skipped(CANCELED));
    }
    let (now, slept) = clock.tick();
    if !still_wanted(&due.key, now) || (!due.timed && busy(core).is_some()) {
        return Some(Outcome::Dropped(DROPPED));
    }
    if !slept {
        return None;
    }
    if !due.timed {
        return Some(Outcome::Dropped(SLEPT));
    }
    Some(Outcome::Skipped(MISSED))
}

/// Compte à rebours, puis extinction. `tick` : durée d'une seconde (les tests la raccourcissent).
/// `clock` : l'heure, relue à chaque seconde.
fn count_down(core: &Core, due: &Due, tick: Duration, clock: &mut Clock) -> Result<()> {
    CANCEL.store(false, Ordering::SeqCst);
    let announce = |countdown| core.emit(CoreEvent::PowerOff(countdown));
    let interrupts = interrupted(core);
    announce(Some(Countdown {
        graph: due.title.clone(),
        delay: DELAY,
        interrupts: interrupts.clone(),
    }));
    let minutes = DELAY.as_secs() / 60;
    let mut body = format!("Demandée par le graphe « {} ». Annulable dans IDEuh.", due.title);
    for what in interrupts {
        body.push(' ');
        body.push_str(what.message());
    }
    alert(
        core,
        AlertKind::Action,
        &format!("IDEuh : extinction dans {minutes} minutes"),
        &body,
    );
    for _ in 0..DELAY.as_secs() {
        std::thread::sleep(tick);
        // Abandonnée (heure repoussée, lien ajouté, fusion retirée, travail repris ou veille sans
        // heure) : rien n'est écrit dans le nœud, et elle sera annoncée de nouveau si elle est due.
        if let Some(outcome) = given_up(core, due, clock) {
            announce(None);
            return match outcome.unless_canceled() {
                Outcome::Skipped(why) => settle(core, &due.key, NodeState::Skipped, why.into()),
                _ => Ok(()),
            };
        }
    }
    let mut paused = Paused::new();
    let outcome = turn_off(core, due, clock, &mut paused);
    if matches!(outcome, Ok(Outcome::Off)) {
        return Ok(());
    }
    // La machine reste allumée, quelle qu'en soit la raison.
    announce(None);
    let left = resume_all(core, paused);
    if !left.is_empty() {
        alert(core, AlertKind::Error, "IDEuh : graphe resté en pause", &left);
    }
    let with_left = |message: &str| format!("{message} {left}").trim_end().to_string();
    let outcome = match outcome {
        Err(_) if canceled() => Ok(Outcome::Skipped(CANCELED)),
        outcome => outcome.map(Outcome::unless_canceled),
    };
    match outcome {
        Ok(Outcome::Off) => Ok(()),
        Ok(Outcome::Skipped(why)) => settle(core, &due.key, NodeState::Skipped, with_left(why)),
        Ok(Outcome::Dropped(why)) => set_message(core, &due.key, &with_left(why)),
        Err(e) => {
            let why = e.to_string();
            alert(core, AlertKind::Error, "IDEuh : extinction impossible", &why);
            settle(core, &due.key, NodeState::Blocked, with_left(&why))
        }
    }
}

/// Ce qu'il est advenu d'une extinction au bout de son compte à rebours.
enum Outcome {
    Off,
    /// Annulée par l'utilisateur, ou heure passée pendant une veille : elle n'aura plus lieu.
    Skipped(&'static str),
    /// Plus due, du travail a repris, ou veille sans heure dite : abandonnée. Encore due, elle sera
    /// annoncée de nouveau.
    Dropped(&'static str),
}

impl Outcome {
    /// Une annulation arrivée pendant les contrôles prime sur l'abandon, qui serait annoncé de nouveau.
    fn unless_canceled(self) -> Self {
        match self {
            Self::Dropped(_) if canceled() => Self::Skipped(CANCELED),
            outcome => outcome,
        }
    }
}

/// Graphes mis en pause par cette extinction : titre et événement de la pause.
type Paused = HashMap<(PathBuf, i64), (String, i64)>;

/// Met en pause les graphes en cours (notés dans `paused`), attend la confirmation de chaque arrêt
/// puis la fin des intégrations et fusions de run, revérifie tout et éteint. Un arrêt non confirmé,
/// une erreur de pause ou une intégration trop longue gardent la machine allumée ; l'appelant reprend
/// alors `paused`.
fn turn_off(core: &Core, due: &Due, clock: &mut Clock, paused: &mut Paused) -> Result<Outcome> {
    // Avant les pauses : aucun graphe n'est arrêté pour une extinction déjà impossible.
    check_unsaved(core)?;
    if let Some(outcome) = pause_all(core, due, clock, paused)? {
        return Ok(outcome);
    }
    if integrating(core, due) {
        set_message(core, &due.key, INTEGRATING)?;
        let deadline = Instant::now() + INTEGRATION_WAIT;
        while integrating(core, due) {
            std::thread::sleep(POLL);
            if let Some(outcome) = given_up(core, due, clock) {
                return Ok(outcome);
            }
            if Instant::now() >= deadline {
                return Err(Error::msg(
                    "Extinction refusée : une intégration ou une fusion est toujours en cours après \
                     15 minutes. La machine reste allumée.",
                ));
            }
        }
        // L'attente a pu être longue : un graphe a pu reprendre.
        if let Some(outcome) = pause_all(core, due, clock, paused)? {
            return Ok(outcome);
        }
    }
    if let Some(outcome) = last_check(core, due, clock, paused)? {
        return Ok(outcome);
    }
    // Écrit juste avant l'ordre, une fois tous les arrêts confirmés : le graphe ne redemandera
    // pas l'extinction au prochain démarrage.
    let at = Local::now().format("%H:%M");
    set(core, &due.key, NodeState::Merged, &format!("Machine éteinte à {at}."))?;
    // Les derniers contrôles et cette écriture ont pu durer : l'annulation est relue juste avant l'ordre.
    if canceled() {
        return Ok(Outcome::Skipped(CANCELED));
    }
    core.host.power_off()?;
    Ok(Outcome::Off)
}

/// Dernier contrôle avant l'ordre, commun à tous les chemins : les pauses et les attentes ont pu
/// durer. `None` : la machine peut s'éteindre.
fn last_check(core: &Core, due: &Due, clock: &mut Clock, paused: &Paused) -> Result<Option<Outcome>> {
    // Le plus long d'abord ; la décision de l'utilisateur est lue en dernier et prime.
    let unsaved = check_unsaved(core);
    let working = integrating(core, due) || restarted(paused);
    if let Some(outcome) = given_up(core, due, clock) {
        return Ok(Some(outcome));
    }
    unsaved?;
    Ok(working.then_some(Outcome::Dropped(DROPPED)))
}

/// Un graphe tourne-t-il encore, ou de nouveau, après les pauses ?
fn restarted(paused: &Paused) -> bool {
    let roots = crate::scheduler::active_roots();
    let active = roots.into_iter().filter(|root| counted(root)).flat_map(|root| {
        let graphs = crate::scheduler::running_graph_list(&root);
        graphs.into_iter().map(move |(id, _)| (root.clone(), id))
    });
    active
        .chain(paused.keys().cloned())
        .any(|(root, id)| crate::scheduler::runs_before_power_off(&root, id))
}

/// Reprend les graphes que l'extinction a mis en pause, sauf ceux que l'utilisateur a repris, remis
/// en pause ou annulés depuis. Renvoie de quoi nommer ceux qui n'ont pas pu l'être, vide sinon.
fn resume_all(core: &Core, paused: Paused) -> String {
    let mut failed = Vec::new();
    for ((root, id), (title, event)) in paused {
        if let Err(e) = crate::scheduler::resume_after_power_off(core, &root, id, event) {
            failed.push(format!("« {title} » ({e})"));
        }
        crate::scheduler::emit_changed(core, &root, id);
    }
    if failed.is_empty() {
        return String::new();
    }
    format!("Reprise impossible, à relancer à la main : {}.", failed.join(", "))
}

fn check_unsaved(core: &Core) -> Result<()> {
    let unsaved = core.host.unsaved_files()?;
    if !unsaved.is_empty() {
        let files: Vec<String> = unsaved.iter().map(|f| f.display().to_string()).collect();
        return Err(Error::msg(format!(
            "Des fichiers ne sont pas enregistrés, la machine reste allumée : {}",
            files.join(", ")
        )));
    }
    Ok(())
}

/// Met en pause les graphes en cours, notés dans `paused`, et attend la confirmation de chaque arrêt.
/// Renvoie pourquoi l'extinction n'a plus lieu d'être, si elle est abandonnée entre deux pauses.
fn pause_all(core: &Core, due: &Due, clock: &mut Clock, paused: &mut Paused) -> Result<Option<Outcome>> {
    let deadline = Instant::now() + UNCONFIRMED_WAIT;
    let mut unconfirmed = Vec::new();
    let roots = crate::scheduler::active_roots();
    for root in roots.into_iter().filter(|root| counted(root)) {
        for (id, title) in crate::scheduler::running_graph_list(&root) {
            let stopped = match crate::scheduler::pause_for_power_off(&root, id) {
                Ok((stopped, event)) => {
                    if let Some(event) = event {
                        paused.insert((root.clone(), id), (title.clone(), event));
                    }
                    stopped
                }
                Err(e) => {
                    eprintln!("[ideuh] pause avant extinction ({title}) : {e}");
                    false
                }
            };
            if !stopped && !crate::scheduler::wait_stopped(&root, id, deadline) {
                unconfirmed.push(title);
            }
            if let Some(outcome) = given_up(core, due, clock) {
                return Ok(Some(outcome));
            }
        }
    }
    // Le graphe de l'extinction n'est mis en pause ci-dessus que s'il tourne (il peut être
    // terminé) : dans tous les cas, une de ses vérifications peut tourner encore après une pause non
    // confirmée antérieure.
    let (root, graph, _) = &due.key;
    if !crate::scheduler::wait_stopped(root, *graph, deadline) && !unconfirmed.contains(&due.title) {
        unconfirmed.push(due.title.clone());
    }
    if !unconfirmed.is_empty() {
        return Err(Error::msg(format!(
            "Extinction refusée : l'arrêt du travail n'est pas confirmé dans le graphe « {} ». \
             La machine reste allumée.",
            unconfirmed.join(" », « ")
        )));
    }
    Ok(None)
}

/// Demande l'extinction au système. Une version de développement ne le fait jamais.
pub fn system_power_off() -> Result<()> {
    let replaced = std::env::var_os(PROGRAM_ENV).filter(|p| !p.is_empty());
    let (program, args): (std::ffi::OsString, &[&str]) = match replaced {
        Some(program) => (program, &[]),
        None if cfg!(debug_assertions) => {
            return Err(Error::msg("extinction désactivée dans une version de développement"));
        }
        None if cfg!(windows) => ("shutdown".into(), &["/s", "/t", "0"]),
        None if cfg!(target_os = "macos") => (
            "osascript".into(),
            &["-e", "tell application \"System Events\" to shut down"],
        ),
        None => ("systemctl".into(), &["poweroff"]),
    };
    let mut command = std::process::Command::new(&program);
    command.args(args);
    crate::platform::no_window(&mut command);
    let output = command
        .output()
        .map_err(|e| Error::msg(format!("extinction refusée ({}) : {e}", program.display())))?;
    if output.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr);
    Err(Error::msg(format!(
        "extinction refusée par le système : {}",
        why.trim()
    )))
}

/// Un passage de la surveillance : lit les graphes et mène l'extinction due, s'il y en a une.
fn pass(core: &Core, tick: Duration, clock: &mut Clock) {
    let now = (clock.read)();
    let due = scan(core, clock.last, now);
    clock.last = now;
    let Some(due) = due else { return };
    if let Err(e) = count_down(core, &due, tick, clock) {
        eprintln!("[ideuh] extinction ({}) : {e}", due.title);
    }
    // IDEuh était là pendant le compte à rebours : une autre extinction arrivée à échéance entre-temps
    // n'est pas manquée. Après une veille, `last` ne bouge pas et elle l'est.
    clock.tick();
}

/// Surveille les extinctions des projets ouverts, tant que l'application tourne.
pub fn watch(core: Core) {
    let run = move || {
        // Fil de fond : une base occupée se laisse attendre, pour écrire l'issue d'une extinction et
        // reprendre les graphes qu'elle a mis en pause.
        let _patient = crate::tasks::patient();
        let mut clock = Clock::new(|| Local::now().naive_local());
        loop {
            std::thread::sleep(EVERY);
            pass(&core, Duration::from_secs(1), &mut clock);
        }
    };
    if let Err(e) = std::thread::Builder::new().name("extinction".into()).spawn(run) {
        eprintln!("[ideuh] extinctions non surveillées : {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testing::{Recorder, core_in};
    use crate::graph_model::edit::blank_node;
    use crate::orchestrator::PlannedTask;
    use crate::platform::Canonicalize;
    use std::sync::Arc;

    /// Le compte à rebours et son annulation sont communs au processus.
    static ALONE: Mutex<()> = Mutex::new(());

    fn at(text: &str) -> NaiveDateTime {
        parse_date_time(text).unwrap()
    }

    fn fixed(text: &str) -> Clock<'static> {
        let now = at(text);
        Clock::new(move || now)
    }

    /// Horloge simulée : `read` reçoit le numéro de la lecture. 0 à la création, 1 à [`TICKS`]
    /// pendant le compte à rebours, puis une par graphe mis en pause.
    fn clock<'a>(read: impl Fn(u64) -> NaiveDateTime + 'a) -> Clock<'a> {
        let count = std::cell::Cell::new(0);
        Clock::new(move || {
            let n = count.replace(count.get() + 1);
            read(n)
        })
    }

    const TICKS: u64 = DELAY.as_secs();

    #[test]
    fn a_clock_time_is_the_next_one() {
        let now = at("2026-12-31T22:00");
        assert_eq!(parse_at("23:30", now), Some(at("2026-12-31T23:30")));
        assert_eq!(parse_at(" 7h05 ", now), Some(at("2027-01-01T07:05")));
        assert_eq!(parse_at("22:00", now), Some(at("2027-01-01T22:00")));
        assert_eq!(parse_at("02/01/2027 01:15", now), Some(at("2027-01-02T01:15")));
        for text in ["", "23", "25:00", "31/12/26 23:30", "demain"] {
            assert_eq!(parse_at(text, now), None, "{text}");
        }
        for lang in [Lang::Fr, Lang::En] {
            assert_eq!(parse_at(&format_at(now, lang), now), Some(now));
        }
    }

    #[test]
    fn it_is_stored_with_the_node_only_when_set() {
        let mut node = blank_node(NodeKind::Agent, "a", "a", None, "").task;
        assert!(serde_json::to_value(&node).unwrap().get("powerOff").is_none());
        node.power_off.at = Some(at("2026-12-31T23:30"));
        let value = serde_json::to_value(&node).unwrap();
        assert_eq!(value["powerOff"], serde_json::json!({ "at": "2026-12-31T23:30" }));
        assert_eq!(serde_json::from_value::<PlannedTask>(value).unwrap(), node);
        let bad = serde_json::from_value::<PowerOff>(serde_json::json!({ "at": "ce soir" }));
        assert!(bad.unwrap_err().to_string().contains("ce soir"));
    }

    struct Bench {
        base: PathBuf,
        root: PathBuf,
        id: i64,
        core: Core,
        host: Arc<Recorder>,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            crate::test_util::remove_dir(&self.base);
        }
    }

    impl Bench {
        /// Projet ouvert, avec un graphe en pause : une action humaine « a », et l'extinction « off ».
        fn new(power_off: PowerOff, depends: &[&str]) -> Self {
            let base = std::env::temp_dir().join(format!("ideuh-power-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(base.join("projet")).unwrap();
            let root = base.join("projet").canonical().unwrap();
            git2::Repository::init(&root).unwrap();
            let mut off = blank_node(NodeKind::Shutdown, "off", "Extinction", None, "").task;
            off.power_off = power_off;
            off.depends = depends.iter().map(ToString::to_string).collect();
            let nodes = [blank_node(NodeKind::Human, "a", "a", None, "").task, off];
            let planned = crate::orchestrator::create_graph(&root, "Nuit", "", &nodes).unwrap();
            assert!(planned.errors.is_empty(), "{:?}", planned.errors);
            let (core, host) = core_in(&base);
            crate::tabs::open_folder(&core, Some(&root)).unwrap();
            let bench = Self {
                base,
                id: planned.graph.id,
                root,
                core,
                host,
            };
            bench.status("paused");
            bench
        }

        fn sql(&self, query: &str) {
            open_db(&self.root).unwrap().execute(query, []).unwrap();
        }

        fn status(&self, status: &str) {
            self.sql(&format!("UPDATE graphs SET status = '{status}'"));
        }

        fn finish_a(&self) {
            self.sql("UPDATE graph_nodes SET state = 'merged' WHERE node_id = 'a'");
        }

        fn graph(&self) -> Graph {
            load_graph(&open_db(&self.root).unwrap(), self.id).unwrap()
        }

        fn off(&self) -> (NodeState, Option<String>) {
            let graph = self.graph();
            let node = graph.nodes.iter().find(|n| n.id == "off").unwrap();
            (node.state, node.message.clone())
        }

        fn scan(&self, now: &str) -> Option<Due> {
            let now = at(now);
            scan(&self.core, now - TimeDelta::seconds(5), now)
        }

        fn powered_off(&self) -> bool {
            self.host.take_calls().iter().any(|call| call == "power-off")
        }
    }

    fn timed(text: &str) -> PowerOff {
        PowerOff {
            at: Some(at(text)),
            after_merge: false,
        }
    }

    #[test]
    fn it_waits_for_its_links_then_turns_off() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(PowerOff::default(), &["a"]);
        assert!(bench.scan("2026-12-31T20:00").is_none());
        bench.finish_a();
        {
            let _running = crate::scheduler::test_working(&bench.root);
            assert!(bench.scan("2026-12-31T20:01").is_none(), "un graphe travaille");
            assert!(bench.off().1.unwrap().contains("Attend la fin"));
        }
        let due = bench.scan("2026-12-31T20:02").unwrap();
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T20:02")).unwrap();
        assert!(bench.powered_off());
        assert_eq!(bench.off().0, NodeState::Merged);
        assert!(bench.scan("2026-12-31T20:03").is_none(), "une seule fois");
    }

    #[test]
    fn a_missed_hour_never_turns_off() {
        // Jamais vue en attente : IDEuh était fermé à l'heure dite.
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        assert!(bench.scan("2026-12-31T09:00").is_none());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(MISSED.into())));

        // Vue en attente, puis la machine a dormi.
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        assert!(bench.scan("2026-12-31T01:00").is_none());
        let since = at("2026-12-31T01:00");
        assert!(scan(&bench.core, since, at("2026-12-31T09:00")).is_none());
        assert_eq!(bench.off().0, NodeState::Skipped);
    }

    #[test]
    fn at_its_hour_it_does_not_wait_for_other_work() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        assert!(bench.scan("2026-12-31T01:59").is_none());
        let _running = crate::scheduler::test_working(&bench.root);
        assert!(bench.scan("2026-12-31T02:00").is_some_and(|due| due.timed));
    }

    /// Tâche hors graphe du projet, dont la vérification tourne tant que l'inscription vit.
    fn verifying_task(bench: &Bench) -> crate::tasks::verify::Registration {
        let id = uuid::Uuid::new_v4().to_string();
        bench.sql(&format!(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
             VALUES ('{id}', 's', 'Seule', '', '', 'auto', '', 0)"
        ));
        crate::tasks::verify::Registration::with(&id, crate::process::Cancel::new())
    }

    #[test]
    fn planning_and_lone_verifications_hold_it_without_hour() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(PowerOff::default(), &["a"]);
        assert!(bench.scan("2026-12-31T20:00").is_none());
        bench.finish_a();

        let planning = crate::orchestrator::planner::test_planning(&bench.root);
        assert!(bench.scan("2026-12-31T20:01").is_none(), "le Planner travaille");
        assert!(bench.off().1.unwrap().contains("une planification"));
        drop(planning);

        let verifying = verifying_task(&bench);
        assert!(bench.scan("2026-12-31T20:02").is_none(), "une vérification tourne");
        assert!(bench.off().1.unwrap().contains("« Seule »"));
        drop(verifying);

        // Une planification lancée avant la fin du compte à rebours l'abandonne.
        let due = bench.scan("2026-12-31T20:03").unwrap();
        let planning = crate::orchestrator::planner::test_planning(&bench.root);
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T20:03")).unwrap();
        assert!(!bench.powered_off());
        drop(planning);
        assert!(bench.scan("2026-12-31T20:04").is_some());
    }

    #[test]
    fn at_its_hour_it_announces_the_work_it_cuts() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:59");
        let _planning = crate::orchestrator::planner::test_planning(&bench.root);
        let _verifying = verifying_task(&bench);
        let due = bench.scan("2026-12-31T02:00").unwrap();
        bench.host.take_events();
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")).unwrap();
        let cut = [Interrupted::Planning, Interrupted::Verification];
        let announced = |e: &CoreEvent| matches!(e, CoreEvent::PowerOff(Some(c)) if c.interrupts == cut);
        assert!(bench.host.take_events().iter().any(announced));
        assert!(bench.powered_off());
    }

    #[test]
    fn a_relaunched_power_off_counts_even_after_a_restart() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        for power_off in [PowerOff::default(), timed("2026-12-31T02:00")] {
            let bench = Bench::new(power_off, &["a"]);
            bench.finish_a();
            bench.sql("UPDATE graph_nodes SET state = 'blocked' WHERE node_id = 'off'");
            // IDEuh a redémarré : cette instance n'a pas vu l'extinction attendre.
            let key: Key = (bench.root.clone(), bench.id, "off".into());
            assert!(!armed().contains(&key));
            let retry = crate::scheduler::NodeAction::Retry;
            crate::scheduler::node_action(&bench.root, bench.id, "off", retry).unwrap();
            assert!(bench.scan("2026-12-31T09:00").is_some());
            assert_eq!(bench.off().0, NodeState::Ready);
        }
    }

    /// Un autre graphe en pause de quota retient l'extinction s'il repartira seul ; un état qui dure
    /// tant que l'utilisateur ne fait rien, jamais.
    #[test]
    fn only_a_graph_that_goes_on_alone_holds_it() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(PowerOff::default(), &["a"]);
        let nodes = [blank_node(NodeKind::Human, "b", "b", None, "").task];
        let other = crate::orchestrator::create_graph(&bench.root, "Autre", "", &nodes).unwrap();
        bench.status("paused");
        assert!(bench.scan("2026-12-31T20:00").is_none());
        bench.finish_a();
        let b = |kind: &str, state: &str| {
            bench.sql(&format!(
                "UPDATE graph_nodes SET spec = json_set(spec, '$.kind', '{kind}'), state = '{state}'
                 WHERE node_id = 'b'"
            ));
        };
        let held = || bench.scan("2026-12-31T20:01").is_none();

        let quota = crate::scheduler::test_quota_pause(&bench.root, other.graph.id);
        b("agent", "ready");
        assert!(held(), "reprendra seul");
        assert!(bench.off().1.unwrap().contains("« Autre »"));
        for (kind, state) in [("agent", "blocked"), ("agent", "failed"), ("human", "ready")] {
            b(kind, state);
            assert!(!held(), "n'attend que l'utilisateur : {kind} {state}");
        }
        drop(quota);

        b("agent", "ready");
        assert!(!held(), "pause manuelle");

        // Graphe en cours, dont la boucle tourne sans aucun nœud au travail.
        let _waiting = crate::scheduler::test_running(&bench.root);
        assert!(!held(), "graphe en attente d'une décision");
    }

    #[test]
    fn after_the_merge_means_the_graph_is_done_and_merged() {
        let after = PowerOff {
            at: None,
            after_merge: true,
        };
        let bench = Bench::new(after, &[]);
        bench.finish_a();
        let now = at("2026-12-31T02:00");
        let due = |graph: &Graph| is_due(graph, graph.nodes.iter().find(|n| n.id == "off").unwrap(), now);
        let mut graph = bench.graph();
        assert!(!due(&graph), "pas terminé");
        graph.status = GraphStatus::Done;
        for (status, expected) in [
            (RunStatus::Open, false),
            (RunStatus::Abandoned, false),
            (RunStatus::Merged, true),
        ] {
            graph.landings = vec![crate::orchestrator::Landing {
                repo: String::new(),
                run: 1,
                status,
                target: "master".into(),
            }];
            assert_eq!(due(&graph), expected, "{status:?}");
        }
    }

    #[test]
    fn the_countdown_can_be_canceled_and_unsaved_files_hold_it() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        let canceling = std::thread::spawn(|| {
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(20));
                cancel();
            }
        });
        count_down(
            &bench.core,
            &due,
            Duration::from_millis(20),
            &mut fixed("2026-12-31T02:00"),
        )
        .unwrap();
        canceling.join().unwrap();
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));

        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        bench.host.set_unsaved(vec!["brouillon.md".into()]);
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")).unwrap();
        assert!(!bench.powered_off());
        let (state, message) = bench.off();
        assert_eq!(state, NodeState::Blocked);
        assert!(message.unwrap().contains("brouillon.md"));
    }

    #[test]
    fn a_node_no_longer_due_during_the_countdown_is_not_turned_off() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        // L'heure est repoussée pendant le compte à rebours.
        bench.sql(
            "UPDATE graph_nodes SET spec = json_set(spec, '$.powerOff.at', '2026-12-31T23:00') WHERE node_id = 'off'",
        );
        let before = bench.off();
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")).unwrap();
        assert!(!bench.powered_off(), "repoussée : la machine reste allumée");
        assert_eq!(bench.off(), before, "le nœud n'est pas changé");
    }

    #[test]
    fn an_unconfirmed_stop_keeps_the_machine_on() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        // Le nœud « a » devient une vérification dont la sortie ne vient pas : l'arrêt n'est pas
        // confirmé.
        bench.sql("UPDATE graph_nodes SET spec = json_set(spec, '$.kind', 'check') WHERE node_id = 'a'");
        let key = crate::tasks::verify::node_gate_key(&bench.root, bench.id, "a");
        let running = crate::tasks::verify::Registration::with(&key, crate::process::Cancel::new());
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")).unwrap();
        drop(running);
        assert!(!bench.powered_off(), "arrêt non confirmé : pas d'extinction");
        let (state, message) = bench.off();
        assert_eq!(state, NodeState::Blocked);
        assert!(message.unwrap().contains("n'est pas confirmé"));
    }

    /// Lance le compte à rebours d'une extinction à heure dite pendant que `hold` la retient,
    /// attend que le nœud le dise, puis laisse `then` décider de la suite.
    fn while_integrating<G>(hold: impl FnOnce(&Bench) -> G, then: impl FnOnce(G)) -> Bench {
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        let held = hold(&bench);
        std::thread::scope(|scope| {
            let core = &bench.core;
            let counting = scope.spawn(move || count_down(core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")));
            let t0 = Instant::now();
            while bench.off().1.as_deref() != Some(INTEGRATING) && t0.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(bench.off().1.as_deref(), Some(INTEGRATING));
            std::thread::sleep(POLL * 5);
            assert!(!counting.is_finished() && !bench.powered_off(), "l'intégration retient");
            then(held);
            counting.join().unwrap().unwrap();
        });
        bench
    }

    fn integration_of(bench: &Bench) -> crate::tasks::verify::Registration {
        let key = crate::tasks::verify::integration_key(&bench.root, bench.id);
        crate::tasks::verify::Registration::with(&key, crate::process::Cancel::new())
    }

    #[test]
    fn an_integration_holds_it_then_lets_it_go() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = while_integrating(integration_of, drop);
        assert!(bench.powered_off());
        assert_eq!(bench.off().0, NodeState::Merged);

        let merging = |bench: &Bench| crate::integration::Merging::start(&bench.root);
        let bench = while_integrating(merging, drop);
        assert!(bench.powered_off());
    }

    #[test]
    fn it_can_be_canceled_while_an_integration_holds_it() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = None;
        let bench = while_integrating(integration_of, |held| {
            cancel();
            kept = Some(held);
        });
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));
    }

    impl Bench {
        /// Lance vraiment le graphe : son action humaine « a » attend, il reste en cours.
        fn start(&self) {
            crate::scheduler::start(&self.core, &self.root, self.id, &Default::default()).unwrap();
            assert_eq!(self.graph().status, GraphStatus::Running);
        }

        /// Arrête la boucle du graphe avant la suppression du projet.
        fn end(&self) {
            crate::scheduler::cancel(&self.root, self.id, false).unwrap();
            let t0 = Instant::now();
            while crate::scheduler::has_activity(&self.root) && t0.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Une intégration retient l'extinction, dont le graphe tournait : `then` l'interrompt pendant
    /// cette attente. Rend le projet une fois l'extinction sortie.
    fn interrupted_while_integrating(then: impl FnOnce(&Path, i64)) -> Bench {
        let mut kept = None;
        let hold = |bench: &Bench| {
            bench.start();
            (integration_of(bench), bench.root.clone(), bench.id)
        };
        let bench = while_integrating(hold, |(held, root, id)| {
            let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
            assert_eq!(graph.status, GraphStatus::Paused, "mis en pause par l'extinction");
            then(&root, id);
            kept = Some(held);
        });
        drop(kept);
        bench
    }

    #[test]
    fn a_graph_it_paused_resumes_when_the_machine_stays_on() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = interrupted_while_integrating(|_, _| cancel());
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));
        assert_eq!(bench.graph().status, GraphStatus::Running);
        assert!(crate::scheduler::has_activity(&bench.root), "sa boucle tourne");
        bench.end();

        // Abandonnée : l'heure est repoussée.
        let bench = interrupted_while_integrating(|root, _| {
            let later = "UPDATE graph_nodes SET spec = json_set(spec, '$.powerOff.at', '2026-12-31T23:00') \
                         WHERE node_id = 'off'";
            open_db(root).unwrap().execute(later, []).unwrap();
        });
        assert!(!bench.powered_off());
        assert_eq!(bench.off().1.as_deref(), Some(DROPPED));
        assert_eq!(bench.graph().status, GraphStatus::Running);
        bench.end();
    }

    #[test]
    fn a_graph_paused_or_canceled_by_the_user_is_left_alone() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // En pause avant l'extinction.
        let mut kept = None;
        let hold = |bench: &Bench| {
            bench.start();
            crate::scheduler::pause(&bench.root, bench.id).unwrap();
            integration_of(bench)
        };
        let bench = while_integrating(hold, |held| {
            cancel();
            kept = Some(held);
        });
        assert!(!bench.powered_off());
        assert_eq!(bench.graph().status, GraphStatus::Paused);
        bench.end();

        // Remis en pause pendant l'attente.
        let bench = interrupted_while_integrating(|root, id| {
            crate::scheduler::pause(root, id).unwrap();
            cancel();
        });
        assert_eq!(bench.graph().status, GraphStatus::Paused);
        bench.end();

        // Annulé pendant l'attente.
        let bench = interrupted_while_integrating(|root, id| {
            crate::scheduler::cancel(root, id, false).unwrap();
        });
        assert_eq!(bench.graph().status, GraphStatus::Cancelled);
        bench.end();
    }

    #[test]
    fn a_graph_that_cannot_resume_is_named() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let bench = interrupted_while_integrating(|root, _| {
            // Plan devenu invalide : la reprise est refusée.
            let broken = "UPDATE graph_nodes SET spec = json_set(spec, '$.depends', json('[\"absent\"]')) \
                          WHERE node_id = 'a'";
            open_db(root).unwrap().execute(broken, []).unwrap();
            cancel();
        });
        let calls = bench.host.take_calls();
        assert!(!calls.iter().any(|call| call == "power-off"));
        assert!(
            calls
                .iter()
                .any(|c| c.contains("resté en pause") && c.contains("« Nuit »")),
            "{calls:?}"
        );
        let (state, message) = bench.off();
        assert_eq!(state, NodeState::Skipped);
        let message = message.unwrap();
        assert!(
            message.starts_with(CANCELED) && message.contains("« Nuit »"),
            "{message}"
        );
        assert_eq!(bench.graph().status, GraphStatus::Paused);
        bench.end();
    }

    #[test]
    fn an_endless_integration_keeps_the_machine_on() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = None;
        let bench = while_integrating(integration_of, |held| kept = Some(held));
        assert!(!bench.powered_off());
        let (state, message) = bench.off();
        assert_eq!(state, NodeState::Blocked);
        assert!(message.unwrap().contains("toujours en cours"));
    }

    /// Extinction de 2 h, due : son graphe tourne si `started`.
    fn due_at_two(started: bool) -> (Bench, Due) {
        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        if started {
            bench.start();
        }
        let due = bench.scan("2026-12-31T02:00").unwrap();
        (bench, due)
    }

    /// 2 h jusqu'à la lecture `read` exclue, 8 h ensuite : la machine a dormi.
    fn asleep_from(read: u64) -> Clock<'static> {
        let hour = move |n| if n < read { "02:00" } else { "08:00" };
        clock(move |n| at(&format!("2026-12-31T{}", hour(n))))
    }

    #[test]
    fn a_sleep_at_any_step_skips_a_timed_power_off() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let missed = (NodeState::Skipped, Some(MISSED.to_string()));
        // Compte à rebours, puis dernier contrôle.
        for read in [TICKS - 10, TICKS + 1] {
            let (bench, due) = due_at_two(false);
            count_down(&bench.core, &due, Duration::ZERO, &mut asleep_from(read)).unwrap();
            assert!(!bench.powered_off(), "lecture {read}");
            assert_eq!(bench.off(), missed, "lecture {read}");
        }
        // Attente d'une intégration.
        let (bench, due) = due_at_two(false);
        let held = integration_of(&bench);
        count_down(&bench.core, &due, Duration::ZERO, &mut asleep_from(TICKS + 5)).unwrap();
        drop(held);
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), missed);
        // Mise en pause, puis dernier contrôle après elle : le graphe arrêté reprend.
        for read in [TICKS + 1, TICKS + 2] {
            let (bench, due) = due_at_two(true);
            count_down(&bench.core, &due, Duration::ZERO, &mut asleep_from(read)).unwrap();
            assert!(!bench.powered_off(), "lecture {read}");
            assert_eq!(bench.off(), missed, "lecture {read}");
            assert_eq!(bench.graph().status, GraphStatus::Running);
            bench.end();
        }
    }

    #[test]
    fn after_a_sleep_a_power_off_without_hour_counts_down_again() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        for read in [TICKS - 10, TICKS + 1] {
            let bench = Bench::new(PowerOff::default(), &["a"]);
            bench.scan("2026-12-31T01:00");
            bench.finish_a();
            let due = bench.scan("2026-12-31T02:00").unwrap();
            count_down(&bench.core, &due, Duration::ZERO, &mut asleep_from(read)).unwrap();
            assert!(!bench.powered_off(), "lecture {read}");
            assert!(bench.off().0.is_editable());

            bench.host.take_events();
            pass(&bench.core, Duration::ZERO, &mut fixed("2026-12-31T08:00"));
            let full = |e: &CoreEvent| matches!(e, CoreEvent::PowerOff(Some(c)) if c.delay == DELAY);
            assert!(bench.host.take_events().iter().any(full), "annoncée de nouveau");
            assert!(bench.powered_off());
        }
    }

    /// Mène l'extinction d'un graphe qui tourne ; `during` agit à chaque lecture de l'heure qui suit
    /// le compte à rebours (la première, numéro 1, juste après la mise en pause). La machine doit
    /// rester allumée.
    fn changed_after_the_pause(during: impl Fn(&Bench, u64)) -> Bench {
        let (bench, due) = due_at_two(true);
        let mut clock = clock(|n| {
            if n > TICKS {
                during(&bench, n - TICKS);
            }
            at("2026-12-31T02:00")
        });
        count_down(&bench.core, &due, Duration::ZERO, &mut clock).unwrap();
        drop(clock);
        assert!(!bench.powered_off());
        bench
    }

    /// Le graphe arrêté par l'extinction tourne de nouveau.
    fn resumed(bench: &Bench) {
        assert_eq!(bench.graph().status, GraphStatus::Running);
        bench.end();
    }

    #[test]
    fn a_decision_taken_after_the_pause_is_followed() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // Heure repoussée, pendant la mise en pause puis au dernier contrôle.
        for step in [1, 2] {
            let bench = changed_after_the_pause(|bench, read| {
                if read == step {
                    bench.sql(
                        "UPDATE graph_nodes SET spec = json_set(spec, '$.powerOff.at', '2026-12-31T23:00') \
                         WHERE node_id = 'off'",
                    );
                }
            });
            assert!(bench.off().0.is_editable());
            resumed(&bench);
        }

        // Nœud retiré.
        let bench = changed_after_the_pause(|bench, read| {
            if read == 2 {
                bench.sql("DELETE FROM graph_nodes WHERE node_id = 'off'");
            }
        });
        resumed(&bench);

        // Annulée.
        let bench = changed_after_the_pause(|_, _| cancel());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));
        resumed(&bench);
    }

    #[test]
    fn work_seen_after_the_pause_keeps_the_machine_on() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // Fichier modifié.
        let bench = changed_after_the_pause(|bench, _| bench.host.set_unsaved(vec!["brouillon.md".into()]));
        let (state, message) = bench.off();
        assert_eq!(state, NodeState::Blocked);
        assert!(message.unwrap().contains("brouillon.md"));
        resumed(&bench);

        // Graphe relancé par l'utilisateur.
        let bench = changed_after_the_pause(|bench, read| {
            if read == 1 {
                bench.start();
            }
        });
        assert_eq!(bench.off().1.as_deref(), Some(DROPPED));
        resumed(&bench);

        // Une intégration attendue finit, une autre commence pendant la seconde mise en pause.
        let held = std::cell::RefCell::new(None);
        let bench = changed_after_the_pause(|bench, read| match read {
            1 | 3 => *held.borrow_mut() = Some(integration_of(bench)),
            2 => {
                held.borrow_mut().take();
                bench.start();
            }
            _ => {}
        });
        assert_eq!(bench.off().1.as_deref(), Some(DROPPED));
        drop(held);
        resumed(&bench);
    }

    /// Une seconde extinction arrive à échéance (2 h 01) pendant le compte à rebours de la première,
    /// annulée ou interrompue par une veille.
    #[test]
    fn an_hour_reached_during_another_countdown_is_missed_only_if_asleep() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        for sleeps in [false, true] {
            let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
            let mut other = blank_node(NodeKind::Shutdown, "autre", "Extinction", None, "").task;
            other.power_off = timed("2026-12-31T02:01");
            let nodes = [blank_node(NodeKind::Human, "b", "b", None, "").task, other];
            let planned = crate::orchestrator::create_graph(&bench.root, "Autre", "", &nodes).unwrap();
            assert!(planned.errors.is_empty(), "{:?}", planned.errors);
            bench.status("paused");
            let second = || {
                let graph = load_graph(&open_db(&bench.root).unwrap(), planned.graph.id).unwrap();
                let node = graph.nodes.iter().find(|n| n.id == "autre").unwrap();
                (node.state, node.message.clone())
            };

            // 1 h 59 à la création et au premier passage, puis dix secondes par lecture depuis 2 h.
            let mut clock = clock(|n| {
                if n < 2 {
                    return at("2026-12-31T01:59");
                }
                if !sleeps && n == 100 {
                    cancel();
                }
                let slept = TimeDelta::hours(if sleeps && n >= 4 { 6 } else { 0 });
                at("2026-12-31T02:00") + TimeDelta::seconds(10 * (n as i64 - 2)) + slept
            });
            pass(&bench.core, Duration::ZERO, &mut clock);
            pass(&bench.core, Duration::ZERO, &mut clock);
            assert_eq!(bench.off().0, NodeState::Skipped);
            assert!(!bench.powered_off());
            pass(&bench.core, Duration::ZERO, &mut clock);
            if sleeps {
                assert_eq!(second(), (NodeState::Skipped, Some(MISSED.into())));
                assert!(!bench.powered_off());
            } else {
                assert_eq!(second().0, NodeState::Merged);
                assert!(bench.powered_off(), "annoncée normalement");
            }
        }
    }

    /// La base refuse tout nouvel état `state` d'un nœud, jusqu'à [`accept`].
    fn refuse(bench: &Bench, state: &str) {
        bench.sql(&format!(
            "CREATE TRIGGER refuse BEFORE UPDATE ON graph_nodes WHEN NEW.state = '{state}'
             BEGIN SELECT RAISE(ABORT, 'base occupée'); END"
        ));
    }

    fn accept(bench: &Bench) {
        bench.sql("DROP TRIGGER refuse");
    }

    #[test]
    fn a_cancel_the_database_refuses_still_holds() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // Pendant le compte à rebours, puis au dernier contrôle, après les pauses.
        for read in [TICKS - 10, TICKS] {
            let bench = Bench::new(PowerOff::default(), &["a"]);
            bench.scan("2026-12-31T02:00");
            bench.finish_a();
            let due = bench.scan("2026-12-31T02:00").unwrap();
            refuse(&bench, "skipped");
            let mut canceling = clock(|n| {
                if n == read {
                    cancel();
                }
                at("2026-12-31T02:00")
            });
            count_down(&bench.core, &due, Duration::ZERO, &mut canceling).unwrap_err();
            assert!(bench.off().0.is_editable(), "rien n'a pu être écrit");

            // Ni un nouveau passage, ni la reprise du graphe ne la font revenir.
            bench.host.take_events();
            arm(&bench.root, &bench.graph());
            pass(&bench.core, Duration::ZERO, &mut fixed("2026-12-31T02:01"));
            let announced = |e: &CoreEvent| matches!(e, CoreEvent::PowerOff(Some(_)));
            assert!(!bench.host.take_events().iter().any(announced), "lecture {read}");
            assert!(!bench.powered_off(), "lecture {read}");

            accept(&bench);
            pass(&bench.core, Duration::ZERO, &mut fixed("2026-12-31T02:02"));
            assert!(!bench.powered_off());
            assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));
            assert!(!settled().contains_key(&due.key), "enregistrée");

            // Relancée par l'utilisateur, elle compte de nouveau.
            let retry = crate::scheduler::NodeAction::Retry;
            crate::scheduler::node_action(&bench.root, bench.id, "off", retry).unwrap();
            assert!(bench.scan("2026-12-31T02:03").is_some());
        }
    }

    #[test]
    fn a_refusal_the_database_refuses_still_holds() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let (bench, due) = due_at_two(false);
        bench.host.set_unsaved(vec!["brouillon.md".into()]);
        refuse(&bench, "blocked");
        count_down(&bench.core, &due, Duration::ZERO, &mut fixed("2026-12-31T02:00")).unwrap_err();
        // Enregistré depuis : l'extinction refusée n'a pas lieu pour autant.
        bench.host.set_unsaved(vec![]);
        pass(&bench.core, Duration::ZERO, &mut fixed("2026-12-31T02:01"));
        assert!(!bench.powered_off());
        accept(&bench);
        pass(&bench.core, Duration::ZERO, &mut fixed("2026-12-31T02:01"));
        assert!(!bench.powered_off());
        assert_eq!(bench.off().0, NodeState::Blocked);
    }

    #[test]
    fn a_cancel_during_the_last_check_is_followed() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // L'heure est lue après l'annulation : ce clic échappe au dernier contrôle.
        let (bench, due) = due_at_two(false);
        let mut last = clock(|n| {
            if n == TICKS + 1 {
                cancel();
            }
            at("2026-12-31T02:00")
        });
        count_down(&bench.core, &due, Duration::ZERO, &mut last).unwrap();
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));

        // De même quand ce contrôle abandonne l'extinction : elle n'est pas annoncée de nouveau.
        let bench = Bench::new(PowerOff::default(), &["a"]);
        bench.scan("2026-12-31T01:00");
        bench.finish_a();
        let due = bench.scan("2026-12-31T02:00").unwrap();
        let mut asleep = clock(|n| {
            if n < 5 {
                return at("2026-12-31T02:00");
            }
            cancel();
            at("2026-12-31T08:00")
        });
        count_down(&bench.core, &due, Duration::ZERO, &mut asleep).unwrap();
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));
    }

    #[test]
    fn a_note_never_revives_a_power_off_the_user_skipped() {
        let bench = Bench::new(PowerOff::default(), &["a"]);
        let read = bench.graph();
        let node = read.nodes.iter().find(|n| n.id == "off").unwrap();
        bench.sql("UPDATE graph_nodes SET state = 'skipped' WHERE node_id = 'off'");
        let key: Key = (bench.root.clone(), bench.id, "off".into());
        note(&bench.core, &key, node, "Attend.").unwrap();
        assert_eq!(bench.off(), (NodeState::Skipped, node.message.clone()));
    }
}

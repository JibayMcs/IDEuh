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
//! Sans heure, elle attend aussi que le reste du travail d'IDEuh soit fini. Un graphe qui n'attend
//! que l'utilisateur (validation, décision) ne la retient pas : c'est voulu. Avec une heure, elle a
//! lieu à l'heure dite : les graphes en cours sont mis en pause et reprendront où ils en étaient.
//! Une conversation qui travaille encore ne la retient pas : elle est interrompue (elle se reprend
//! ensuite), et le compte à rebours le dit.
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
use crate::orchestrator::{Graph, GraphNode, GraphStatus, NodeKind, NodeState, load_graph};
use crate::tasks::{open_db, sql};

/// Temps laissé pour annuler.
pub const DELAY: Duration = Duration::from_secs(120);
/// Entre deux lectures des graphes.
const EVERY: Duration = Duration::from_secs(5);
/// Au-delà de ce retard, une heure passée entre deux lectures l'a été pendant une veille.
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
    /// Une conversation travaille encore : l'extinction l'interrompra.
    pub interrupts_conversation: bool,
}

/// Projet, graphe et nœud.
type Key = (PathBuf, i64, String);

/// Extinctions vues en attente par cette instance.
static ARMED: LazyLock<Mutex<HashSet<Key>>> = LazyLock::new(Default::default);
/// L'utilisateur annule le compte à rebours en cours.
static CANCEL: AtomicBool = AtomicBool::new(false);

fn armed() -> MutexGuard<'static, HashSet<Key>> {
    ARMED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Annule l'extinction annoncée.
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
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

/// Extinction à faire.
struct Due {
    key: Key,
    title: String,
    /// À l'heure dite : le travail en cours ne la retient pas.
    timed: bool,
}

/// Ce qui travaille encore dans IDEuh, `None` si rien.
fn busy(core: &Core) -> Option<String> {
    let mut roots = crate::scheduler::working_roots();
    roots.sort();
    if let Some(root) = roots.first() {
        let titles = crate::scheduler::running_graphs(root);
        return Some(
            titles
                .first()
                .map_or_else(|| "un graphe".into(), |title| format!("le graphe « {title} »")),
        );
    }
    conversation_working(core).then(|| "une conversation".into())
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

/// Change le message d'une extinction, sans toucher à son état.
fn set_message(core: &Core, key: &Key, message: &str) -> Result<()> {
    let (root, graph, node) = key;
    crate::scheduler::with_plan(root, *graph, || {
        let db = open_db(root)?;
        let current = load_graph(&db, *graph)?;
        match current.nodes.iter().find(|n| n.id == *node) {
            Some(n) => crate::scheduler::set_state(&db, *graph, node, n.state, Some(message)),
            None => Ok(()),
        }
    })?;
    crate::scheduler::emit_changed(core, root, *graph);
    Ok(())
}

/// Dit pourquoi une extinction due attend encore.
fn note(core: &Core, key: &Key, node: &GraphNode, message: &str) -> Result<()> {
    if node.message.as_deref() == Some(message) {
        return Ok(());
    }
    set(core, key, node.state, message)
}

/// Lit les graphes des projets ouverts. `since` : lecture précédente.
fn scan(core: &Core, since: NaiveDateTime, now: NaiveDateTime) -> Option<Due> {
    let mut found = None;
    for root in crate::tabs::roots(core) {
        // Projet mené par une autre instance : c'est elle qui éteint.
        let Some(_lease) = crate::lease::pin(&root) else {
            continue;
        };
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

/// Compte à rebours, puis extinction. `tick` : durée d'une seconde (les tests la raccourcissent).
/// `clock` : l'heure, relue à chaque seconde.
fn count_down(core: &Core, due: &Due, tick: Duration, clock: impl Fn() -> NaiveDateTime) -> Result<()> {
    CANCEL.store(false, Ordering::SeqCst);
    let announce = |countdown| core.emit(CoreEvent::PowerOff(countdown));
    let interrupts_conversation = conversation_working(core);
    announce(Some(Countdown {
        graph: due.title.clone(),
        delay: DELAY,
        interrupts_conversation,
    }));
    let minutes = DELAY.as_secs() / 60;
    let mut body = format!("Demandée par le graphe « {} ». Annulable dans IDEuh.", due.title);
    if interrupts_conversation {
        body.push_str(" Une conversation travaille encore, elle sera interrompue.");
    }
    alert(
        core,
        AlertKind::Action,
        &format!("IDEuh : extinction dans {minutes} minutes"),
        &body,
    );
    for _ in 0..DELAY.as_secs() {
        std::thread::sleep(tick);
        if CANCEL.load(Ordering::SeqCst) {
            announce(None);
            return set(core, &due.key, NodeState::Skipped, CANCELED);
        }
        // Plus due (heure repoussée, lien ajouté, fusion retirée) : abandonnée, sans rien écrire
        // dans le nœud. Du travail a repris : l'extinction sans heure l'attend, et sera annoncée
        // de nouveau.
        if !still_wanted(&due.key, clock()) || (!due.timed && busy(core).is_some()) {
            announce(None);
            return Ok(());
        }
    }
    let mut paused = Paused::new();
    let outcome = turn_off(core, due, &clock, &mut paused);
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
    match outcome {
        Ok(Outcome::Off) => Ok(()),
        Ok(Outcome::Skipped(why)) => set(core, &due.key, NodeState::Skipped, &with_left(why)),
        Ok(Outcome::Dropped) => set_message(core, &due.key, &with_left(DROPPED)),
        Err(e) => {
            let why = e.to_string();
            alert(core, AlertKind::Error, "IDEuh : extinction impossible", &why);
            set(core, &due.key, NodeState::Blocked, &with_left(&why))
        }
    }
}

/// Ce qu'il est advenu d'une extinction au bout de son compte à rebours.
enum Outcome {
    Off,
    /// Annulée par l'utilisateur, ou heure passée pendant une veille : elle n'aura plus lieu.
    Skipped(&'static str),
    /// Plus due, ou du travail a repris : abandonnée, comme pendant le compte à rebours.
    Dropped,
}

/// Graphes mis en pause par cette extinction : titre et événement de la pause.
type Paused = HashMap<(PathBuf, i64), (String, i64)>;

/// Met en pause les graphes en cours (notés dans `paused`), attend la confirmation de chaque arrêt
/// puis la fin des intégrations et fusions de run, et éteint. Un arrêt non confirmé, une erreur de
/// pause ou une intégration trop longue gardent la machine allumée ; l'appelant reprend alors
/// `paused`.
fn turn_off(core: &Core, due: &Due, clock: &impl Fn() -> NaiveDateTime, paused: &mut Paused) -> Result<Outcome> {
    check_unsaved(core)?;
    pause_all(due, paused)?;
    if integrating(core, due) {
        set_message(core, &due.key, INTEGRATING)?;
        let deadline = Instant::now() + INTEGRATION_WAIT;
        let mut last = clock();
        while integrating(core, due) {
            std::thread::sleep(POLL);
            if CANCEL.load(Ordering::SeqCst) {
                return Ok(Outcome::Skipped(CANCELED));
            }
            let now = clock();
            // La machine a dormi : rien ne s'éteint au réveil.
            if now - last > LATE {
                armed().remove(&due.key);
                return Ok(Outcome::Skipped(MISSED));
            }
            last = now;
            if !still_wanted(&due.key, now) || (!due.timed && busy(core).is_some()) {
                return Ok(Outcome::Dropped);
            }
            if Instant::now() >= deadline {
                return Err(Error::msg(
                    "Extinction refusée : une intégration ou une fusion est toujours en cours après \
                     15 minutes. La machine reste allumée.",
                ));
            }
        }
        // L'attente a pu être longue : un graphe a pu reprendre, un fichier être modifié.
        pause_all(due, paused)?;
        check_unsaved(core)?;
    }
    if CANCEL.load(Ordering::SeqCst) {
        return Ok(Outcome::Skipped(CANCELED));
    }
    // Écrit juste avant l'ordre, une fois tous les arrêts confirmés : le graphe ne redemandera
    // pas l'extinction au prochain démarrage.
    let at = Local::now().format("%H:%M");
    set(core, &due.key, NodeState::Merged, &format!("Machine éteinte à {at}."))?;
    core.host.power_off()?;
    Ok(Outcome::Off)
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
fn pause_all(due: &Due, paused: &mut Paused) -> Result<()> {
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
    Ok(())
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

/// Surveille les extinctions des projets ouverts, tant que l'application tourne.
pub fn watch(core: Core) {
    let run = move || {
        let mut since = Local::now().naive_local();
        loop {
            std::thread::sleep(EVERY);
            let now = Local::now().naive_local();
            if let Some(due) = scan(&core, since, now)
                && let Err(e) = count_down(&core, &due, Duration::from_secs(1), || Local::now().naive_local())
            {
                eprintln!("[ideuh] extinction ({}) : {e}", due.title);
            }
            since = now;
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
        count_down(&bench.core, &due, Duration::ZERO, || at("2026-12-31T20:02")).unwrap();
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
        count_down(&bench.core, &due, Duration::from_millis(20), || at("2026-12-31T02:00")).unwrap();
        canceling.join().unwrap();
        assert!(!bench.powered_off());
        assert_eq!(bench.off(), (NodeState::Skipped, Some(CANCELED.into())));

        let bench = Bench::new(timed("2026-12-31T02:00"), &[]);
        bench.scan("2026-12-31T01:00");
        let due = bench.scan("2026-12-31T02:00").unwrap();
        bench.host.set_unsaved(vec!["brouillon.md".into()]);
        count_down(&bench.core, &due, Duration::ZERO, || at("2026-12-31T02:00")).unwrap();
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
        count_down(&bench.core, &due, Duration::ZERO, || at("2026-12-31T02:00")).unwrap();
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
        count_down(&bench.core, &due, Duration::ZERO, || at("2026-12-31T02:00")).unwrap();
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
            let counting = scope.spawn(move || count_down(core, &due, Duration::ZERO, || at("2026-12-31T02:00")));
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
}

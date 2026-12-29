//! Poids des projets : ce que chaque projet connu (onglets et projets récents) occupe sur le
//! disque, ventilé pour `.ideuh/`, et la part qu'un nettoyage récupérerait. Le calcul se fait à
//! la demande, hors du fil de l'interface, et son résultat est gardé en cache.
//!
//! Un fichier à plusieurs liens physiques n'est compté qu'une fois. Le projet est parcouru avant
//! `.ideuh/` : une dépendance reprise en liens physiques par un worktree pèse sur le projet, pas
//! sur `.ideuh/`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::platform::{Canonicalize, Slash};
use crate::tasks::storage::{SHARED_TARGET, TARGET_BASES};
use crate::tasks::{CONVERSATIONS_DIR, LEGACY_CONVERSATIONS_DIR, LEGACY_WORKTREES_DIR, STATE_DIR};

mod recover;
#[cfg(test)]
mod tests;
mod walk;

pub use recover::{Cleanup, RecoverKind, Recoverable, RunningGraph};
use walk::{Seen, walk};

/// Au-delà, un résultat en cache est recalculé à la demande suivante.
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Ventilation du poids de `.ideuh/` (anciens dossiers d'IDEuh compris).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Breakdown {
    pub total: u64,
    pub task_worktrees: u64,
    pub integration_worktrees: u64,
    /// Dossiers de build Rust, partagé compris.
    pub targets: u64,
    /// `node_modules` et `vendor` des worktrees.
    pub dependencies: u64,
    pub database: u64,
    pub reports: u64,
    pub media: u64,
    pub conversations: u64,
    pub other: u64,
}

/// Tout le dossier du projet réparti en catégories disjointes, dont la somme est
/// [`ProjectDisk::total`]. Les dossiers de build et de dépendances comptent dans leur catégorie
/// où qu'ils soient, à la racine comme dans les worktrees.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Categories {
    /// Le projet lui-même, sans ses builds ni ses dépendances.
    pub project: u64,
    /// Le reste de `.ideuh/` : base, rapports, médias, conversations…
    pub ideuh: u64,
    /// Worktrees des tâches et des runs, sans leurs builds ni leurs dépendances.
    pub worktrees: u64,
    /// Dossiers de build Rust (`target/`).
    pub target: u64,
    pub node_modules: u64,
    pub vendor: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDisk {
    pub root: String,
    pub name: String,
    /// Poids du dossier entier, `.ideuh/` compris.
    pub total: u64,
    pub ideuh: Breakdown,
    pub categories: Categories,
    pub recoverable_bytes: u64,
    pub recoverable: Vec<Recoverable>,
    /// Dernier usage (secondes Unix) : base d'IDEuh, conversations ou dépôt Git.
    pub last_used: Option<i64>,
    pub running_graphs: Vec<RunningGraph>,
    pub computed_at: i64,
    /// La base du projet est illisible : rien n'est alors proposé au nettoyage.
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    pub root: String,
    pub name: String,
    /// Dernier résultat connu (`None` : pas encore calculé).
    pub report: Option<Arc<ProjectDisk>>,
    /// Un calcul est prévu ou en cours : `report` est en cours de mise à jour.
    pub computing: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskOverview {
    pub projects: Vec<ProjectEntry>,
}

#[derive(Default)]
struct Slot {
    /// Un seul calcul à la fois par projet.
    compute: Mutex<()>,
    state: Mutex<SlotState>,
}

#[derive(Default)]
struct SlotState {
    /// Dernier résultat, et le début de son calcul.
    report: Option<(Instant, Arc<ProjectDisk>)>,
    /// Un calcul en arrière-plan est prévu ou en cours.
    queued: bool,
    /// Rafraîchissement demandé depuis : un nouveau calcul suit celui en cours.
    again: bool,
}

static CACHE: LazyLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = LazyLock::new(Default::default);

fn slot(root: &Path) -> Arc<Slot> {
    CACHE.lock().unwrap().entry(root.to_path_buf()).or_default().clone()
}

fn name_of(root: &Path) -> String {
    root.file_name()
        .map_or_else(|| root.slash(), |n| n.to_string_lossy().into_owned())
}

/// Projets connus d'IDEuh : ceux des onglets, puis les projets récents, sans doublon.
pub fn known_projects(core: &Core) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    crate::tabs::roots(core)
        .into_iter()
        .chain(crate::project::recents(core).into_iter().map(PathBuf::from))
        .filter(|root| root.is_dir() && seen.insert(root.canonical().unwrap_or_else(|_| root.clone())))
        .collect()
}

/// Poids du projet, depuis le cache s'il est récent et sans `refresh`. Bloquant.
pub fn measure(root: &Path, refresh: bool) -> Arc<ProjectDisk> {
    let asked = Instant::now();
    let slot = slot(root);
    let _one = slot.compute.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, report)) = &slot.state.lock().unwrap().report {
        // Un calcul commencé pendant l'attente vaut un rafraîchissement.
        if *at >= asked || (!refresh && at.elapsed() < CACHE_TTL) {
            return report.clone();
        }
    }
    let started = Instant::now();
    let report = Arc::new(compute(root, SystemTime::now()));
    slot.state.lock().unwrap().report = Some((started, report.clone()));
    report
}

/// Calcul en arrière-plan d'un projet mis en file par [`overview`], refait tant qu'un
/// rafraîchissement a été demandé pendant qu'il tournait.
fn compute_queued(root: &Path, mut refresh: bool) {
    let slot = slot(root);
    loop {
        // Une demande antérieure au début du calcul est servie par lui.
        refresh |= std::mem::take(&mut slot.state.lock().unwrap().again);
        if std::panic::catch_unwind(|| measure(root, refresh)).is_err() {
            eprintln!("[ideuh] poids de {} : calcul interrompu", root.display());
        }
        let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.again {
            state.queued = false;
            return;
        }
    }
}

/// Ce qui est connu de chaque projet, sans attendre : les calculs manquants ou anciens (tous
/// avec `refresh`) partent en arrière-plan, et `computing` reste vrai jusqu'à leur fin. Avec
/// `refresh`, un projet déjà en file est recalculé à la suite.
pub fn overview(core: &Core, refresh: bool) -> DiskOverview {
    let mut todo = Vec::new();
    let projects = known_projects(core)
        .into_iter()
        .map(|root| {
            let slot = slot(&root);
            let mut state = slot.state.lock().unwrap();
            let fresh = state.report.as_ref().is_some_and(|(at, _)| at.elapsed() < CACHE_TTL);
            if state.queued {
                state.again |= refresh;
            } else if refresh || !fresh {
                state.queued = true;
                todo.push(root.clone());
            }
            ProjectEntry {
                name: name_of(&root),
                root: root.slash(),
                report: state.report.as_ref().map(|(_, r)| r.clone()),
                computing: state.queued,
            }
        })
        .collect();
    if !todo.is_empty() {
        // Un seul fil pour tous : les projets se mesurent l'un après l'autre, sans saturer le
        // disque.
        std::thread::spawn(move || {
            for root in todo {
                compute_queued(&root, refresh);
            }
        });
    }
    DiskOverview { projects }
}

/// [`overview`] pour l'interface.
pub async fn disk_overview(core: &Core, refresh: bool) -> Result<DiskOverview> {
    let core = core.clone();
    blocking(move || Ok(overview(&core, refresh))).await
}

/// Poids d'un projet connu, pour l'interface (attend la fin du calcul, hors de son fil).
pub async fn disk_project(core: &Core, root: &str, refresh: bool) -> Result<Arc<ProjectDisk>> {
    let wanted = Path::new(root).canonical()?;
    let root = known_projects(core)
        .into_iter()
        .find(|r| r.canonical().is_ok_and(|r| r == wanted))
        .ok_or_else(|| Error::msg(format!("projet inconnu d'IDEuh : {root}")))?;
    blocking(move || Ok(measure(&root, refresh))).await
}

/// Supprime les éléments confirmés (chemins de [`Recoverable`]) encore récupérables ; le poids
/// du projet sera recalculé.
pub fn cleanup(root: &Path, approved: &[String]) -> Result<Cleanup> {
    let out = recover::cleanup(root, approved, SystemTime::now());
    slot(root).state.lock().unwrap().report = None;
    out
}

/// Place réellement libérée en supprimant `dir` : un fichier à liens physiques gardés ailleurs
/// n'y compte pas.
pub(crate) fn owned_bytes(dir: &Path) -> u64 {
    walk::Freed::default().of(dir)
}

/// Plus de la moitié du contenu de `dir` est partagée avec l'extérieur (liens physiques).
pub(crate) fn mostly_linked(dir: &Path) -> bool {
    let (mut seen, mut total) = (Seen::default(), 0);
    walk(dir, (), &mut |_, _, _, ()| Some(()), &mut |(), f| {
        total += seen.count(&f)
    });
    owned_bytes(dir) * 2 < total
}

/// Taille lisible (Kio, Mio, Gio).
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Kio", "Mio", "Gio", "Tio"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} o")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Place d'un fichier dans la ventilation de `.ideuh/`.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// Racine de `.ideuh/`.
    State,
    /// Dossier des worktrees.
    Worktrees,
    Task,
    Integration,
    Targets,
    /// `node_modules` d'un worktree.
    Dependencies,
    /// `vendor` d'un worktree.
    Vendor,
    Database,
    Reports,
    Media,
    Conversations,
    Other,
}

fn part_of(parent: &Path, name: &str, is_dir: bool, context: Part) -> Part {
    match context {
        Part::State => match name {
            "worktrees" if is_dir => Part::Worktrees,
            "reports" | "logs" if is_dir => Part::Reports,
            "media" if is_dir => Part::Media,
            TARGET_BASES if is_dir => Part::Targets,
            "conversations" if is_dir => Part::Conversations,
            _ if !is_dir && name.starts_with("ideuh.db") => Part::Database,
            _ => Part::Other,
        },
        Part::Worktrees if name == SHARED_TARGET => Part::Targets,
        Part::Worktrees if name.starts_with("_run-") || name.starts_with(".baseline-") => Part::Integration,
        Part::Worktrees if is_dir => Part::Task,
        Part::Worktrees => Part::Other,
        Part::Task | Part::Integration if is_dir => match name {
            "target" if parent.join(name).join("CACHEDIR.TAG").is_file() => Part::Targets,
            "node_modules" => Part::Dependencies,
            "vendor" => Part::Vendor,
            "reports" if parent.ends_with(STATE_DIR) => Part::Reports,
            _ => context,
        },
        _ => context,
    }
}

/// Catégorie d'un fichier hors de `.ideuh/`, héritée du dossier qui le contient.
#[derive(Clone, Copy, PartialEq)]
enum Outside {
    Project,
    Target,
    NodeModules,
    Vendor,
}

fn outside_part(parent: &Path, name: &str, is_dir: bool, context: Outside) -> Outside {
    match name {
        _ if !is_dir || context != Outside::Project => context,
        "node_modules" => Outside::NodeModules,
        "vendor" => Outside::Vendor,
        "target" if parent.join(name).join("CACHEDIR.TAG").is_file() => Outside::Target,
        _ => context,
    }
}

fn compute(root: &Path, now: SystemTime) -> ProjectDisk {
    let mut seen = Seen::default();
    let ours = [STATE_DIR, LEGACY_WORKTREES_DIR, LEGACY_CONVERSATIONS_DIR];
    let mut outside = 0;
    let mut categories = Categories::default();
    walk(
        root,
        Outside::Project,
        &mut |parent, name, is_dir, context| {
            (parent != root || !ours.contains(&name)).then(|| outside_part(parent, name, is_dir, context))
        },
        &mut |part, f| {
            let bytes = seen.count(&f);
            outside += bytes;
            *match part {
                Outside::Project => &mut categories.project,
                Outside::Target => &mut categories.target,
                Outside::NodeModules => &mut categories.node_modules,
                Outside::Vendor => &mut categories.vendor,
            } += bytes;
        },
    );
    let mut ideuh = Breakdown::default();
    let areas = [
        (STATE_DIR, Part::State),
        (LEGACY_WORKTREES_DIR, Part::Worktrees),
        (LEGACY_CONVERSATIONS_DIR, Part::Conversations),
    ];
    for (dir, part) in areas {
        walk(
            &root.join(dir),
            part,
            &mut |parent, name, is_dir, context| Some(part_of(parent, name, is_dir, context)),
            &mut |part, f| {
                let bytes = seen.count(&f);
                ideuh.total += bytes;
                *match part {
                    Part::Task | Part::Integration => &mut categories.worktrees,
                    Part::Targets => &mut categories.target,
                    Part::Dependencies => &mut categories.node_modules,
                    Part::Vendor => &mut categories.vendor,
                    _ => &mut categories.ideuh,
                } += bytes;
                *match part {
                    Part::Task => &mut ideuh.task_worktrees,
                    Part::Integration => &mut ideuh.integration_worktrees,
                    Part::Targets => &mut ideuh.targets,
                    Part::Dependencies | Part::Vendor => &mut ideuh.dependencies,
                    Part::Database => &mut ideuh.database,
                    Part::Reports => &mut ideuh.reports,
                    Part::Media => &mut ideuh.media,
                    Part::Conversations => &mut ideuh.conversations,
                    Part::State | Part::Worktrees | Part::Other => &mut ideuh.other,
                } += bytes;
            },
        );
    }
    // Lu avant la base : sa lecture ne doit pas compter comme un usage.
    let last_used = last_used(root);
    let (recoverable, running_graphs, warning) = match recover::read_state(root) {
        Ok(state) => (recover::plan(root, &state, now), state.running, None),
        Err(e) => (vec![], vec![], Some(e.to_string())),
    };
    ProjectDisk {
        root: root.slash(),
        name: name_of(root),
        total: outside + ideuh.total,
        ideuh,
        categories,
        recoverable_bytes: recoverable.iter().map(|r| r.bytes).sum(),
        recoverable,
        last_used,
        running_graphs,
        computed_at: seconds(SystemTime::now()),
        warning,
    }
}

fn seconds(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn last_used(root: &Path) -> Option<i64> {
    let index = format!("{CONVERSATIONS_DIR}/index.json");
    [
        ".ideuh/ideuh.db",
        ".ideuh/ideuh.db-wal",
        index.as_str(),
        ".git/index",
        ".git/HEAD",
        ".git/logs/HEAD",
    ]
    .iter()
    .filter_map(|p| std::fs::metadata(root.join(p)).and_then(|m| m.modified()).ok())
    .max()
    .map(seconds)
}

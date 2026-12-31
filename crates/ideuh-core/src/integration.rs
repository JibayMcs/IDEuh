//! File d'intégration des tâches (palier 2) : les tâches prêtes sont fusionnées une à une
//! dans une branche `ideuh/run-N`, extraite dans son propre worktree
//! (`.ideuh/worktrees/_run-N`). Après chaque fusion, les gates tournent sur l'état intégré :
//! deux tâches correctes séparément mais incompatibles ensemble sont détectées ici (sauf graphe en
//! vérification finale : la fusion seule, son nœud final vérifie tout). En cas de
//! conflit ou d'échec, la branche du run revient à son état précédent ; les branches des
//! tâches ne sont jamais réécrites. Rien ne touche la branche de l'utilisateur avant la
//! relecture finale et la fusion du run, d'un clic, refusée tant que son arbre n'a pas passé
//! toutes les gates activées (integration/verified.rs).

use crate::core::question::{ASK_TIMEOUT, Answer, Question, ask};
use crate::core::{Core, ProjectEvent};
use crate::tasks::WorktreeVars;
use crate::tasks::worktree::{WorkCommit, commit_work};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Instant;

use git2::Repository;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result, blocking};
use crate::gates::{self, GateResult};
use crate::git::CommitFile;
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::guard;
use crate::orchestrator::{GraphConfig, VerifyMode};
use crate::platform::Slash;
use crate::process::Cancel;
use crate::settings::{ReviewMode, Settings};
use crate::tasks::{TaskInfo, find, info, open_db, repo_paths, sql, worktrees_dir};

mod verified;

pub use verified::{RunVerification, run_verification, run_verify};
pub(crate) use verified::{is_verified, slot_then_run, snapshot, spawn_verify, verifying_roots};

const RUN_BRANCH: &str = "ideuh/run-";
/// Préfixe du worktree du run : un slug de tâche ne commence jamais par `_`.
pub(crate) const RUN_DIR: &str = "_run-";

#[derive(Debug, Clone)]
struct RunRow {
    id: i64,
    /// Dépôt du run, relatif à la racine du projet (`""` : le dépôt racine).
    repo: String,
    number: i64,
    branch: String,
    target: String,
    base_sha: String,
    created_at: i64,
}

crate::sql_enum::sql_enum! {
    /// État d'une tâche dans la file d'intégration.
    pub enum ItemStatus {
        Queued = "queued",
        Merging = "merging",
        Verifying = "verifying",
        Integrated = "integrated",
        Conflict = "conflict",
        Failed = "failed",
        /// Arrêtée avant la fusion (travail non commité, branche introuvable…).
        Blocked = "blocked",
    }
}

impl ItemStatus {
    /// En cours de traitement par la file (attente comprise).
    pub fn is_pending(self) -> bool {
        matches!(self, ItemStatus::Queued | ItemStatus::Merging | ItemStatus::Verifying)
    }
}

crate::sql_enum::sql_enum! {
    /// État d'un run d'intégration.
    pub enum RunStatus {
        Open = "open",
        Merged = "merged",
        Abandoned = "abandoned",
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunItem {
    pub task_id: String,
    pub title: String,
    pub status: ItemStatus,
    pub message: Option<String>,
    pub results: Option<Vec<GateResult>>,
    pub sha: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    /// Dépôt du run (`""` : le dépôt racine).
    pub repo: String,
    pub number: i64,
    pub branch: String,
    /// Branche de l'utilisateur où le run sera fusionné.
    pub target: String,
    pub worktree: String,
    /// Dossier du projet dans le worktree du run.
    pub cwd: String,
    pub base_sha: String,
    pub created_at: i64,
    pub items: Vec<RunItem>,
    /// La file est en cours de traitement.
    pub processing: bool,
}

const RUN_COLUMNS: &str = "id, repo, number, branch, target, base_sha, created_at";

fn run_row(r: &rusqlite::Row) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: r.get(0)?,
        repo: r.get(1)?,
        number: r.get(2)?,
        branch: r.get(3)?,
        target: r.get(4)?,
        base_sha: r.get(5)?,
        created_at: r.get(6)?,
    })
}

/// Run ouvert du dépôt `repo` (un par dépôt).
fn open_run(db: &Connection, repo: &str) -> Result<Option<RunRow>> {
    db.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM runs WHERE status = 'open' AND repo = ?1 ORDER BY id DESC LIMIT 1"),
        [repo],
        run_row,
    )
    .optional()
    .map_err(sql)
}

/// Runs ouverts de tous les dépôts du projet.
fn open_runs(db: &Connection) -> Result<Vec<RunRow>> {
    db.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM runs WHERE status = 'open' ORDER BY repo, id"
    ))
    .and_then(|mut s| s.query_map([], run_row)?.collect::<rusqlite::Result<Vec<_>>>())
    .map_err(sql)
}

/// Worktree d'un run : `_run-N` pour le dépôt racine, `_run-<dépôt>-N` pour un dépôt imbriqué.
pub(crate) fn run_worktree(root: &Path, repo: &str, number: i64) -> PathBuf {
    let name = if repo.is_empty() {
        format!("{RUN_DIR}{number}")
    } else {
        format!("{RUN_DIR}{}-{number}", repo.replace(['/', '\\'], "-"))
    };
    crate::tasks::worktree_path(root, name)
}

fn run_cwd(worktree: &Path, sub: &Path) -> PathBuf {
    if sub.as_os_str().is_empty() {
        worktree.to_path_buf()
    } else {
        worktree.join(sub)
    }
}

/// Run ouvert du dépôt `repo`, créé au besoin depuis sa branche courante.
fn ensure_run(root: &Path, db: &Connection, repo_id: &str, workdir: &Path, sub: &Path) -> Result<RunRow> {
    if let Some(run) = open_run(db, repo_id)?
        && run_worktree(root, repo_id, run.number).is_dir()
    {
        return Ok(run);
    }
    let repo = Repository::open(workdir)?;
    let head = repo.head().map_err(|_| Error::msg("dépôt sans commit"))?;
    if !head.is_branch() {
        return Err(Error::msg("HEAD détachée : basculez sur une branche avant d'intégrer"));
    }
    let target = head.shorthand().map(String::from).unwrap_or_default();
    let base = head.target().ok_or_else(|| Error::msg("HEAD sans commit"))?.to_string();
    // Ancien run de ce dépôt abandonné sans nettoyage (ou ouvert sans worktree) : on le ferme.
    db.execute(
        "UPDATE runs SET status = 'abandoned', closed_at = ?1 WHERE status = 'open' AND repo = ?2",
        params![chrono::Utc::now().timestamp(), repo_id],
    )
    .map_err(sql)?;
    let mut number: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(number), 0) + 1 FROM runs WHERE repo = ?1",
            [repo_id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    while repo
        .find_branch(&format!("{RUN_BRANCH}{number}"), git2::BranchType::Local)
        .is_ok()
        || run_worktree(root, repo_id, number).exists()
    {
        number += 1;
    }
    let branch = format!("{RUN_BRANCH}{number}");
    let worktree = run_worktree(root, repo_id, number);
    std::fs::create_dir_all(worktrees_dir(root))?;
    git(
        workdir,
        &["worktree", "add", "-b", &branch, &worktree.to_string_lossy(), &base],
        LOCAL_TIMEOUT,
    )?;
    crate::tasks::prepare_dependencies(&crate::tasks::repo_dir(root, repo_id), &worktree, sub);
    let created_at = chrono::Utc::now().timestamp();
    db.execute(
        "INSERT INTO runs (repo, number, branch, target, base_sha, status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6)",
        params![repo_id, number, branch, target, base, created_at],
    )
    .map_err(sql)?;
    Ok(RunRow {
        id: db.last_insert_rowid(),
        repo: repo_id.to_string(),
        number,
        branch,
        target,
        base_sha: base,
        created_at,
    })
}

fn set_item(db: &Connection, run: i64, task: &str, status: ItemStatus, message: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE run_items SET status = ?1, message = ?2, updated_at = ?3 WHERE run_id = ?4 AND task_id = ?5",
        params![status, message, chrono::Utc::now().timestamp(), run, task],
    )
    .map_err(sql)?;
    Ok(())
}

/// Met une tâche dans la file du run ouvert (créé au besoin). Une tâche en échec ou en conflit
/// y retourne en fin de file.
pub fn enqueue(root: &Path, id: &str) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    let entry = prepare_entry(root, id)?;
    queue_held(&open_db(root)?, &entry)
}

/// Tâche prête à entrer dans la file d'un run ouvert ([`prepare_entry`]).
pub(crate) struct QueueEntry {
    run: i64,
    branch: String,
    task: String,
    title: String,
}

/// Première moitié d'[`enqueue`], bail tenu par l'appelant : contrôle la tâche et ouvre le run au
/// besoin. Fait du travail git, donc jamais sous un plan (voir `with_plan`). Rien n'est mis en file.
pub(crate) fn prepare_entry(root: &Path, id: &str) -> Result<QueueEntry> {
    #[cfg(test)]
    crate::scheduler::assert_outside_plan("préparation de la mise en file");
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            task.title
        )));
    }
    if task.ahead == 0 && task.uncommitted == 0 {
        return Err(Error::msg(format!("« {} » n'a encore rien à intégrer", task.title)));
    }
    let run = ensure_run(root, &db, &row.repo, &workdir, &sub)?;
    Ok(QueueEntry {
        run: run.id,
        branch: run.branch,
        task: id.to_string(),
        title: task.title,
    })
}

/// Seconde moitié d'[`enqueue`], bail tenu par l'appelant : la mise en file, en base seulement. Elle
/// peut donc se faire sous un plan, et dans la transaction de l'appelant.
pub(crate) fn queue_held(db: &Connection, entry: &QueueEntry) -> Result<()> {
    let QueueEntry {
        run,
        branch,
        task,
        title,
    } = entry;
    let status: RunStatus = db
        .query_row("SELECT status FROM runs WHERE id = ?1", [run], |r| r.get(0))
        .map_err(sql)?;
    if status != RunStatus::Open {
        return Err(Error::msg(format!(
            "{branch} a été fermé pendant la mise en file de « {title} » : recommencez"
        )));
    }
    let current: Option<ItemStatus> = db
        .query_row(
            "SELECT status FROM run_items WHERE run_id = ?1 AND task_id = ?2",
            params![run, task],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    match current {
        Some(s) if s.is_pending() => return Ok(()),
        Some(ItemStatus::Integrated) => {
            return Err(Error::msg(format!("« {title} » est déjà intégrée à {branch}")));
        }
        _ => {}
    }
    let position: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM run_items WHERE run_id = ?1",
            [run],
            |r| r.get(0),
        )
        .map_err(sql)?;
    db.execute(
        "INSERT INTO run_items (run_id, task_id, position, status, updated_at) VALUES (?1, ?2, ?3, 'queued', ?4)
         ON CONFLICT (run_id, task_id) DO UPDATE SET position = ?3, status = 'queued', message = NULL, results = NULL",
        params![run, task, position, chrono::Utc::now().timestamp()],
    )
    .map_err(sql)?;
    Ok(())
}

fn next_queued(db: &Connection, run: i64) -> Result<Option<String>> {
    db.query_row(
        "SELECT task_id FROM run_items WHERE run_id = ?1 AND status = 'queued' ORDER BY position LIMIT 1",
        [run],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

/// Attente, par une intégration d'une tâche de graphe, de la sortie de l'intégration précédente
/// du même graphe (arrêt non confirmé) : au-delà, elle est abandonnée (en échec).
const TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

/// Traitement de la file : annulation de la vérification en cours, et arrêt avant la suivante.
#[derive(Default)]
pub struct Worker {
    /// Partagée avec le registre des vérifications pendant les gates d'une tâche de graphe
    /// (voir [`crate::tasks::verify::integration_key`]).
    cancel: Arc<Cancel>,
    stop: AtomicBool,
}

impl Worker {
    fn halt(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cancel.cancel();
    }
    fn halted(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// Traite la file du run ouvert jusqu'à ce qu'elle soit vide (ou arrêtée). `changed` est
/// appelé à chaque changement d'état (l'interface se met à jour).
pub fn process(root: &Path, settings: &Settings, worker: &Worker, changed: &dyn Fn()) -> Result<()> {
    process_with(root, settings, worker, changed, TURN_WAIT)
}

/// Graphe de la tâche (le plus récent qui la porte), s'il y en a un.
fn graph_of(db: &Connection, task_id: &str) -> Result<Option<i64>> {
    db.query_row(
        "SELECT graph_id FROM graph_nodes WHERE task_id = ?1 ORDER BY graph_id DESC LIMIT 1",
        [task_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

/// Inscription sous la clé du graphe, une fois sorties les intégrations précédentes. Inscrite dès
/// l'attente : l'annulation du graphe l'atteint et l'abandonne (`None`), comme le délai écoulé.
fn await_turn(
    key: &str,
    cancel: &Arc<Cancel>,
    timeout: std::time::Duration,
) -> Option<crate::tasks::verify::Registration> {
    let r = crate::tasks::verify::Registration::sharing(key, cancel.clone(), timeout);
    if r.is_none() {
        cancel.finished();
    }
    r
}

/// [`process`] avec un délai d'attente de tour explicite (les tests le raccourcissent).
fn process_with(
    root: &Path,
    settings: &Settings,
    worker: &Worker,
    changed: &dyn Fn(),
    turn_wait: std::time::Duration,
) -> Result<()> {
    loop {
        if worker.halted() {
            return Ok(());
        }
        let db = open_db(root)?;
        // Premier run (de n'importe quel dépôt) qui a une tâche en attente.
        let mut next = None;
        for run in open_runs(&db)? {
            if let Some(task_id) = next_queued(&db, run.id)? {
                next = Some((run, task_id));
                break;
            }
        }
        let Some((run, task_id)) = next else { return Ok(()) };
        // Tâche d'un graphe : l'attente de la sortie de l'intégration précédente du graphe se fait
        // AVANT `run_lock`, pour que les fusions et les nœuds du run ne soient pas bloqués
        // pendant ce temps. Pas de course entre deux intégrations du même run : ce thread est le
        // seul à traiter la file du projet, et l'inscription, obtenue en premier de sa clé, est
        // gardée jusqu'à la fin de l'intégration.
        let graph = graph_of(&db, &task_id)?;
        let mut registration = None;
        if let Some(g) = graph {
            set_item(&db, run.id, &task_id, ItemStatus::Merging, None)?;
            changed();
            let key = crate::tasks::verify::integration_key(root, g);
            match await_turn(&key, &worker.cancel, turn_wait) {
                Some(r) => registration = Some(r),
                None => {
                    set_item(
                        &db,
                        run.id,
                        &task_id,
                        ItemStatus::Failed,
                        Some("intégration abandonnée : une intégration précédente du graphe n'est pas sortie"),
                    )?;
                    changed();
                    continue;
                }
            }
        }
        let lock = run_lock(root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let had_registration = registration.is_some();
        if let Err(e) = process_item(
            root,
            &db,
            (&run, &task_id),
            settings,
            &worker.cancel,
            (graph, registration),
            changed,
        ) {
            set_item(&db, run.id, &task_id, ItemStatus::Failed, Some(&e.to_string()))?;
        }
        if had_registration {
            // Rien (plus) n'est lancé : l'annulation reçue pendant l'attente ne vise pas la suite.
            worker.cancel.finished();
        }
        changed();
    }
}

fn process_item(
    root: &Path,
    db: &Connection,
    (run, task_id): (&RunRow, &str),
    settings: &Settings,
    cancel: &Arc<Cancel>,
    turn: (Option<i64>, Option<crate::tasks::verify::Registration>),
    changed: &dyn Fn(),
) -> Result<()> {
    let (graph, registration) = turn;
    let row = find(db, task_id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(db, root, (&workdir, &sub), &row);
    set_item(db, run.id, task_id, ItemStatus::Merging, None)?;
    changed();
    if !task.exists {
        return Err(Error::msg("worktree de la tâche absent"));
    }

    // Relecture bloquante : il faut une revue approuvée du travail actuel.
    if settings.tasks.review == ReviewMode::Blocking {
        let fresh = task.review.as_ref().is_some_and(|r| r.current && r.approved);
        if !fresh {
            let opts = crate::reviewer::ReviewOptions {
                auto: true,
                repair: false,
            };
            let out = crate::reviewer::review(root, task_id, &opts, settings)?;
            if !out.approved {
                let n = out
                    .review
                    .map(|r| {
                        use crate::reviewer::Severity;
                        r.count(Severity::Blocker) + r.count(Severity::Major)
                    })
                    .unwrap_or(0);
                let msg = format!("relecture : {n} point(s) bloquant(s) ou majeur(s)");
                set_item(db, run.id, task_id, ItemStatus::Blocked, Some(&msg))?;
                return Ok(());
            }
        }
    }

    let task_wt = Path::new(&task.worktree);
    // Graphe : son mode de vérification. Hors graphe : les gates, sans reprise de résultats.
    let mode = graph.map(|g| verify_mode(db, g)).transpose()?;
    // Lue avant le commit, qui change HEAD : le travail est-il celui qui a été vérifié ?
    let verified = (mode == Some(VerifyMode::Each))
        .then(|| crate::tasks::verify::verified(root, task_id))
        .flatten()
        .filter(|v| crate::tasks::fingerprint(task_wt).as_ref() == Some(&v.fingerprint));

    // Travail en cours de la tâche : commité sur sa branche avant la fusion.
    if task.uncommitted > 0 {
        let msg = format!("{} (travail en cours de la tâche)", task.title);
        if let WorkCommit::Unresolved(why) = commit_work(task_wt, &msg)? {
            set_item(db, run.id, task_id, ItemStatus::Blocked, Some(&why))?;
            return Ok(());
        }
    }

    let run_wt = run_worktree(root, &run.repo, run.number);
    let before = git(&run_wt, &["rev-parse", "HEAD"], LOCAL_TIMEOUT)?.trim().to_string();
    // Notée avant la fusion : une fermeture pendant la fusion ramène le run à cette tête.
    db.execute(
        "UPDATE run_items SET base = ?1 WHERE run_id = ?2 AND task_id = ?3",
        params![before, run.id, task_id],
    )
    .map_err(sql)?;
    let msg = format!("Tâche : {}", task.title);
    let live = crate::tasks::live_log(root, &format!("task-{task_id}"));
    gates::live_phase(Some(&live), &format!("integrate:{}", run.branch));
    if let Err(e) = git(&run_wt, &["merge", "--no-ff", "-m", &msg, &task.branch], LOCAL_TIMEOUT) {
        gates::live_mark(
            Some(&live),
            serde_json::json!({ "note": "conflict", "detail": e.to_string() }),
        );
        let _ = git(&run_wt, &["merge", "--abort"], LOCAL_TIMEOUT);
        let _ = git(&run_wt, &["reset", "--hard", &before], LOCAL_TIMEOUT);
        set_item(db, run.id, task_id, ItemStatus::Conflict, Some(&e.to_string()))?;
        return Ok(());
    }

    // Vérification finale : la fusion suffit, sans gate ni place dans la file des vérifications.
    if mode == Some(VerifyMode::Final) {
        return integrated(root, db, run.id, task_id, &run_wt);
    }

    set_item(db, run.id, task_id, ItemStatus::Verifying, None)?;
    changed();
    let dir = crate::tasks::repo_dir(root, &run.repo);
    let config = gates::load(&dir)?;
    let cwd = run_cwd(&run_wt, &sub);
    let vars = WorktreeVars::run(&cwd, run.number, &dir);
    // Tâche d'un graphe : ses gates d'intégration portent la clé du graphe et sont inscrites au
    // registre (inscription prise par l'appelant, avant `run_lock`) ; l'annulation du graphe les
    // annule et les attend, la pause le signale.
    let key = graph.map(|g| crate::tasks::verify::integration_key(root, g));
    // Arbre vérifié noté pour la fusion du run. Sans incidence sur la tâche : au pire, la fusion
    // demandera une vérification.
    let merged = verified::Snapshot::take(run.id, &run_wt);
    // Vrai si l'arbre du run est noté comme vérifié. Sinon (gate qui modifie un fichier suivi, par
    // exemple), les résultats ne valent pas pour l'arbre fusionné : ils ne sont pas gardés, pour que
    // le repli de la fusion ne les prenne pas.
    let note_verified = |results: &[GateResult]| -> bool {
        match merged.and_then(|m| m.prove(db, &config.gates, results)) {
            Ok(None) => true,
            Ok(Some(why)) => {
                eprintln!("[ideuh] {} : arbre vérifié non noté : {why}", run.branch);
                false
            }
            Err(e) => {
                eprintln!("[ideuh] {} : arbre vérifié non noté : {e}", run.branch);
                false
            }
        }
    };
    if let Some(results) = verified.and_then(|v| reused_results(v, &config.gates, task_wt, &run_wt)) {
        let kept = note_verified(&results)
            .then(|| serde_json::to_string(&results))
            .transpose()?;
        db.execute(
            "UPDATE run_items SET results = ?1 WHERE run_id = ?2 AND task_id = ?3",
            params![kept, run.id, task_id],
        )
        .map_err(sql)?;
        return integrated(root, db, run.id, task_id, &run_wt);
    }
    let results = crate::tasks::ensure_prepared(&dir, &run_wt, &cwd, &vars, &settings.tasks).and_then(|_| {
        // Annulée (file arrêtée, graphe annulé) pendant l'attente d'une place : elle renonce.
        let slot = cancel.wait(|give_up| {
            crate::tasks::SLOTS.acquire_unless(
                settings.tasks.test_slots(),
                crate::gates::Owner {
                    task: Some(task_id.to_string()),
                    graph,
                    key: key.clone(),
                    ..crate::gates::Owner::what("intégration du run")
                },
                || {
                    gates::stop_unowned_scopes();
                },
                |holders| {
                    gates::live_mark(
                        Some(&live),
                        serde_json::json!({ "note": "waiting", "resource": holders }),
                    );
                },
                give_up,
            )
        });
        let Some(_slot) = slot else {
            cancel.finished();
            return Err(Error::msg("intégration annulée pendant l'attente d'une place"));
        };
        let _registration = registration;
        crate::tasks::baseline::run_gates(
            root,
            &cwd,
            &config.gates,
            &vars,
            &settings.tasks,
            cancel,
            &run.base_sha,
            Some(&live),
            |_| {},
        )
    });
    let results = match results {
        Ok(r) => r,
        Err(e) => {
            let _ = git(&run_wt, &["reset", "--hard", &before], LOCAL_TIMEOUT);
            return Err(e);
        }
    };
    if !results.iter().all(|r| r.passed) {
        db.execute(
            "UPDATE run_items SET results = ?1 WHERE run_id = ?2 AND task_id = ?3",
            params![serde_json::to_string(&results)?, run.id, task_id],
        )
        .map_err(sql)?;
        let _ = git(&run_wt, &["reset", "--hard", &before], LOCAL_TIMEOUT);
        let msg = format!("gates en échec après fusion : {}", gates::failed_summary(&results));
        set_item(db, run.id, task_id, ItemStatus::Failed, Some(&msg))?;
        return Ok(());
    }
    let kept = note_verified(&results)
        .then(|| serde_json::to_string(&results))
        .transpose()?;
    db.execute(
        "UPDATE run_items SET results = ?1 WHERE run_id = ?2 AND task_id = ?3",
        params![kept, run.id, task_id],
    )
    .map_err(sql)?;
    integrated(root, db, run.id, task_id, &run_wt)
}

/// La fusion est gardée : la tâche est intégrée à la tête du run.
fn integrated(root: &Path, db: &Connection, run: i64, task_id: &str, run_wt: &Path) -> Result<()> {
    let sha = git(run_wt, &["rev-parse", "HEAD"], LOCAL_TIMEOUT)?.trim().to_string();
    db.execute(
        "UPDATE run_items SET status = 'integrated', message = NULL, sha = ?1, updated_at = ?2 WHERE run_id = ?3 AND task_id = ?4",
        params![sha, chrono::Utc::now().timestamp(), run, task_id],
    )
    .map_err(sql)?;
    // Tâche d'un graphe : son nœud n'est pas encore terminé, l'ordonnanceur s'en chargera.
    crate::tasks::lifecycle::release_builds(root, task_id);
    Ok(())
}

fn verify_mode(db: &Connection, graph: i64) -> Result<VerifyMode> {
    let config: Option<String> = db
        .query_row("SELECT config FROM graphs WHERE id = ?1", [graph], |r| r.get(0))
        .optional()
        .map_err(sql)?;
    Ok(config
        .and_then(|c| serde_json::from_str::<GraphConfig>(&c).ok())
        .map_or(VerifyMode::Each, |c| c.verify))
}

/// Résultats de la tâche repris pour le run : seulement si l'arbre fusionné est exactement celui
/// qu'elle a vérifié, avec les mêmes gates. `None` au moindre doute : on relance.
fn reused_results(
    verified: crate::tasks::verify::Verified,
    gates: &[gates::Gate],
    task_wt: &Path,
    run_wt: &Path,
) -> Option<Vec<GateResult>> {
    // Aucun fichier modifié ni non suivi, d'un côté comme de l'autre.
    let clean = |wt: &Path| git(wt, &["status", "--porcelain"], LOCAL_TIMEOUT).is_ok_and(|s| s.trim().is_empty());
    let tree = |wt: &Path| git(wt, &["rev-parse", "HEAD^{tree}"], LOCAL_TIMEOUT).ok();
    let merged = tree(run_wt)?;
    if verified.gates != gates || !clean(task_wt) || !clean(run_wt) || tree(task_wt)? != merged {
        return None;
    }
    gates
        .iter()
        .filter(|g| g.enabled)
        .map(|g| {
            let mut r = verified.results.iter().find(|r| r.name == g.name && r.passed)?.clone();
            r.note = Some("repris de la vérification de la tâche (arbre identique)".into());
            Some(r)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Traitement en tâche de fond
// ---------------------------------------------------------------------------

/// Projets dont la file est en cours de traitement.
static WORKERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Worker>>>> = LazyLock::new(Default::default);

pub(crate) fn is_processing(root: &Path) -> bool {
    WORKERS.lock().unwrap().contains_key(root)
}

/// Projets dont la file d'intégration est en cours de traitement.
pub(crate) fn processing_roots() -> Vec<PathBuf> {
    WORKERS.lock().unwrap().keys().cloned().collect()
}

/// Fusions de run en cours, par projet (plusieurs dépôts possibles).
static MERGING: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

/// Fusion d'un run en cours tant que le garde vit : la fermeture d'IDEuh est refusée
/// (voir `orchestrator::activity`).
pub(crate) struct Merging(PathBuf);

impl Merging {
    pub(crate) fn start(root: &Path) -> Self {
        *MERGING.lock().unwrap().entry(root.to_path_buf()).or_default() += 1;
        Self(root.to_path_buf())
    }
}

impl Drop for Merging {
    fn drop(&mut self) {
        let mut merging = MERGING.lock().unwrap();
        if let Some(count) = merging.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                merging.remove(&self.0);
            }
        }
    }
}

/// Projets dont un run est en cours de fusion.
pub(crate) fn merging_roots() -> Vec<PathBuf> {
    MERGING.lock().unwrap().keys().cloned().collect()
}

fn has_queued(root: &Path) -> bool {
    open_db(root)
        .and_then(|db| {
            for run in open_runs(&db)? {
                if next_queued(&db, run.id)?.is_some() {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .unwrap_or(false)
}

/// Lance le traitement de la file s'il ne tourne pas déjà. Le thread ne s'arrête qu'après
/// avoir vérifié, sous le verrou, qu'aucune tâche n'a été ajoutée entre-temps.
pub fn spawn_worker(core: Core, root: PathBuf, settings: Settings) {
    // La file d'un projet piloté par une autre instance est traitée par elle.
    // Retenu jusqu'à l'enregistrement de la file : pas de libération entre les deux.
    let Ok(_lease) = crate::lease::ensure(&root) else {
        return;
    };
    let worker = {
        let mut workers = WORKERS.lock().unwrap();
        if workers.contains_key(&root) {
            return;
        }
        let worker = Arc::new(Worker::default());
        workers.insert(root.clone(), worker.clone());
        worker
    };
    std::thread::spawn(move || {
        // Un verrou passager de la base ne met pas une intégration (donc son nœud) en échec.
        let _patient = crate::tasks::patient();
        let changed = || {
            crate::tabs::emit_project(&core, &root, ProjectEvent::TasksQueue);
        };
        loop {
            if let Err(e) = process(&root, &settings, &worker, &changed) {
                eprintln!("[ideuh] file d'intégration : {e}");
            }
            let mut workers = WORKERS.lock().unwrap();
            if has_queued(&root) && !worker.halted() {
                continue;
            }
            workers.remove(&root);
            break;
        }
        changed();
    });
}

pub async fn task_enqueue(core: &Core, root: &str, id: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    let settings = core.settings.get();
    let r = root.clone();
    blocking(move || enqueue(&r, &id)).await?;
    spawn_worker(core.clone(), root, settings);
    crate::tabs::emit_project(core, &target, ProjectEvent::TasksQueue);
    Ok(())
}

/// Relance le traitement de la file (après un redémarrage, ou une annulation).
pub async fn run_resume(core: &Core, root: &str) -> Result<()> {
    let root = guard::check(core, root)?;
    let _lease = crate::lease::ensure(&root)?;
    spawn_worker(core.clone(), root, core.settings.get());
    Ok(())
}

/// Arrête la vérification en cours ; les tâches suivantes restent en file.
pub fn run_cancel(core: &Core, root: &str) -> Result<()> {
    let root = guard::check(core, root)?;
    let _lease = crate::lease::ensure(&root)?;
    if let Some(worker) = WORKERS.lock().unwrap().get(&root) {
        worker.halt();
    }
    verified::cancel_all(&root);
    Ok(())
}

pub async fn task_dequeue(core: &Core, root: &str, id: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    blocking(move || {
        let _lease = crate::lease::ensure(&root)?;
        let db = open_db(&root)?;
        let row = find(&db, &id)?;
        if let Some(run) = open_run(&db, &row.repo)? {
            db.execute(
                "DELETE FROM run_items WHERE run_id = ?1 AND task_id = ?2 AND status NOT IN ('merging', 'verifying', 'integrated')",
                params![run.id, id],
            )
            .map_err(sql)?;
        }
        Ok(())
    })
    .await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::TasksQueue);
    Ok(())
}

// ---------------------------------------------------------------------------
// État, relecture finale et fusion du run
// ---------------------------------------------------------------------------

/// Le contenu du run est-il déjà dans sa branche cible ? Vrai aussi après une fusion faite hors
/// d'IDEuh par squash ou rebase (les commits diffèrent) : fusionner le run dans la cible n'y
/// changerait plus rien. Résultat gardé par paire de commits (la question revient à chaque
/// rafraîchissement).
fn merged_outside(workdir: &Path, run: &RunRow) -> bool {
    static SEEN: LazyLock<Mutex<HashMap<(git2::Oid, git2::Oid), bool>>> = LazyLock::new(Default::default);
    let check = || -> std::result::Result<bool, git2::Error> {
        let repo = Repository::open(workdir)?;
        let head = |b: &str| repo.find_branch(b, git2::BranchType::Local)?.get().peel_to_commit();
        let (ours, theirs) = (head(&run.target)?, head(&run.branch)?);
        // Run sans rien de neuf depuis sa base : rien à constater.
        if theirs.id().to_string() == run.base_sha {
            return Ok(false);
        }
        let key = (ours.id(), theirs.id());
        if let Some(&known) = SEEN.lock().unwrap().get(&key) {
            return Ok(known);
        }
        let merged = ours.id() == theirs.id() || repo.graph_descendant_of(ours.id(), theirs.id())? || {
            let mut index = repo.merge_commits(&ours, &theirs, None)?;
            !index.has_conflicts() && index.write_tree_to(&repo)? == ours.tree_id()
        };
        SEEN.lock().unwrap().insert(key, merged);
        Ok(merged)
    };
    check().unwrap_or(false)
}

/// Tête du run d'avant la fusion interrompue. `base` : celle notée avant la fusion. Sans elle (run
/// ouvert par une version qui ne la notait pas), le premier parent de HEAD si HEAD est la fusion de
/// la tâche (`task_branch`) ; sinon HEAD lui-même, la fusion n'ayant pas été validée.
fn pre_merge_head(worktree: &Path, base: Option<&str>, task_branch: Option<&str>) -> String {
    if let Some(base) = base {
        return base.to_string();
    }
    let rev = |spec: &str| {
        git(worktree, &["rev-parse", "--verify", "-q", spec], LOCAL_TIMEOUT)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let head = rev("HEAD").unwrap_or_default();
    let merged = match (task_branch, rev("HEAD^2")) {
        (Some(branch), Some(second)) => rev(branch).as_deref() == Some(second.as_str()),
        _ => false,
    };
    if merged { rev("HEAD^1").unwrap_or(head) } else { head }
}

/// Run ouvert du dépôt `repo`.
pub fn run_info(root: &Path, repo: &str) -> Result<Option<RunInfo>> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(None);
    }
    let db = open_db(root)?;
    let Some(run) = open_run(&db, repo)? else {
        return Ok(None);
    };
    let (workdir, sub) = repo_paths(root, repo)?;
    let processing = is_processing(root);
    // Sans le bail, lecture seule : le run et son worktree sont menés par une autre instance.
    let lease = crate::lease::pin(root);
    let owner = lease.is_some();
    // Fusionné à la main (git en ligne de commande, autre outil) : le run est clos comme tel.
    // Pas pendant une fermeture en cours (fusion par IDEuh comprise) : elle s'en charge.
    if owner && !processing {
        let lock = close_lock(root);
        if let Ok(_closing) = lock.try_lock() {
            // Relu sous le verrou : le run a pu être fermé depuis la première lecture.
            if open_run(&db, repo)?.is_none_or(|r| r.id != run.id) {
                return Ok(None);
            }
            if merged_outside(&workdir, &run) {
                if let Err(e) = close_run(root, &db, &workdir, &run, RunStatus::Merged) {
                    eprintln!("[ideuh] fermeture de {} : {e}", run.branch);
                }
                return Ok(None);
            }
        }
    }
    let worktree = run_worktree(root, repo, run.number);
    // Traitement interrompu (IDEuh fermé en pleine fusion) : état intégré restauré.
    if owner && !processing {
        // Une seule intégration à la fois : la première tâche en vol est celle de la fusion.
        let stale: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT task_id, base FROM run_items WHERE run_id = ?1 AND status IN ('merging', 'verifying')
                 ORDER BY position LIMIT 1",
                [run.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        if let Some((task_id, base)) = stale.filter(|_| worktree.is_dir()) {
            let branch = find(&db, &task_id)
                .ok()
                .map(|row| info(&db, root, (&workdir, &sub), &row).branch);
            let _ = git(&worktree, &["merge", "--abort"], LOCAL_TIMEOUT);
            let head = pre_merge_head(&worktree, base.as_deref(), branch.as_deref());
            let _ = git(&worktree, &["reset", "--hard", &head], LOCAL_TIMEOUT);
            db.execute(
                "UPDATE run_items SET status = 'failed', message = 'interrompu (IDEuh fermé pendant l''intégration)' WHERE run_id = ?1 AND status IN ('merging', 'verifying')",
                [run.id],
            )
            .map_err(sql)?;
        }
    }
    let mut stmt = db
        .prepare(
            "SELECT i.task_id, t.title, i.status, i.message, i.results, i.sha FROM run_items i
             JOIN tasks t ON t.id = i.task_id WHERE i.run_id = ?1 ORDER BY i.position",
        )
        .map_err(sql)?;
    let items = stmt
        .query_map([run.id], |r| {
            Ok(RunItem {
                task_id: r.get(0)?,
                title: r.get(1)?,
                status: r.get(2)?,
                message: r.get(3)?,
                results: r
                    .get::<_, Option<String>>(4)?
                    .and_then(|j| serde_json::from_str(&j).ok()),
                sha: r.get(5)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    Ok(Some(RunInfo {
        repo: run.repo,
        number: run.number,
        branch: run.branch,
        target: run.target,
        cwd: run_cwd(&worktree, &sub).slash(),
        worktree: worktree.slash(),
        base_sha: run.base_sha,
        created_at: run.created_at,
        items,
        processing,
    }))
}

/// Runs ouverts de tous les dépôts du projet.
pub fn run_infos(root: &Path) -> Result<Vec<RunInfo>> {
    if !root.join(crate::tasks::STATE_DIR).join("ideuh.db").exists() {
        return Ok(Vec::new());
    }
    let repos: Vec<String> = open_runs(&open_db(root)?)?.into_iter().map(|r| r.repo).collect();
    let mut out = Vec::new();
    for repo in repos {
        // Un dépôt disparu (dossier déplacé) ne masque pas les runs des autres.
        if let Ok(Some(info)) = run_info(root, &repo) {
            out.push(info);
        }
    }
    Ok(out)
}

pub async fn run_list(core: &Core, root: &str) -> Result<Vec<RunInfo>> {
    let root = guard::check(core, root)?;
    blocking(move || run_infos(&root)).await
}

/// Fichiers modifiés par le run depuis sa base (diff global de la relecture finale).
pub async fn run_files(core: &Core, root: &str, repo: Option<String>) -> Result<Vec<CommitFile>> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let repo = repo.unwrap_or_default();
        let db = open_db(&root)?;
        let run = open_run(&db, &repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
        crate::tasks::changed_files(&run_worktree(&root, &repo, run.number), &run.base_sha)
    })
    .await
}

/// Fin d'une fusion du run dans la branche de l'utilisateur.
#[derive(Debug, PartialEq)]
pub enum MergeOutcome {
    Merged {
        summary: String,
        /// Suites à connaître après la fusion (graphes en pause dont les nœuds démarrés
        /// devront intégrer la nouvelle base).
        notes: Vec<String>,
    },
    /// Fichiers modifiés (ou non suivis) chez l'utilisateur que le run modifie aussi : Git
    /// refuserait de les écraser. Rien n'est fait ; à mettre de côté d'abord.
    LocalChanges { files: Vec<String> },
    /// Fusionné, mais les modifications remises après coup sont en conflit avec le run :
    /// à résoudre (elles restent aussi dans la remise, par sécurité).
    Conflicts {
        summary: String,
        files: Vec<String>,
        notes: Vec<String>,
    },
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Fichiers modifiés chez l'utilisateur (suivis, puis non suivis) que `branch` modifie aussi
/// depuis leur base commune.
pub(crate) fn local_overlap(workdir: &Path, branch: &str) -> Result<(Vec<String>, Vec<String>)> {
    let incoming = lines(&git(
        workdir,
        &["diff", "--name-only", "--no-renames", &format!("HEAD...{branch}")],
        LOCAL_TIMEOUT,
    )?);
    let modified = lines(&git(
        workdir,
        &["diff", "--name-only", "--no-renames", "HEAD"],
        LOCAL_TIMEOUT,
    )?);
    let untracked = lines(&git(
        workdir,
        &["ls-files", "--others", "--exclude-standard"],
        LOCAL_TIMEOUT,
    )?);
    let keep = |list: Vec<String>| -> Vec<String> { list.into_iter().filter(|f| incoming.contains(f)).collect() };
    Ok((keep(modified), keep(untracked)))
}

/// Fusionne `branch` (sans avance rapide). Les fichiers locaux qui gêneraient sont refusés,
/// ou, avec `stash`, mis de côté (eux seuls), puis remis après la fusion.
pub(crate) fn merge_branch(workdir: &Path, branch: &str, msg: &str, stash: bool) -> Result<MergeOutcome> {
    let (modified, untracked) = local_overlap(workdir, branch)?;
    let blocking: Vec<String> = modified.iter().chain(&untracked).cloned().collect();
    if !blocking.is_empty() && !stash {
        return Ok(MergeOutcome::LocalChanges { files: blocking });
    }
    let stashed = !blocking.is_empty();
    if stashed {
        let mut args = vec!["stash", "push"];
        if !untracked.is_empty() {
            args.push("--include-untracked");
        }
        let label = format!("IDEuh : avant la fusion de {branch}");
        args.extend(["-m", &label, "--"]);
        args.extend(blocking.iter().map(String::as_str));
        git(workdir, &args, LOCAL_TIMEOUT)?;
    }
    if let Err(e) = git(workdir, &["merge", "--no-ff", "-m", msg, branch], LOCAL_TIMEOUT) {
        let _ = git(workdir, &["merge", "--abort"], LOCAL_TIMEOUT);
        if stashed {
            let _ = git(workdir, &["stash", "pop"], LOCAL_TIMEOUT);
        }
        return Err(e);
    }
    let summary = git(workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT)?
        .trim()
        .to_string();
    if !stashed {
        return Ok(MergeOutcome::Merged {
            summary,
            notes: Vec::new(),
        });
    }
    let mut pop = crate::git_cli::git_cmd(workdir);
    pop.args(["stash", "pop"]);
    let out = crate::process::Run::new("git stash pop", LOCAL_TIMEOUT).finish(pop)?;
    if out.success {
        return Ok(MergeOutcome::Merged {
            summary,
            notes: Vec::new(),
        });
    }
    let files = lines(&git(
        workdir,
        &["diff", "--name-only", "--diff-filter=U"],
        LOCAL_TIMEOUT,
    )?);
    if files.is_empty() {
        return Err(Error::msg(format!(
            "fusion faite, mais vos modifications n'ont pas pu être remises (elles sont dans la remise) : {}",
            out.stderr.trim()
        )));
    }
    Ok(MergeOutcome::Conflicts {
        summary,
        files,
        notes: Vec::new(),
    })
}

/// Graphes du projet qui retiennent la fusion du run du dépôt `repo` : `busy` travaillent
/// encore dessus (graphe `running` avec un nœud actif sur le dépôt), `paused` sont en pause avec
/// des nœuds du dépôt déjà démarrés. Chaque entrée : numéro et titre du graphe.
struct GraphHits {
    busy: Vec<(i64, String)>,
    paused: Vec<(i64, String)>,
}

/// Spec d'un nœud, réduite au dépôt où il travaille.
#[derive(serde::Deserialize)]
struct NodeSpec {
    #[serde(default)]
    repo: String,
}

fn graph_hits(db: &Connection, repo: &str) -> Result<GraphHits> {
    use crate::orchestrator::{GraphStatus, NodeState};
    // Graphe, titre, statut, spec du nœud, état du nœud, nœud lancé.
    type Row = (i64, String, GraphStatus, Option<String>, Option<NodeState>, bool);
    let rows: Vec<Row> = db
        .prepare(
            "SELECT g.id, g.title, g.status, n.spec, n.state, n.task_id IS NOT NULL
             FROM graphs g LEFT JOIN graph_nodes n ON n.graph_id = g.id
             WHERE g.status != 'deleted' ORDER BY g.id, n.position",
        )
        .and_then(|mut s| {
            s.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(sql)?;
    let mut hits = GraphHits {
        busy: Vec::new(),
        paused: Vec::new(),
    };
    for (id, title, status, spec, state, started) in rows {
        let on_repo = spec
            .and_then(|s| serde_json::from_str::<NodeSpec>(&s).ok())
            .is_some_and(|s| s.repo == repo);
        // Seul un graphe en cours retient la fusion, par ses nœuds actifs sur le dépôt : la pause
        // arrête agents et vérifications tout de suite, même si un nœud est resté « actif ».
        if status == GraphStatus::Running && on_repo && state.is_some_and(NodeState::is_active) {
            if !hits.busy.iter().any(|(b, _)| *b == id) {
                hits.busy.push((id, title.clone()));
            }
        } else if status == GraphStatus::Paused
            && on_repo
            && started
            && state.is_some_and(|s| !s.is_done())
            && !hits.paused.iter().any(|(p, _)| *p == id)
        {
            hits.paused.push((id, title));
        }
    }
    Ok(hits)
}

/// Raison du refus de fusionner le run du dépôt `repo` (`None` : rien ne la retient). Un
/// graphe qui travaille encore dessus doit finir, ou être mis en pause ; l'arbre du run doit avoir
/// passé toutes les gates activées.
pub fn merge_blocker(root: &Path, repo: &str) -> Result<Option<String>> {
    let db = open_db(root)?;
    if let Some(reason) = blocker_in(&db, repo)? {
        return Ok(Some(reason));
    }
    let Some(run) = open_run(&db, repo)? else {
        return Ok(None);
    };
    let integrated: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM run_items WHERE run_id = ?1 AND status = 'integrated')",
            [run.id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    // Run vide, ou dont le worktree a disparu : la fusion le dira elle-même.
    if !integrated || !run_worktree(root, repo, run.number).is_dir() {
        return Ok(None);
    }
    verified::unverified(root, &db, &run)
}

fn blocker_in(db: &Connection, repo: &str) -> Result<Option<String>> {
    let hits = graph_hits(db, repo)?;
    if hits.busy.is_empty() {
        return Ok(None);
    }
    let list = |graphs: &[(i64, String)]| {
        graphs
            .iter()
            .map(|(id, title)| format!("#{id} « {title} »"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let many = hits.busy.len() > 1;
    let (what, verb, end, pause) = if many {
        ("les graphes", "travaillent", "qu'ils se terminent", "mets-les en pause")
    } else {
        ("le graphe", "travaille", "qu'il se termine", "mets-le en pause")
    };
    Ok(Some(format!(
        "fusion refusée : {what} {} {verb} encore sur ce dépôt. Attends {end}, ou {pause} : un graphe en pause n'empêche pas la fusion, mais ses nœuds démarrés devront intégrer la nouvelle base.",
        list(&hits.busy)
    )))
}

/// Suites à signaler après une fusion : les graphes en pause dont des nœuds du dépôt ont
/// démarré devront intégrer la nouvelle base.
fn paused_notes(db: &Connection, repo: &str) -> Result<Vec<String>> {
    Ok(graph_hits(db, repo)?
        .paused
        .iter()
        .map(|(id, title)| {
            format!("Graphe #{id} « {title} » en pause : ses nœuds démarrés devront intégrer la nouvelle base.")
        })
        .collect())
}

/// Fusionne le run dans la branche de l'utilisateur, puis le ferme ; `cleanup` supprime les
/// tâches intégrées (worktree et branche) ; `stash` met de côté les fichiers locaux qui
/// gêneraient (voir `merge_branch`). Refusée tant qu'un graphe travaille encore sur le dépôt, ou
/// que l'arbre du run n'est pas vérifié (voir `merge_blocker`).
pub fn merge_run(root: &Path, repo_id: &str, cleanup: bool, stash: bool) -> Result<MergeOutcome> {
    let _lease = crate::lease::ensure(root)?;
    let (workdir, _) = repo_paths(root, repo_id)?;
    let db = open_db(root)?;
    // Tenu de la fusion au nettoyage : `run_info` ne clôt pas le run dans notre dos.
    let lock = close_lock(root);
    let _closing = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let run = open_run(&db, repo_id)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    if let Some(reason) = blocker_in(&db, repo_id)? {
        return Err(Error::msg(reason));
    }
    if is_processing(root) {
        return Err(Error::msg("la file d'intégration est encore en cours"));
    }
    verified::refuse_verifying(root, repo_id)?;
    let integrated: Vec<(String, String)> = db
        .prepare(
            "SELECT i.task_id, t.title FROM run_items i JOIN tasks t ON t.id = i.task_id
             WHERE i.run_id = ?1 AND i.status = 'integrated' ORDER BY i.position",
        )
        .and_then(|mut s| {
            s.query_map([run.id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(sql)?;
    if integrated.is_empty() {
        return Err(Error::msg("aucune tâche intégrée dans ce run"));
    }
    if let Some(reason) = verified::unverified(root, &db, &run)? {
        return Err(Error::msg(reason));
    }
    let repo = Repository::open(&workdir)?;
    let current = repo
        .head()
        .ok()
        .filter(|h| h.is_branch())
        .and_then(|h| h.shorthand().ok().map(String::from));
    if current.as_deref() != Some(run.target.as_str()) {
        return Err(Error::msg(format!(
            "le run se fusionne dans {} : basculez d'abord sur cette branche",
            run.target
        )));
    }
    drop(repo);
    let titles: Vec<&str> = integrated.iter().map(|(_, t)| t.as_str()).collect();
    let msg = format!("Run {} : {}", run.number, titles.join(", "));
    let mut outcome = merge_branch(&workdir, &run.branch, &msg, stash)?;
    if matches!(outcome, MergeOutcome::LocalChanges { .. }) {
        return Ok(outcome);
    }
    // La fusion est faite : la suite n'est que du ménage, ses erreurs deviennent des notes.
    if let MergeOutcome::Merged { notes, .. } | MergeOutcome::Conflicts { notes, .. } = &mut outcome {
        match paused_notes(&db, repo_id) {
            Ok(paused) => notes.extend(paused),
            Err(e) => notes.push(format!("Graphes en pause non relus : {e}")),
        }
        if let Err(e) = close_run(root, &db, &workdir, &run, RunStatus::Merged) {
            notes.push(format!("Ménage de {} incomplet : {e}", run.branch));
        }
        if cleanup {
            for (id, title) in &integrated {
                // Une tâche qui a avancé depuis son intégration est gardée.
                if let Err(e) = crate::tasks::remove(root, id, false) {
                    notes.push(format!("Tâche « {title} » gardée : {e}"));
                }
            }
        }
    }
    Ok(outcome)
}

/// Ferme le run, à appeler sous [`close_lock`]. Sans effet si le worktree ou la branche a déjà
/// disparu. Un run fusionné est noté comme tel même si son worktree résiste (erreur rendue).
fn close_run(root: &Path, db: &Connection, workdir: &Path, run: &RunRow, status: RunStatus) -> Result<()> {
    let removed = remove_run_worktree(root, workdir, &run_worktree(root, &run.repo, run.number));
    if removed.is_err() && status != RunStatus::Merged {
        return removed;
    }
    let _ = git(workdir, &["worktree", "prune"], LOCAL_TIMEOUT);
    let _ = git(workdir, &["branch", "-D", &run.branch], LOCAL_TIMEOUT);
    db.execute(
        "UPDATE runs SET status = ?1, closed_at = ?2 WHERE id = ?3 AND status = 'open'",
        params![status, chrono::Utc::now().timestamp(), run.id],
    )
    .map_err(sql)?;
    removed
}

fn remove_run_worktree(root: &Path, workdir: &Path, wt: &Path) -> Result<()> {
    if !wt.exists() {
        return Ok(());
    }
    crate::tasks::lifecycle::clear_targets(root, wt);
    let removed = git(
        workdir,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
        LOCAL_TIMEOUT,
    );
    match removed {
        Err(e) if wt.join(".git").exists() => Err(e),
        // Restes d'un worktree que Git ne connaît plus.
        Err(_) if wt.exists() => Ok(std::fs::remove_dir_all(wt)?),
        _ => Ok(()),
    }
}

/// Raison qui retient la fusion du run du dépôt `repo` (`null` : aucune). Sert à griser le
/// bouton de fusion avant le clic.
pub async fn run_merge_blocker(core: &Core, root: &str, repo: Option<String>) -> Result<Option<String>> {
    let root = guard::check(core, root)?;
    blocking(move || merge_blocker(&root, &repo.unwrap_or_default())).await
}

/// Étape de la fusion d'un run, annoncée à l'interface.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "step", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MergeStep {
    /// La fusion commence : ce qui montre le worktree du run, et ces tâches (supprimées avec lui),
    /// est à fermer.
    Started {
        worktree: String,
        tasks: Vec<String>,
    },
    /// Fusionné ; message pour l'utilisateur.
    Merged {
        message: String,
    },
    /// Fusionné, mais des modifications locales sont en conflit avec le run.
    Conflicts {
        message: String,
    },
    /// L'utilisateur a renoncé (modifications locales à mettre de côté).
    Declined,
    Failed {
        message: String,
    },
}

/// Fusion demandée par l'utilisateur ; vrai si elle est faite. Un échec est annoncé
/// ([`MergeStep::Failed`]), comme le résultat.
pub async fn run_merge(core: &Core, root: &str, repo: Option<String>, cleanup: bool) -> Result<bool> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || {
        let deadline = Instant::now() + ASK_TIMEOUT;
        let out = merge_for_user(&core, &root, &repo.unwrap_or_default(), cleanup, deadline);
        Ok(matches!(out, Ok(Some(_))))
    })
    .await
}

/// Fusionne le run du dépôt `repo` pour l'utilisateur, à sa demande ou à celle de Claude (MCP) : des
/// modifications locales qui gêneraient sont mises de côté s'il l'accepte avant `deadline`. Rend le
/// message du résultat, `None` s'il a renoncé. Les étapes sont annoncées. Bloquant.
pub(crate) fn merge_for_user(
    core: &Core,
    root: &Path,
    repo: &str,
    cleanup: bool,
    deadline: Instant,
) -> Result<Option<String>> {
    let _merging = Merging::start(root);
    let emit = |step| crate::tabs::emit_project(core, root, ProjectEvent::RunMerge(step));
    let merge = || -> Result<MergeOutcome> {
        let run = run_info(root, repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
        let integrated = run.items.into_iter().filter(|i| i.status == ItemStatus::Integrated);
        emit(MergeStep::Started {
            worktree: run.worktree,
            tasks: integrated.filter(|_| cleanup).map(|i| i.task_id).collect(),
        });
        let outcome = merge_run(root, repo, cleanup, false)?;
        let MergeOutcome::LocalChanges { files } = &outcome else {
            return Ok(outcome);
        };
        let question = Question::LocalChanges { files: files.clone() };
        match ask(core, root, &question, deadline)? {
            Answer::Refused => Ok(outcome),
            Answer::Accepted | Answer::Auto => merge_run(root, repo, cleanup, true),
        }
    };
    let result = merge();
    let message = result.as_ref().ok().and_then(|o| merge_message(core, o));
    emit(match (&result, &message) {
        (Err(e), _) => MergeStep::Failed { message: e.to_string() },
        (Ok(_), None) => MergeStep::Declined,
        (Ok(MergeOutcome::Conflicts { .. }), Some(m)) => MergeStep::Conflicts { message: m.clone() },
        (Ok(_), Some(m)) => MergeStep::Merged { message: m.clone() },
    });
    // Run fusionné : bon moment pour remettre le dossier de build partagé sous sa limite.
    let (shared, tasks) = (root.to_path_buf(), core.settings.get().tasks);
    std::thread::spawn(move || crate::tasks::storage::trim_shared_target(&shared, &tasks));
    crate::tabs::emit_project(core, root, ProjectEvent::TasksQueue);
    result.map(|_| message)
}

/// Résultat d'une fusion, dans la langue de l'interface ; `None` si rien n'est fusionné.
fn merge_message(core: &Core, outcome: &MergeOutcome) -> Option<String> {
    let french = crate::tasks::auto::french(core);
    let (head, notes) = match outcome {
        MergeOutcome::LocalChanges { .. } => return None,
        MergeOutcome::Merged { summary, notes } if french => (format!("Run fusionné : {summary}"), notes),
        MergeOutcome::Merged { summary, notes } => (format!("Run merged: {summary}"), notes),
        MergeOutcome::Conflicts { summary, files, notes } => {
            let files = files.join(", ");
            let head = if french {
                format!(
                    "Run fusionné ({summary}), mais vos modifications locales sont en conflit avec lui : {files}. \
                     Résolvez-les dans Modifications ; votre version reste aussi dans la remise (git stash) tant que \
                     vous ne l'avez pas supprimée."
                )
            } else {
                format!(
                    "Run merged ({summary}), but your local changes conflict with it: {files}. Resolve them in \
                     Changes; your version also stays in the stash until you drop it."
                )
            };
            (head, notes)
        }
    };
    let parts: Vec<&str> = std::iter::once(&head).chain(notes).map(String::as_str).collect();
    Some(parts.join(" "))
}

/// Le run a été fusionné hors d'IDEuh sans que ce soit détectable (la cible a changé depuis
/// sur les mêmes lignes) : il est clos comme fusionné, sans rien fusionner.
pub async fn run_mark_merged(core: &Core, root: &str, repo: Option<String>) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    blocking(move || {
        let _lease = crate::lease::ensure(&root)?;
        if is_processing(&root) {
            return Err(Error::msg("la file d'intégration est encore en cours"));
        }
        let repo = repo.unwrap_or_default();
        verified::refuse_verifying(&root, &repo)?;
        let (workdir, _) = repo_paths(&root, &repo)?;
        let db = open_db(&root)?;
        let lock = close_lock(&root);
        let _closing = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let run = open_run(&db, &repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
        close_run(&root, &db, &workdir, &run, RunStatus::Merged)
    })
    .await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::TasksQueue);
    Ok(())
}

/// Abandonne le run du dépôt `repo` : sa branche et son worktree sont supprimés, les tâches
/// restent intactes. La file s'arrête (elle reprend pour les autres dépôts à la prochaine mise
/// en file ou reprise).
pub fn abandon(root: &Path, repo: &str) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    if let Some(worker) = WORKERS.lock().unwrap().get(root) {
        worker.halt();
    }
    if is_processing(root) {
        return Err(Error::msg("la file d'intégration s'arrête : réessayez dans un instant"));
    }
    verified::stop(root, repo)?;
    let (workdir, _) = repo_paths(root, repo)?;
    let db = open_db(root)?;
    let lock = close_lock(root);
    let _closing = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let run = open_run(&db, repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    close_run(root, &db, &workdir, &run, RunStatus::Abandoned)
}

pub async fn run_abandon(core: &Core, root: &str, repo: Option<String>) -> Result<()> {
    let root = guard::check(core, root)?;
    let _lease = crate::lease::ensure(&root)?;
    if let Some(worker) = WORKERS.lock().unwrap().get(&root) {
        worker.halt();
    }
    let r = root.clone();
    let out = blocking(move || abandon(&r, &repo.unwrap_or_default())).await;
    crate::tabs::emit_project(core, &root, ProjectEvent::TasksQueue);
    out
}

/// Message pour l'agent d'une tâche en conflit ou en échec dans la file : intégrer la
/// branche du run dans la sienne, corriger, puis la remettre en file.
pub async fn run_item_message(core: &Core, root: &str, id: String) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || item_message(&root, &id)).await
}

/// Message pour l'agent d'une tâche en conflit ou en échec dans la file (rapport écrit dans
/// son worktree).
pub fn item_message(root: &Path, id: &str) -> Result<String> {
    let (root, id) = (root.to_path_buf(), id.to_string());
    {
        let db = open_db(&root)?;
        let row = find(&db, &id)?;
        let (workdir, sub) = repo_paths(&root, &row.repo)?;
        let run = open_run(&db, &row.repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
        let task: TaskInfo = info(&db, &root, (&workdir, &sub), &row);
        let (status, message, results): (ItemStatus, Option<String>, Option<String>) = db
            .query_row(
                "SELECT status, message, results FROM run_items WHERE run_id = ?1 AND task_id = ?2",
                params![run.id, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(sql)?;
        let results: Vec<GateResult> = results.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let mut report = format!(
            "# Intégration de « {} » dans {}\n\n{}\n",
            task.title,
            run.branch,
            message.unwrap_or_default()
        );
        if !results.is_empty() {
            report += &format!("\n{}", gates::report(&task.title, &results));
        }
        let shown = crate::tasks::save_report(&task, "integration", &report)?;
        let what = if status == ItemStatus::Conflict {
            "est en conflit avec"
        } else {
            "ne passe pas les vérifications une fois fusionnée dans"
        };
        Ok(format!(
            "Ta branche {what} {} (le travail déjà intégré des autres tâches). Rapport : {}. \
             Fusionne {} dans ta branche (git merge {}), résous les conflits ou corrige, relance les \
             vérifications, puis indexe (git add) sans committer la fusion : IDEuh la commite lui-même \
             (signature comprise) et la tâche pourra être remise dans la file. Ne lance pas git commit.",
            run.branch,
            shown.slash(),
            run.branch,
            run.branch
        ))
    }
}

/// État de la tâche dans la file du run ouvert (`queued`, `integrated`, `conflict`…).
pub fn item_status(root: &Path, task_id: &str) -> Result<Option<ItemStatus>> {
    let db = open_db(root)?;
    db.query_row(
        "SELECT i.status FROM run_items i JOIN runs r ON r.id = i.run_id
         WHERE r.status = 'open' AND i.task_id = ?1 ORDER BY r.id DESC LIMIT 1",
        params![task_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

/// Branche et dossier de travail du run ouvert du dépôt `repo`, créé au besoin depuis sa
/// branche courante.
pub fn open_or_create(root: &Path, repo: &str) -> Result<(String, PathBuf)> {
    let (workdir, sub) = repo_paths(root, repo)?;
    let db = open_db(root)?;
    let run = ensure_run(root, &db, repo, &workdir, &sub)?;
    Ok((run.branch, run_cwd(&run_worktree(root, repo, run.number), &sub)))
}

/// Comme [`open_or_create`], worktree du run préparé (`worktree.toml`) ; renvoie aussi ses
/// variables et la base du run.
pub fn open_prepared(root: &Path, repo: &str, cfg: &crate::settings::Tasks) -> Result<(PathBuf, WorktreeVars, String)> {
    let (workdir, sub) = repo_paths(root, repo)?;
    let db = open_db(root)?;
    let run = ensure_run(root, &db, repo, &workdir, &sub)?;
    let wt = run_worktree(root, repo, run.number);
    let cwd = run_cwd(&wt, &sub);
    let dir = crate::tasks::repo_dir(root, repo);
    let vars = WorktreeVars::run(&cwd, run.number, &dir);
    crate::tasks::ensure_prepared(&dir, &wt, &cwd, &vars, cfg)
        .map_err(|e| Error::msg(format!("Environnement du run : {e}")))?;
    Ok((cwd, vars, run.base_sha))
}

/// Verrou du worktree du run : une seule opération à la fois (fusion d'une tâche ou commande
/// d'un nœud shell de l'orchestrateur).
static RUN_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

pub fn run_lock(root: &Path) -> Arc<Mutex<()>> {
    RUN_LOCKS.lock().unwrap().entry(root.to_path_buf()).or_default().clone()
}

/// Une seule fermeture de run à la fois par projet. La fusion le prend d'office ; `run_info`
/// ne fait que l'essayer.
static CLOSE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

fn close_lock(root: &Path) -> Arc<Mutex<()>> {
    CLOSE_LOCKS
        .lock()
        .unwrap()
        .entry(root.to_path_buf())
        .or_default()
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_runs_merged_outside() {
        let dir = std::env::temp_dir().join(format!("ideuh-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| git(&dir, args, LOCAL_TIMEOUT).unwrap();
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "T"]);
        g(&["config", "commit.gpgsign", "false"]);
        let write = |f: &str, text: &str| std::fs::write(dir.join(f), text).unwrap();
        write("a.txt", "1\n2\n");
        g(&["add", "-A"]);
        g(&["commit", "-qm", "init"]);
        let base = g(&["rev-parse", "HEAD"]).trim().to_string();
        g(&["branch", "ideuh/run-1"]);
        let run = RunRow {
            id: 1,
            repo: String::new(),
            number: 1,
            branch: "ideuh/run-1".into(),
            target: "main".into(),
            base_sha: base,
            created_at: 0,
        };
        // Run sans rien de neuf : rien à constater.
        assert!(!merged_outside(&dir, &run));

        g(&["checkout", "-q", "ideuh/run-1"]);
        write("a.txt", "UN\n2\n");
        g(&["commit", "-qam", "tâche 1"]);
        write("b.txt", "b\n");
        g(&["add", "-A"]);
        g(&["commit", "-qm", "tâche 2"]);
        g(&["checkout", "-q", "main"]);
        // La cible a avancé sans le run : pas fusionné.
        write("c.txt", "c\n");
        g(&["add", "-A"]);
        g(&["commit", "-qm", "autre chose"]);
        assert!(!merged_outside(&dir, &run));

        // Fusion à la main par squash (commits différents) : constatée.
        g(&["merge", "-q", "--squash", "ideuh/run-1"]);
        g(&["commit", "-qm", "phase 1"]);
        assert!(merged_outside(&dir, &run));
        crate::test_util::remove_dir(dir);
    }

    #[test]
    fn merges_around_local_changes() {
        let dir = std::env::temp_dir().join(format!("ideuh-mergestash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| git(&dir, args, LOCAL_TIMEOUT).unwrap();
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "T"]);
        g(&["config", "commit.gpgsign", "false"]);
        // Fins de ligne telles quelles (Git pour Windows convertit par défaut).
        g(&["config", "core.autocrlf", "false"]);
        let write = |f: &str, text: &str| std::fs::write(dir.join(f), text).unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        write("a.txt", "1\n2\n3\n4\n5\n");
        write("b.txt", "b\n");
        g(&["add", "-A"]);
        g(&["commit", "-qm", "init"]);
        // Le run modifie la ligne 1 de a.txt et crée new.txt.
        g(&["checkout", "-qb", "run"]);
        write("a.txt", "UN\n2\n3\n4\n5\n");
        write("new.txt", "du run\n");
        g(&["add", "-A"]);
        g(&["commit", "-qm", "run"]);
        g(&["checkout", "-q", "main"]);
        // Chez l'utilisateur : a.txt ligne 5, new.txt non suivi, et b.txt (sans rapport).
        write("a.txt", "1\n2\n3\n4\nCINQ\n");
        write("new.txt", "à moi\n");
        write("b.txt", "b modifié\n");

        // Sans mise de côté : refus, rien ne bouge.
        let refused = merge_branch(&dir, "run", "Run", false).unwrap();
        assert_eq!(
            refused,
            MergeOutcome::LocalChanges {
                files: vec!["a.txt".into(), "new.txt".into()]
            }
        );
        assert_eq!(read("a.txt"), "1\n2\n3\n4\nCINQ\n");

        // Fichier non suivi en conflit avec le run : on le déplace avant (cas compatible d'abord).
        std::fs::remove_file(dir.join("new.txt")).unwrap();
        let merged = merge_branch(&dir, "run", "Run", true).unwrap();
        assert!(matches!(merged, MergeOutcome::Merged { .. }), "{merged:?}");
        assert_eq!(read("a.txt"), "UN\n2\n3\n4\nCINQ\n", "les deux changements");
        assert_eq!(read("b.txt"), "b modifié\n", "fichier sans rapport intact");
        assert_eq!(read("new.txt"), "du run\n");
        assert!(g(&["stash", "list"]).trim().is_empty());

        // Conflit : le run suivant change la ligne 5, l'utilisateur aussi.
        g(&["commit", "-qam", "local"]);
        g(&["checkout", "-qb", "run2"]);
        write("a.txt", "UN\n2\n3\n4\nFIVE\n");
        g(&["commit", "-qam", "run2"]);
        g(&["checkout", "-q", "main"]);
        write("a.txt", "UN\n2\n3\n4\ncinq à moi\n");
        let outcome = merge_branch(&dir, "run2", "Run 2", true).unwrap();
        let MergeOutcome::Conflicts { files, .. } = outcome else {
            panic!("conflit attendu : {outcome:?}");
        };
        assert_eq!(files, ["a.txt"]);
        assert!(read("a.txt").contains("<<<<<<<"));
        assert!(g(&["log", "-1", "--format=%s"]).contains("Run 2"), "fusion faite");
        assert!(
            !g(&["stash", "list"]).trim().is_empty(),
            "version locale gardée dans la remise"
        );
        crate::test_util::remove_dir(dir);
    }
    use crate::tasks::{Autonomy, NewTask, create};

    fn repo() -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("ideuh-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
            // Fins de ligne telles quelles (Git pour Windows convertit par défaut).
            &["config", "core.autocrlf", "false"],
        ] {
            git(&tmp, args, LOCAL_TIMEOUT).unwrap();
        }
        std::fs::write(tmp.join("a.txt"), "1\n2\n3\n").unwrap();
        std::fs::create_dir_all(tmp.join(".ideuh")).unwrap();
        // Gate : le fichier `interdit` ne doit pas exister dans l'état intégré.
        std::fs::write(
            tmp.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"interdit\"\ncommand = \"test ! -e interdit\"\n",
        )
        .unwrap();
        git(&tmp, &["add", "-A"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["commit", "-qm", "init"], LOCAL_TIMEOUT).unwrap();
        tmp
    }

    fn task(root: &Path, title: &str, file: &str, content: &str) -> TaskInfo {
        task_in(root, None, title, file, content)
    }

    fn task_in(root: &Path, repo: Option<&str>, title: &str, file: &str, content: &str) -> TaskInfo {
        let t = create(
            root,
            NewTask {
                title: title.into(),
                prompt: String::new(),
                base: None,
                model: None,
                autonomy: Autonomy::Auto,
                executor: None,
                repo: repo.map(String::from),
                paths: Vec::new(),
            },
        )
        .unwrap()
        .task;
        std::fs::write(Path::new(&t.worktree).join(file), content).unwrap();
        t
    }

    fn status(root: &Path, id: &str) -> ItemStatus {
        run_info(root, "")
            .unwrap()
            .unwrap()
            .items
            .into_iter()
            .find(|i| i.task_id == id)
            .unwrap()
            .status
    }

    /// En `each`, l'arbre que la tâche vient de faire vérifier n'est pas revérifié après la
    /// fusion ; un arbre différent (le run a avancé) l'est.
    #[test]
    fn an_already_verified_tree_is_not_verified_again() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let runs = root.with_extension("runs");
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            format!(
                "[[gate]]\nname = \"compte\"\ncommand = \"echo x >> '{}'\"\n",
                // Pas de `\` de Windows : TOML y lirait un échappement.
                runs.slash()
            ),
        )
        .unwrap();
        let count = || std::fs::read_to_string(&runs).map_or(0, |s| s.lines().count());
        let first = task(&root, "Premier", "b.txt", "b\n");
        let second = task(&root, "Second", "c.txt", "c\n");
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (7, 'G', '', '', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        for (i, t) in [&first, &second].into_iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
                 VALUES (7, ?1, ?2, '{}', 'queued', ?3)",
                params![format!("n{i}"), i as i64, t.id],
            )
            .unwrap();
            let opts = crate::tasks::VerifyOptions::default();
            let out = crate::tasks::verify(&root, &t.id, &opts, &settings.tasks, |_| {}).unwrap();
            assert!(out.passed, "{:?}", out.results);
        }
        assert_eq!(count(), 2);

        // Le run n'a pas bougé : l'arbre fusionné est celui que la tâche a vérifié.
        enqueue(&root, &first.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &first.id), ItemStatus::Integrated);
        assert_eq!(count(), 2);
        let results: String = db
            .query_row("SELECT results FROM run_items WHERE task_id = ?1", [&first.id], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(results.contains("arbre identique"), "{results}");

        // Le run contient maintenant le premier travail : autre arbre, gates relancées.
        enqueue(&root, &second.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &second.id), ItemStatus::Integrated);
        assert_eq!(count(), 3);
        let _ = std::fs::remove_file(runs);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn queue_integrates_verifies_and_merges() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let ok = task(&root, "Nouveau fichier", "b.txt", "b\n");
        let conflict_a = task(&root, "Modifier a", "a.txt", "1\nA\n3\n");
        let conflict_b = task(&root, "Modifier a autrement", "a.txt", "1\nB\n3\n");
        let broken = task(&root, "Casse la gate", "interdit", "x");
        for t in [&ok, &conflict_a, &conflict_b, &broken] {
            enqueue(&root, &t.id).unwrap();
        }
        let info = run_info(&root, "").unwrap().unwrap();
        assert_eq!(
            (info.number, info.branch.as_str(), info.target.as_str()),
            (1, "ideuh/run-1", "main")
        );

        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &ok.id), ItemStatus::Integrated);
        assert_eq!(status(&root, &conflict_a.id), ItemStatus::Integrated);
        // Même lignes modifiées que la tâche précédente : conflit, run inchangé.
        assert_eq!(status(&root, &conflict_b.id), ItemStatus::Conflict);
        // Gate en échec sur l'état intégré : fusion annulée.
        assert_eq!(status(&root, &broken.id), ItemStatus::Failed);
        let run_wt = run_worktree(&root, "", 1);
        assert!(run_wt.join("b.txt").exists() && !run_wt.join("interdit").exists());
        assert_eq!(std::fs::read_to_string(run_wt.join("a.txt")).unwrap(), "1\nA\n3\n");
        // Les branches des tâches ne sont pas réécrites.
        assert_eq!(
            std::fs::read_to_string(Path::new(&conflict_b.worktree).join("a.txt")).unwrap(),
            "1\nB\n3\n"
        );
        // Rien n'a touché la branche de l'utilisateur.
        assert!(!root.join("b.txt").exists());

        let files: Vec<String> = crate::tasks::changed_files(&run_wt, &info.base_sha)
            .unwrap()
            .into_iter()
            .map(|f| f.rel_path)
            .collect();
        assert_eq!(files, ["a.txt", "b.txt"]);

        let MergeOutcome::Merged { summary, .. } = merge_run(&root, "", true, false).unwrap() else {
            panic!("fusion attendue");
        };
        assert!(summary.contains("Run 1 : Nouveau fichier, Modifier a"), "{summary}");
        assert!(root.join("b.txt").exists());
        assert!(run_info(&root, "").unwrap().is_none());
        assert!(!run_wt.exists());
        // Tâches intégrées supprimées ; les autres restent.
        let left: Vec<String> = crate::tasks::list(&root)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(left, ["Modifier a autrement", "Casse la gate"]);
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    use crate::core::CoreEvent;
    use crate::core::question::answer_next;
    use crate::core::testing::{Recorder, core_with};

    /// Dépôt dont le run a intégré une tâche (`a.txt`, ligne 1), et un contexte en français.
    fn integrated_run(bypass: bool) -> (PathBuf, String, Core, Arc<Recorder>) {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        settings.appearance.language = crate::settings::Language::Fr;
        settings.security.bypass_permissions = bypass;
        let t = task(&root, "Modifier a", "a.txt", "UN\n2\n3\n");
        enqueue(&root, &t.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &t.id), ItemStatus::Integrated);
        let (core, recorder) = core_with(&std::env::temp_dir().join("ideuh-run-core"), settings);
        (root, t.id, core, recorder)
    }

    /// Tâche intégrée sans gate (graphe en vérification finale) : la fusion est refusée jusqu'à ce
    /// que toutes les gates activées aient réussi sur l'arbre exact du run.
    #[test]
    fn merge_needs_every_gate_on_the_exact_tree() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let (core, _) = core_with(&std::env::temp_dir().join("ideuh-run-core"), settings.clone());
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (7, 'G', '', '', 'paused', '{\"verify\":\"final\"}', 0)",
            [],
        )
        .unwrap();
        let integrate = |title: &str, file: &str| {
            let t = task(&root, title, file, "x\n");
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
                 VALUES (7, ?1, 0, '{}', 'merged', ?1)",
                [&t.id],
            )
            .unwrap();
            enqueue(&root, &t.id).unwrap();
            process(&root, &settings, &Worker::default(), &|| {}).unwrap();
            assert_eq!(status(&root, &t.id), ItemStatus::Integrated);
        };
        let blocker = || merge_blocker(&root, "").unwrap();
        let verify = || crate::core::executor::block_on(run_verify(&core, &root.slash(), None)).unwrap();

        integrate("Premier", "b.txt");
        let e = merge_run(&root, "", true, false).unwrap_err().to_string();
        assert!(e.contains("manque : interdit") && e.contains("run_verify"), "{e}");
        assert_eq!(blocker(), Some(e));
        let checked = verify();
        assert!(
            checked.passed && checked.report.contains("OK : interdit"),
            "{checked:?}"
        );
        assert_eq!(blocker(), None);
        // Même arbre, mêmes gates : rien ne tourne.
        assert_eq!(verify().report, "");

        // Un autre travail intégré, puis une gate ajoutée : à vérifier de nouveau.
        integrate("Second", "interdit");
        assert!(blocker().is_some());
        let failed = verify();
        assert!(!failed.passed && failed.message.contains("interdit"), "{failed:?}");
        assert!(blocker().is_some());
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"presente\"\ncommand = \"test -e interdit\"\n",
        )
        .unwrap();
        assert!(blocker().unwrap().contains("manque : presente"));

        // Fichier suivi modifié dans le worktree du run : l'arbre testé n'est pas celui du run.
        let wt = PathBuf::from(run_info(&root, "").unwrap().unwrap().worktree);
        std::fs::write(wt.join("a.txt"), "autre\n").unwrap();
        let dirty = verify();
        assert!(!dirty.passed && dirty.message.contains("a.txt"), "{dirty:?}");
        git(&wt, &["checkout", "--", "a.txt"], LOCAL_TIMEOUT).unwrap();
        assert!(verify().passed);
        // `.ideuh/gates.toml` est suivi dans ce dépôt : remis en place avant la fusion.
        git(&root, &["commit", "-qam", "gates"], LOCAL_TIMEOUT).unwrap();
        assert!(matches!(
            merge_run(&root, "", true, false).unwrap(),
            MergeOutcome::Merged { .. }
        ));
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Run ouvert avant `run_verifications` : les résultats de la dernière tâche intégrée valent
    /// pour lui.
    #[test]
    fn a_run_from_an_older_version_can_still_be_merged() {
        let (root, _, _core, _) = integrated_run(false);
        let db = open_db(&root).unwrap();
        assert_eq!(db.execute("DELETE FROM run_verifications", []).unwrap(), 1);
        assert_eq!(merge_blocker(&root, "").unwrap(), None);
        db.execute("UPDATE run_items SET results = NULL", []).unwrap();
        assert!(merge_blocker(&root, "").unwrap().is_some());
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Gate qui modifie un fichier suivi du run : l'arbre testé n'est pas celui fusionné. Ses
    /// résultats, même réussis, ne valent pas la preuve : la fusion reste refusée, comme en mode
    /// `final`.
    #[test]
    fn a_gate_editing_a_tracked_file_does_not_prove_the_run() {
        let root = repo();
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        std::fs::write(
            root.join(".ideuh/gates.toml"),
            "[[gate]]\nname = \"genere\"\ncommand = \"echo gen >> a.txt\"\n",
        )
        .unwrap();
        git(&root, &["add", ".ideuh/gates.toml"], LOCAL_TIMEOUT).unwrap();
        git(&root, &["commit", "-qm", "gates"], LOCAL_TIMEOUT).unwrap();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let t = task(&root, "Modifier b", "b.txt", "x\n");
        enqueue(&root, &t.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &t.id), ItemStatus::Integrated);
        let blocker = merge_blocker(&root, "").unwrap();
        assert!(blocker.as_deref().is_some_and(|b| b.contains("genere")), "{blocker:?}");
        assert!(merge_run(&root, "", true, false).is_err());
        crate::test_util::remove_dir(root);
    }

    /// Événements d'un projet, sans ceux qui demandent seulement de relire les listes.
    fn announced(recorder: &Recorder) -> Vec<ProjectEvent> {
        let events = recorder.take_events().into_iter();
        events
            .filter_map(|e| match e {
                CoreEvent::Project { event, .. } => Some(event),
                _ => None,
            })
            .filter(|e| !matches!(e, ProjectEvent::TasksQueue))
            .collect()
    }

    fn soon() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    fn read(root: &Path, file: &str) -> String {
        std::fs::read_to_string(root.join(file)).unwrap()
    }

    #[test]
    fn merges_for_the_user_without_local_changes() {
        let (root, id, core, recorder) = integrated_run(false);
        let worktree = run_info(&root, "").unwrap().unwrap().worktree;
        let message = merge_for_user(&core, &root, "", true, soon()).unwrap().unwrap();
        assert!(message.starts_with("Run fusionné : "), "{message}");
        assert_eq!(read(&root, "a.txt"), "UN\n2\n3\n");
        assert!(run_info(&root, "").unwrap().is_none());
        let events = announced(&recorder);
        let [ProjectEvent::RunMerge(started), ProjectEvent::RunMerge(merged)] = &events[..] else {
            panic!("début puis fin attendus, sans question : {events:?}");
        };
        let tasks = vec![id];
        assert_eq!(*started, MergeStep::Started { worktree, tasks });
        assert_eq!(*merged, MergeStep::Merged { message });
        // Plus de run : l'échec est annoncé aussi.
        assert!(merge_for_user(&core, &root, "", true, soon()).is_err());
        let events = announced(&recorder);
        assert!(
            matches!(&events[..], [ProjectEvent::RunMerge(MergeStep::Failed { .. })]),
            "{events:?}"
        );
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn local_changes_are_set_aside_only_if_the_user_agrees() {
        // Même avec le bypass : le travail de l'utilisateur n'est pas touché sans son accord.
        let (root, _, core, recorder) = integrated_run(true);
        std::fs::write(root.join("a.txt"), "1\n2\nTROIS\n").unwrap();
        let user = answer_next(&core, false);
        assert_eq!(merge_for_user(&core, &root, "", false, soon()).unwrap(), None);
        user.join().unwrap();
        assert_eq!(read(&root, "a.txt"), "1\n2\nTROIS\n", "rien n'a bougé");
        assert!(run_info(&root, "").unwrap().is_some(), "run toujours ouvert");
        let events = announced(&recorder);
        let [
            ProjectEvent::RunMerge(MergeStep::Started { tasks, .. }),
            ProjectEvent::McpAsk(asked),
            ProjectEvent::RunMerge(MergeStep::Declined),
        ] = &events[..]
        else {
            panic!("question puis renoncement attendus : {events:?}");
        };
        assert!(tasks.is_empty(), "tâches gardées");
        let files = vec!["a.txt".to_string()];
        assert_eq!(asked.question, Question::LocalChanges { files });

        // Acceptée : modification mise de côté, fusion, conflit avec la ligne voisine du run.
        let user = answer_next(&core, true);
        let message = merge_for_user(&core, &root, "", false, soon()).unwrap().unwrap();
        user.join().unwrap();
        assert!(message.starts_with("Run fusionné"), "{message}");
        let text = read(&root, "a.txt");
        assert!(text.contains("UN") && text.contains("TROIS"), "{text}");
        assert!(run_info(&root, "").unwrap().is_none());
        crate::test_util::remove_dir(root);
    }

    /// `run_merge` du MCP : refusé, puis sans réponse sur les modifications locales, puis fait sans
    /// confirmation en bypass.
    #[test]
    fn merge_asked_by_claude() {
        let (root, _, core, recorder) = integrated_run(false);
        let user = answer_next(&core, false);
        let e = crate::mcp::merge(&core, &root, "", true).unwrap_err().to_string();
        user.join().unwrap();
        assert!(e.contains("refusé la fusion"), "{e}");
        let events = announced(&recorder);
        assert!(matches!(&events[..], [ProjectEvent::McpAsk(_)]), "{events:?}");

        std::fs::write(root.join("a.txt"), "1\n2\nTROIS\n").unwrap();
        let expired = merge_for_user(&core, &root, "", true, Instant::now());
        assert!(expired.unwrap_err().to_string().contains("pas de réponse"));
        assert!(run_info(&root, "").unwrap().is_some());
        crate::test_util::remove_dir(root);

        let (root, _, core, recorder) = integrated_run(true);
        let message = crate::mcp::merge(&core, &root, "", true).unwrap();
        assert!(message.as_str().unwrap().starts_with("Run fusionné : "), "{message}");
        let events = announced(&recorder);
        assert!(
            matches!(
                &events[..],
                [
                    ProjectEvent::RunMerge(MergeStep::Started { .. }),
                    ProjectEvent::RunMerge(MergeStep::Merged { .. }),
                    ProjectEvent::McpAuto(Question::Merge { .. }),
                ]
            ),
            "{events:?}"
        );
        crate::test_util::remove_dir(root);
    }

    /// L'interface relit l'état alors que le commit de fusion vient d'être créé : le hook retient
    /// `git merge` le temps de la relecture.
    #[cfg(unix)]
    #[test]
    fn reading_the_run_during_the_merge_does_not_close_it() {
        use std::os::unix::fs::PermissionsExt;
        let (root, _, core, _) = integrated_run(false);
        let run_wt = run_worktree(&root, "", 1);
        let hook = root.join(".git/hooks/post-merge");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let script = [
            "#!/bin/sh",
            "touch .git/merged",
            "i=0",
            "while [ ! -e .git/release ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done",
            "",
        ];
        std::fs::write(&hook, script.join("\n")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let merge = {
            let (core, root) = (core.clone(), root.clone());
            std::thread::spawn(move || merge_for_user(&core, &root, "", true, soon()))
        };
        let t0 = Instant::now();
        while !root.join(".git/merged").exists() {
            assert!(t0.elapsed() < std::time::Duration::from_secs(30), "hook non lancé");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(run_info(&root, "").unwrap().is_some(), "la fusion ferme le run");
        assert!(run_wt.exists());
        std::fs::write(root.join(".git/release"), "").unwrap();
        let message = merge.join().unwrap().unwrap().unwrap();
        assert!(message.starts_with("Run fusionné : "), "{message}");
        assert!(!message.contains("Ménage") && !message.contains("gardée"), "{message}");
        assert!(run_info(&root, "").unwrap().is_none());
        assert!(!run_wt.exists());
        assert!(crate::tasks::list(&root).unwrap().is_empty());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn closing_a_run_twice_is_harmless() {
        let (root, _, _core, _) = integrated_run(false);
        let db = open_db(&root).unwrap();
        let run = open_run(&db, "").unwrap().unwrap();
        close_run(&root, &db, &root, &run, RunStatus::Merged).unwrap();
        close_run(&root, &db, &root, &run, RunStatus::Abandoned).unwrap();
        let status: RunStatus = db
            .query_row("SELECT status FROM runs WHERE id = ?1", [run.id], |r| r.get(0))
            .unwrap();
        assert_eq!(status, RunStatus::Merged);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Worktree du run verrouillé : Git refuse de le supprimer, la fusion reste un succès.
    #[test]
    fn a_cleanup_error_after_the_merge_is_only_a_note() {
        let (root, _, _core, _) = integrated_run(false);
        let run_wt = run_worktree(&root, "", 1).to_string_lossy().into_owned();
        git(&root, &["worktree", "lock", &run_wt], LOCAL_TIMEOUT).unwrap();
        let MergeOutcome::Merged { notes, .. } = merge_run(&root, "", true, false).unwrap() else {
            panic!("fusion attendue");
        };
        assert!(notes.iter().any(|n| n.contains("Ménage de ideuh/run-1")), "{notes:?}");
        assert!(run_info(&root, "").unwrap().is_none());
        assert!(crate::tasks::list(&root).unwrap().is_empty());
        git(&root, &["worktree", "unlock", &run_wt], LOCAL_TIMEOUT).unwrap();
        crate::test_util::remove_dir(root);
    }

    /// Graphe `id` (un seul nœud, qui travaille dans le dépôt `repo` à l'état `state`).
    fn put_graph(db: &Connection, id: i64, title: &str, status: &str, repo: &str, state: &str) {
        db.execute("DELETE FROM graph_nodes WHERE graph_id = ?1", [id]).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (?1, ?2, '', '', ?3, '{}', 0)",
            params![id, title, status],
        )
        .unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
             VALUES (?1, 'n1', 0, ?2, ?3, 't1')",
            params![id, format!(r#"{{"repo":"{repo}"}}"#), state],
        )
        .unwrap();
    }

    /// Intégration d'une tâche de graphe en file d'attente (toutes les places prises) :
    /// l'annulation du graphe l'atteint par le registre, elle renonce à attendre et sort
    /// aussitôt, sans attendre qu'une place se libère.
    #[test]
    fn queued_graph_integration_is_cancelled_while_waiting() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        settings.tasks.serial_tests = true;
        let t = task(&root, "Nouveau fichier", "b.txt", "b\n");
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (93, 'G', '', '', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
             VALUES (93, 'n1', 0, '{}', 'verifying', ?1)",
            [&t.id],
        )
        .unwrap();
        enqueue(&root, &t.id).unwrap();
        let key = crate::tasks::verify::integration_key(&root, 93);

        // Toutes les places prises (une seule ici) jusqu'à la fin du test.
        let held = crate::tasks::SLOTS.acquire(1, crate::gates::Owner::what("test"));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (r, s) = (root.clone(), settings.clone());
        let worker = std::thread::spawn(move || {
            let out = process(&r, &s, &Worker::default(), &|| {});
            let _ = done_tx.send(());
            out
        });
        let t0 = std::time::Instant::now();
        while !crate::tasks::verify::is_running(std::slice::from_ref(&key))
            && t0.elapsed() < std::time::Duration::from_secs(30)
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            crate::tasks::verify::is_running(std::slice::from_ref(&key)),
            "intégration inscrite en attente d'une place"
        );
        assert!(
            crate::tasks::cancel_and_wait(std::slice::from_ref(&key), std::time::Duration::from_secs(10)),
            "l'intégration en file renonce sur annulation"
        );
        let finished = done_rx.recv_timeout(std::time::Duration::from_secs(10));
        drop(held);
        assert!(
            finished.is_ok(),
            "la file ne reste pas bloquée sur l'attente d'une place"
        );
        worker.join().unwrap().unwrap();
        assert_eq!(status(&root, &t.id), ItemStatus::Failed);
        drop(db);
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    /// Une intégration dont l'inscription précédente du graphe reste vivante attend son tour sans
    /// tenir `run_lock` : les fusions et les nœuds du run ne sont pas bloqués. Dès que
    /// l'inscription précédente sort, elle s'intègre.
    #[test]
    fn waiting_for_the_previous_integration_does_not_hold_the_run_lock() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let t = task(&root, "Nouveau fichier", "b.txt", "b\n");
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (id, title, objective, summary, status, config, created_at)
             VALUES (94, 'G', '', '', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
             VALUES (94, 'n1', 0, '{}', 'verifying', ?1)",
            [&t.id],
        )
        .unwrap();
        enqueue(&root, &t.id).unwrap();
        let key = crate::tasks::verify::integration_key(&root, 94);
        // Intégration précédente dont l'arrêt n'est pas confirmé : son inscription reste vivante.
        let previous = crate::tasks::verify::Registration::with(&key, Cancel::new());

        let worker = Arc::new(Worker::default());
        // Comme en production : le projet est en cours de traitement (pas de reprise sur interruption).
        WORKERS.lock().unwrap().insert(root.clone(), worker.clone());
        let (r, s, w) = (root.clone(), settings.clone(), worker.clone());
        let handle = std::thread::spawn(move || process(&r, &s, &w, &|| {}));
        // « Fusion en cours » est posé juste avant l'attente du tour : la condition, pas un délai.
        let t0 = std::time::Instant::now();
        while status(&root, &t.id) != ItemStatus::Merging && t0.elapsed() < std::time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(status(&root, &t.id), ItemStatus::Merging);
        // Tant que l'inscription précédente est vivante, l'intégration attend et ne reste pas
        // prête à finir : le verrou du run est libre à chaque lecture.
        for _ in 0..40 {
            assert!(!handle.is_finished(), "l'intégration attend son tour");
            let lock = run_lock(&root);
            assert!(
                lock.try_lock().is_ok(),
                "run_lock libre pendant l'attente d'inscription"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(previous);
        let out = handle.join().unwrap();
        WORKERS.lock().unwrap().remove(&root);
        out.unwrap();
        assert_eq!(status(&root, &t.id), ItemStatus::Integrated);
        drop(db);
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    /// La fusion attend la fin des graphes qui travaillent sur le dépôt, puis passe une fois
    /// en pause : ses nœuds démarrés sont signalés.
    #[test]
    fn merge_waits_for_graphs_on_the_repo() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let ok = task(&root, "Nouveau fichier", "b.txt", "b\n");
        enqueue(&root, &ok.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &ok.id), ItemStatus::Integrated);

        let db = open_db(&root).unwrap();
        // Graphe qui tourne sans nœud actif sur le dépôt : la fusion passe, comme en pause.
        put_graph(&db, 91, "Refonte", "running", "", "pending");
        assert!(blocker_in(&db, "").unwrap().is_none());
        // Graphe qui tourne, nœud du dépôt en cours : refusé.
        put_graph(&db, 91, "Refonte", "running", "", "running");
        let reason = blocker_in(&db, "").unwrap().unwrap();
        assert!(reason.contains("le graphe #91 « Refonte » travaille"), "{reason}");
        let err = merge_run(&root, "", true, false).unwrap_err();
        assert!(err.to_string().contains("#91 « Refonte »"), "{err}");
        assert!(run_info(&root, "").unwrap().is_some());

        // En pause avec un nœud du dépôt resté « en vérification » : la fusion passe.
        put_graph(&db, 91, "Refonte", "paused", "", "verifying");
        assert!(blocker_in(&db, "").unwrap().is_none());
        // Le même nœud dans un autre dépôt ne retient pas la fusion de celui-ci.
        put_graph(&db, 91, "Refonte", "paused", "api", "verifying");
        assert!(blocker_in(&db, "").unwrap().is_none());

        // En pause, nœud du dépôt arrêté : la fusion passe, et le graphe est signalé.
        put_graph(&db, 91, "Refonte", "paused", "", "blocked");
        assert!(blocker_in(&db, "").unwrap().is_none());
        let MergeOutcome::Merged { notes, .. } = merge_run(&root, "", true, false).unwrap() else {
            panic!("fusion attendue");
        };
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("Graphe #91 « Refonte » en pause"), "{notes:?}");
        assert!(run_info(&root, "").unwrap().is_none());
        assert!(root.join("b.txt").exists());
        drop(db);
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    /// Fusion en conflit avec les modifications locales remises : les graphes en pause sont
    /// signalés aussi.
    #[test]
    fn conflicting_merge_keeps_the_paused_graph_notes() {
        let root = repo();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let t = task(&root, "Modifier a", "a.txt", "1\nA\n3\n");
        enqueue(&root, &t.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &t.id), ItemStatus::Integrated);
        let db = open_db(&root).unwrap();
        put_graph(&db, 91, "Refonte", "paused", "", "blocked");
        // Chez l'utilisateur : la même ligne, modifiée autrement et non commitée.
        std::fs::write(root.join("a.txt"), "1\nU\n3\n").unwrap();
        let outcome = merge_run(&root, "", true, true).unwrap();
        let MergeOutcome::Conflicts { files, notes, .. } = outcome else {
            panic!("conflit attendu : {outcome:?}");
        };
        assert_eq!(files, ["a.txt"]);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("Graphe #91 « Refonte » en pause"), "{notes:?}");
        assert!(run_info(&root, "").unwrap().is_none());
        drop(db);
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    /// Projet sans dépôt à sa racine, avec deux dépôts imbriqués : un run par dépôt.
    #[test]
    fn one_run_per_repository() {
        let root = std::env::temp_dir().join(format!("ideuh-runs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        for name in ["api", "front"] {
            let dir = repo();
            std::fs::rename(&dir, root.join(name)).unwrap();
        }
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        let api = task_in(&root, Some("api"), "Côté api", "api.txt", "api\n");
        let front = task_in(&root, Some("front"), "Côté front", "front.txt", "front\n");
        enqueue(&root, &api.id).unwrap();
        enqueue(&root, &front.id).unwrap();
        // Deux runs ouverts, numérotés chacun dans son dépôt, worktrees distincts.
        let runs = run_infos(&root).unwrap();
        let ids: Vec<(&str, i64)> = runs.iter().map(|r| (r.repo.as_str(), r.number)).collect();
        assert_eq!(ids, [("api", 1), ("front", 1)]);
        assert_ne!(runs[0].worktree, runs[1].worktree);

        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(item_status(&root, &api.id).unwrap(), Some(ItemStatus::Integrated));
        assert_eq!(item_status(&root, &front.id).unwrap(), Some(ItemStatus::Integrated));
        assert!(run_worktree(&root, "api", 1).join("api.txt").exists());
        assert!(!run_worktree(&root, "api", 1).join("front.txt").exists());

        // Fusion du run de l'api : celui du front reste ouvert.
        merge_run(&root, "api", false, false).unwrap();
        assert!(root.join("api/api.txt").exists() && !root.join("front/front.txt").exists());
        assert!(run_info(&root, "api").unwrap().is_none());
        assert_eq!(run_infos(&root).unwrap().len(), 1);
        abandon(&root, "front").unwrap();
        assert!(run_infos(&root).unwrap().is_empty());
        assert!(!run_worktree(&root, "front", 1).exists());
        for t in crate::tasks::list(&root).unwrap() {
            crate::tasks::remove(&root, &t.id, true).unwrap();
        }
        crate::test_util::remove_dir(root);
    }

    fn quiet() -> Settings {
        let mut settings = Settings::default();
        settings.tasks.review = ReviewMode::Off;
        settings
    }

    fn head(wt: &Path) -> String {
        git(wt, &["rev-parse", "HEAD"], LOCAL_TIMEOUT)
            .unwrap()
            .trim()
            .to_string()
    }

    /// Sha de l'élément `id` du run, une fois fusionné.
    fn sha_of(root: &Path, id: &str) -> String {
        let info = run_info(root, "").unwrap().unwrap();
        info.items.into_iter().find(|i| i.task_id == id).unwrap().sha.unwrap()
    }

    /// IDEuh fermé en pleine fusion : la tâche redevient « merging », sa fusion reste dans le run.
    fn interrupted(root: &Path, id: &str) {
        open_db(root)
            .unwrap()
            .execute("UPDATE run_items SET status = 'merging' WHERE task_id = ?1", [id])
            .unwrap();
    }

    /// Trois tâches intégrées dans la même seconde : la reprise revient à la tête notée avant la
    /// fusion interrompue, pas à la plus récente par date.
    #[test]
    fn interrupted_merge_returns_to_the_head_noted_before_it() {
        let root = repo();
        let settings = quiet();
        let first = task(&root, "Modifier a", "a.txt", "UN\n2\n3\n");
        let second = task(&root, "Ajouter b", "b.txt", "B\n");
        let third = task(&root, "Ajouter c", "c.txt", "C\n");
        for t in [&first, &second, &third] {
            enqueue(&root, &t.id).unwrap();
        }
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        open_db(&root)
            .unwrap()
            .execute("UPDATE run_items SET updated_at = 7", [])
            .unwrap();
        let expected = sha_of(&root, &second.id);
        interrupted(&root, &third.id);
        let wt = PathBuf::from(run_info(&root, "").unwrap().unwrap().worktree);
        assert_eq!(head(&wt), expected);
        assert_eq!(status(&root, &first.id), ItemStatus::Integrated);
        assert_eq!(status(&root, &second.id), ItemStatus::Integrated);
        assert_eq!(status(&root, &third.id), ItemStatus::Failed);
        assert!(wt.join("b.txt").exists() && !wt.join("c.txt").exists());
        crate::test_util::remove_dir(root);
    }

    /// Commit d'un nœud `shell` fait dans le run, sans ligne dans `run_items` : la reprise le garde.
    #[test]
    fn interrupted_merge_keeps_a_shell_commit_of_the_run() {
        let root = repo();
        let settings = quiet();
        let first = task(&root, "Modifier a", "a.txt", "UN\n2\n3\n");
        enqueue(&root, &first.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        let wt = PathBuf::from(run_info(&root, "").unwrap().unwrap().worktree);
        std::fs::write(wt.join("shell.txt"), "shell\n").unwrap();
        git(&wt, &["add", "-A"], LOCAL_TIMEOUT).unwrap();
        git(&wt, &["commit", "-qm", "Nœud shell"], LOCAL_TIMEOUT).unwrap();
        let shell = head(&wt);
        let second = task(&root, "Ajouter b", "b.txt", "B\n");
        enqueue(&root, &second.id).unwrap();
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        assert_eq!(status(&root, &second.id), ItemStatus::Integrated);
        interrupted(&root, &second.id);
        // La reprise a lieu à la lecture du run.
        assert_eq!(status(&root, &second.id), ItemStatus::Failed);
        assert_eq!(head(&wt), shell);
        assert!(wt.join("shell.txt").exists() && !wt.join("b.txt").exists());
        assert_eq!(status(&root, &second.id), ItemStatus::Failed);
        crate::test_util::remove_dir(root);
    }

    /// Run ouvert par une version qui ne notait pas la tête : la fusion interrompue est défaite, son
    /// premier parent redevient la tête.
    #[test]
    fn a_run_from_an_older_version_resumes_before_the_interrupted_merge() {
        let root = repo();
        let settings = quiet();
        let first = task(&root, "Modifier a", "a.txt", "UN\n2\n3\n");
        let second = task(&root, "Ajouter b", "b.txt", "B\n");
        for t in [&first, &second] {
            enqueue(&root, &t.id).unwrap();
        }
        process(&root, &settings, &Worker::default(), &|| {}).unwrap();
        let expected = sha_of(&root, &first.id);
        open_db(&root)
            .unwrap()
            .execute("UPDATE run_items SET base = NULL", [])
            .unwrap();
        interrupted(&root, &second.id);
        let wt = PathBuf::from(run_info(&root, "").unwrap().unwrap().worktree);
        assert_eq!(head(&wt), expected);
        assert_eq!(status(&root, &first.id), ItemStatus::Integrated);
        assert_eq!(status(&root, &second.id), ItemStatus::Failed);
        assert!(!wt.join("b.txt").exists());
        crate::test_util::remove_dir(root);
    }
}

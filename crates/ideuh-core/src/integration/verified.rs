//! Arbre du run vérifié : ce que les gates du projet ont réellement validé, gardé en base
//! (`run_verifications`). La fusion s'y fie : elle est refusée tant que toutes les gates activées
//! n'ont pas réussi sur l'arbre exact du run, d'où qu'il vienne (nœud final ignoré, tâche intégrée
//! sans gate, run partagé par plusieurs graphes). La vérification peut alors être demandée
//! ([`run_verify`]).

use std::sync::MutexGuard;
use std::time::Duration;

use super::*;
use crate::gates::{Gate, Owner, SlotGuard};

/// Attente de la sortie d'une vérification annulée avant d'abandonner le run.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// État du worktree du run avant des gates : ce qu'elles valident, si rien ne bouge entre-temps.
pub(crate) struct Snapshot {
    run: i64,
    worktree: PathBuf,
    tree: String,
    /// Fichiers suivis modifiés : l'arbre testé n'est alors pas celui du commit.
    dirty: Vec<String>,
}

impl Snapshot {
    pub(super) fn take(run: i64, worktree: &Path) -> Result<Self> {
        let tree = git(worktree, &["rev-parse", "HEAD^{tree}"], LOCAL_TIMEOUT)?;
        let status = git(
            worktree,
            &["status", "--porcelain", "--untracked-files=no"],
            LOCAL_TIMEOUT,
        )?;
        Ok(Self {
            run,
            worktree: worktree.to_path_buf(),
            tree: tree.trim().to_string(),
            dirty: status.lines().filter_map(|l| l.get(3..)).map(String::from).collect(),
        })
    }

    /// Gates du projet réussies depuis : l'arbre est noté vérifié. Rend la raison si ce n'est pas
    /// une preuve (fichiers suivis modifiés, arbre qui a changé, gate sans réussite).
    pub(crate) fn prove(&self, db: &Connection, gates: &[Gate], results: &[GateResult]) -> Result<Option<String>> {
        let enabled: Vec<&Gate> = gates.iter().filter(|g| g.enabled).collect();
        let passed = |g: &&Gate| results.iter().any(|r| r.name == g.name && r.passed);
        if !enabled.iter().all(passed) {
            return Ok(Some("toutes les vérifications activées n'ont pas réussi".into()));
        }
        let now = Self::take(self.run, &self.worktree)?;
        if now.tree != self.tree {
            return Ok(Some("le run a changé pendant ses vérifications".into()));
        }
        let mut dirty: Vec<&str> = self.dirty.iter().chain(&now.dirty).map(String::as_str).collect();
        if !dirty.is_empty() {
            dirty.sort_unstable();
            dirty.dedup();
            return Ok(Some(format!(
                "l'arbre vérifié n'est pas celui du run, des fichiers suivis sont modifiés dans son worktree \
                 ({}) : {}. Annulez ou commitez ces modifications, puis relancez la vérification.",
                self.worktree.slash(),
                dirty.join(", ")
            )));
        }
        db.execute(
            "INSERT OR REPLACE INTO run_verifications (run_id, tree, gates, at) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.run,
                self.tree,
                serde_json::to_string(&enabled)?,
                chrono::Utc::now().timestamp()
            ],
        )
        .map_err(sql)?;
        Ok(None)
    }
}

/// État du run ouvert du dépôt `repo`, à prendre sous [`run_lock`].
pub(crate) fn snapshot(root: &Path, repo: &str) -> Result<Snapshot> {
    let run = open_run(&open_db(root)?, repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    Snapshot::take(run.id, &run_worktree(root, repo, run.number))
}

/// Gates activées qui n'ont pas réussi sur l'arbre du run.
fn missing(root: &Path, db: &Connection, run: &RunRow) -> Result<Vec<String>> {
    let dir = crate::tasks::repo_dir(root, &run.repo);
    let mut wanted = gates::load(&dir)?.gates;
    wanted.retain(|g| g.enabled);
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let (workdir, sub) = repo_paths(root, &run.repo)?;
    let repo = Repository::open(&workdir)?;
    let head = repo
        .find_branch(&run.branch, git2::BranchType::Local)?
        .get()
        .peel_to_commit()?;
    let proven: Option<String> = db
        .query_row(
            "SELECT gates FROM run_verifications WHERE run_id = ?1 AND tree = ?2",
            params![run.id, head.tree_id().to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    let proven: Vec<Gate> = proven.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    wanted.retain(|g| !proven.contains(g));
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    // Tâche vérifiée à son intégration, dernière du run : ses résultats valent pour lui (seule
    // trace d'un run ouvert avant cette table).
    let results: Option<String> = db
        .query_row(
            "SELECT results FROM run_items
             WHERE run_id = ?1 AND sha = ?2 AND status = 'integrated' AND results IS NOT NULL LIMIT 1",
            params![run.id, head.id().to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    let results: Vec<GateResult> = results.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    let cwd = run_cwd(&run_worktree(root, &run.repo, run.number), &sub);
    let vars = WorktreeVars::run(&cwd, run.number, &dir);
    wanted.retain(|g| {
        let command = g.expanded(&vars).command;
        !results
            .iter()
            .any(|r| r.passed && r.name == g.name && r.command == command)
    });
    Ok(wanted.into_iter().map(|g| g.name).collect())
}

/// L'arbre du run ouvert a-t-il déjà passé toutes les gates activées ?
pub(crate) fn is_verified(root: &Path, repo: &str) -> Result<bool> {
    let db = open_db(root)?;
    let run = open_run(&db, repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    Ok(missing(root, &db, &run)?.is_empty())
}

/// Raison de refuser la fusion d'un run pas entièrement vérifié (`None` : il l'est).
pub(super) fn unverified(root: &Path, db: &Connection, run: &RunRow) -> Result<Option<String>> {
    let missing = missing(root, db, run)?;
    if missing.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "fusion refusée : l'état actuel de {} n'a pas passé toutes les vérifications activées (manque : {}). \
         Lance la vérification du run (outil run_verify), ou relance le nœud de vérification finale du graphe, \
         puis fusionne. Une vérification déjà en échec sur la base du run se déclare avec `baseline = true` \
         dans .ideuh/gates.toml.",
        run.branch,
        missing.join(", ")
    )))
}

/// Prend une place de vérification, puis le run, sans l'attendre place en main : le run n'est
/// jamais tenu pendant l'attente d'une place, les intégrations sans gate passent. `None` : annulée.
pub(crate) fn slot_then_run<'a>(
    lock: &'a Mutex<()>,
    max: usize,
    owner: &Owner,
    cancel: &Cancel,
    mut waiting: impl FnMut(&str),
) -> Option<(SlotGuard<'static>, MutexGuard<'a, ()>)> {
    loop {
        // Annulée pendant l'attente d'une place : elle renonce sans prendre la file.
        let slot = crate::tasks::SLOTS.acquire_unless(
            max,
            owner.clone(),
            || {
                gates::stop_unowned_scopes();
            },
            |holders| waiting(holders),
            || cancel.requested(),
        )?;
        match lock.try_lock() {
            Ok(guard) => return Some((slot, guard)),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some((slot, e.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => drop(slot),
        }
        if cancel.requested() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Vérification du run demandée hors d'un graphe : en cours, ou son dernier résultat (gardé
/// jusqu'à la fermeture d'IDEuh).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunVerification {
    pub running: bool,
    pub passed: bool,
    pub message: String,
    /// Rapport des gates (Markdown) ; vide si rien n'a tourné.
    pub report: String,
}

impl RunVerification {
    fn ended(passed: bool, message: impl Into<String>, report: String) -> Self {
        Self {
            running: false,
            passed,
            message: message.into(),
            report,
        }
    }
}

/// Dernière vérification demandée, par projet et dépôt.
type Verifications = HashMap<(PathBuf, String), RunVerification>;
static VERIFICATIONS: LazyLock<Mutex<Verifications>> = LazyLock::new(Default::default);

pub fn run_verification(root: &Path, repo: &str) -> Option<RunVerification> {
    let all = VERIFICATIONS.lock().unwrap();
    all.get(&(root.to_path_buf(), repo.to_string())).cloned()
}

/// Projets et dépôts dont le run est en cours de vérification, hors graphe.
fn verifying() -> Vec<(PathBuf, String)> {
    let all = VERIFICATIONS.lock().unwrap();
    all.iter().filter(|(_, v)| v.running).map(|(k, _)| k.clone()).collect()
}

pub(crate) fn verifying_roots() -> Vec<PathBuf> {
    verifying().into_iter().map(|(root, _)| root).collect()
}

pub(super) fn refuse_verifying(root: &Path, repo: &str) -> Result<()> {
    if run_verification(root, repo).is_some_and(|v| v.running) {
        return Err(Error::msg("la vérification du run est en cours"));
    }
    Ok(())
}

/// Clé de la vérification du run dans le registre des vérifications.
fn key(root: &Path, repo: &str) -> String {
    format!("{}#run-{repo}", root.slash())
}

/// Annule les vérifications de run demandées dans ce projet.
pub(super) fn cancel_all(root: &Path) {
    for (_, repo) in verifying().into_iter().filter(|(r, _)| r == root) {
        crate::tasks::verify::task_verify_cancel(key(root, &repo));
    }
}

/// Annule celle du dépôt `repo` et attend sa sortie : son worktree va disparaître.
pub(super) fn stop(root: &Path, repo: &str) -> Result<()> {
    if refuse_verifying(root, repo).is_err() && !crate::tasks::verify::cancel_and_wait(&[key(root, repo)], STOP_WAIT) {
        return Err(Error::msg(
            "la vérification du run s'arrête : réessayez dans un instant",
        ));
    }
    Ok(())
}

/// Vérification marquée en cours ; son résultat est écrit à la sortie, même sur panique.
pub(crate) struct Verifying {
    key: (PathBuf, String),
    result: RunVerification,
}

impl Verifying {
    fn start(root: &Path, repo: &str) -> Result<Self> {
        let run = open_run(&open_db(root)?, repo)?;
        if !run.is_some_and(|r| run_worktree(root, repo, r.number).is_dir()) {
            return Err(Error::msg("aucun run ouvert"));
        }
        let key = (root.to_path_buf(), repo.to_string());
        let mut all = VERIFICATIONS.lock().unwrap();
        let entry = all.entry(key.clone()).or_default();
        if entry.running {
            return Err(Error::msg("la vérification du run est déjà en cours"));
        }
        *entry = RunVerification {
            running: true,
            ..Default::default()
        };
        Ok(Self {
            key,
            result: RunVerification::ended(false, "vérification interrompue", String::new()),
        })
    }

    /// Mène la vérification ; l'interface est prévenue au début et à la fin.
    fn conduct(mut self, core: &Core) -> RunVerification {
        let (root, repo) = self.key.clone();
        let changed = || crate::tabs::emit_project(core, &root, ProjectEvent::TasksQueue);
        changed();
        let _patient = crate::tasks::patient();
        let result = verify_open(&root, &repo, &core.settings.get().tasks)
            .unwrap_or_else(|e| RunVerification::ended(false, e.to_string(), String::new()));
        self.result = result.clone();
        drop(self);
        changed();
        result
    }
}

impl Drop for Verifying {
    fn drop(&mut self) {
        let mut all = VERIFICATIONS.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(self.key.clone(), std::mem::take(&mut self.result));
    }
}

/// Passe toutes les gates activées sur le run ouvert, sauf si son arbre les a déjà passées. Bloquant.
fn verify_open(root: &Path, repo: &str, cfg: &crate::settings::Tasks) -> Result<RunVerification> {
    let _lease = crate::lease::ensure(root)?;
    let key = key(root, repo);
    let registration = crate::tasks::verify::Registration::with(&key, Cancel::new());
    let cancel = registration.cancel.clone();
    if is_verified(root, repo)? {
        let message = "l'état du run a déjà passé toutes les vérifications activées";
        return Ok(RunVerification::ended(true, message, String::new()));
    }
    let (cwd, vars, base) = open_prepared(root, repo, cfg)?;
    let config = gates::load(&crate::tasks::repo_dir(root, repo))?;
    let lock = run_lock(root);
    let owner = Owner {
        key: Some(key),
        ..Owner::what("vérification du run")
    };
    let Some((_slot, _guard)) = slot_then_run(&lock, cfg.test_slots(), &owner, &cancel, |_| {}) else {
        return Err(Error::Cancelled);
    };
    let before = snapshot(root, repo)?;
    let results =
        crate::tasks::baseline::run_gates(root, &cwd, &config.gates, &vars, cfg, &cancel, &base, None, |_| {})?;
    let report = gates::report("vérification du run", &results);
    if !results.iter().all(|r| r.passed) {
        let message = format!("vérifications en échec : {}", gates::failed_summary(&results));
        return Ok(RunVerification::ended(false, message, report));
    }
    Ok(match before.prove(&open_db(root)?, &config.gates, &results)? {
        Some(why) => RunVerification::ended(false, why, report),
        None => RunVerification::ended(true, "toutes les vérifications activées ont réussi", report),
    })
}

/// Vérifie le run ouvert du dépôt `repo`, à la demande de l'utilisateur : toutes les gates
/// activées, pour permettre sa fusion.
pub async fn run_verify(core: &Core, root: &str, repo: Option<String>) -> Result<RunVerification> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || Ok(Verifying::start(&root, &repo.unwrap_or_default())?.conduct(&core))).await
}

/// Comme [`run_verify`], sans attendre : le résultat se lit avec [`run_verification`].
pub(crate) fn spawn_verify(core: &Core, root: &Path, repo: &str) -> Result<()> {
    let started = Verifying::start(root, repo)?;
    let core = core.clone();
    std::thread::spawn(move || started.conduct(&core));
    Ok(())
}

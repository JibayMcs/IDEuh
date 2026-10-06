//! Tâches parallèles (palier 1 de l'orchestrateur) : une tâche réunit une branche
//! `agent/<slug>`, un worktree `.agent-worktrees/<slug>`, une session Claude et son environnement.
//! Plusieurs Claude travaillent ainsi en même temps sans jamais partager de dossier de
//! travail (index Git, fichiers générés, verrous de dépendances…).
//!
//! Palier 2 : vérification par les gates (gates.rs) dans le worktree, et boucle de
//! réparation (rapport transmis à l'agent, tentatives limitées, puis décision humaine).
//!
//! État persisté dans `.ideuh/ideuh.db` (SQLite). `.agent-worktrees/` est exclu de Git ;
//! `.ideuh/` porte son propre `.gitignore` qui ne garde que `gates.toml` (versionnable).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use git2::{BranchType, Delta, DiffOptions, Oid, Repository, StatusOptions};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::error::{Error, Result, blocking};
use crate::gates::{self, GateResult, Slots};
use crate::git::{ChangeKind, CommitFile};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::guard;
use crate::process::{Cancel, Run};
use crate::settings::SettingsState;

/// Dossier des worktrees des agents, à la racine du projet.
pub const WORKTREES_DIR: &str = ".agent-worktrees";
/// Dossier d'état d'IDEuh dans le projet (base SQLite, gates…).
pub const STATE_DIR: &str = ".ideuh";
const BRANCH_PREFIX: &str = "agent/";
/// Rapports de vérification lus par l'agent, dans son worktree (exclus de Git).
const REPORTS_DIR: &str = ".ideuh-reports";

/// Niveau d'autonomie de la session Claude d'une tâche.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Autonomy {
    /// `--permission-mode auto` + bac à sable de Claude Code (fichiers limités au worktree).
    Auto,
    /// `--permission-mode acceptEdits` : les commandes restent soumises à accord.
    Edits,
    /// Options du mode Bypass des réglages : aucune restriction.
    Bypass,
}

impl Autonomy {
    fn as_str(self) -> &'static str {
        match self {
            Autonomy::Auto => "auto",
            Autonomy::Edits => "edits",
            Autonomy::Bypass => "bypass",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "edits" => Autonomy::Edits,
            "bypass" => Autonomy::Bypass,
            _ => Autonomy::Auto,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TaskRow {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) base_branch: Option<String>,
    pub(crate) base_sha: String,
    pub(crate) model: Option<String>,
    pub(crate) autonomy: Autonomy,
    pub(crate) session_id: String,
    pub(crate) created_at: i64,
    /// Tentatives de réparation après une vérification en échec.
    pub(crate) attempts: u32,
    /// Tentatives épuisées : la suite revient à l'utilisateur.
    pub(crate) needs_human: bool,
}

/// Dernière vérification d'une tâche.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifySummary {
    pub at: i64,
    pub passed: bool,
    /// Gates en échec.
    pub failed: Vec<String>,
    /// Le worktree n'a pas bougé depuis : le résultat vaut toujours.
    pub current: bool,
}

/// Tâche et son état Git du moment, pour l'interface.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInfo {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub prompt: String,
    pub branch: String,
    /// Dossier de travail de la session (le worktree, ou le sous-dossier du projet dedans).
    pub cwd: String,
    pub worktree: String,
    pub base_branch: Option<String>,
    pub base_sha: String,
    pub model: Option<String>,
    pub autonomy: Autonomy,
    pub session_id: String,
    pub created_at: i64,
    /// Le worktree existe toujours sur le disque.
    pub exists: bool,
    /// Fichiers modifiés et non commités dans le worktree.
    pub uncommitted: usize,
    /// Commits de la branche depuis la base.
    pub ahead: usize,
    /// La branche est entièrement intégrée à la branche courante du projet.
    pub merged: bool,
    /// Claude a déjà enregistré un transcript (la session sera reprise).
    pub started: bool,
    pub attempts: u32,
    pub needs_human: bool,
    pub verification: Option<VerifySummary>,
    pub review: Option<crate::reviewer::ReviewSummary>,
    /// Graphe de l'orchestrateur qui pilote la tâche, et son nœud (état compris).
    pub graph: Option<GraphLink>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphLink {
    pub graph_id: i64,
    pub node_id: String,
    pub state: crate::orchestrator::NodeState,
}

// ---------------------------------------------------------------------------
// Base de données
// ---------------------------------------------------------------------------

/// Racine du dépôt et chemin du projet dans le dépôt (vide si le projet est la racine).
pub(crate) fn repo_paths(root: &Path) -> Result<(PathBuf, PathBuf)> {
    let repo = Repository::discover(root).map_err(|_| Error::msg("les tâches parallèles demandent un dépôt Git"))?;
    let workdir = repo
        .workdir()
        .ok_or_else(|| Error::msg("dépôt sans copie de travail"))?
        .canonicalize()?;
    let sub = root
        .canonicalize()?
        .strip_prefix(&workdir)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok((workdir, sub))
}

/// Crée `.ideuh/` avec son `.gitignore` : tout y est local sauf `gates.toml`.
pub fn ensure_state_dir(root: &Path) -> Result<PathBuf> {
    let dir = root.join(STATE_DIR);
    std::fs::create_dir_all(&dir)?;
    let ignore = dir.join(".gitignore");
    match std::fs::read_to_string(&ignore) {
        Err(_) => std::fs::write(
            &ignore,
            "# État local d'IDEuh (base des tâches, journaux) : seuls gates.toml et les modèles de\n\
             # graphes (templates/) sont versionnés.\n*\n!gates.toml\n!templates/\n!templates/*.json\n",
        )?,
        // Fichier d'une version précédente : les modèles de graphes deviennent versionnables.
        Ok(text) if !text.contains("templates") => {
            std::fs::write(&ignore, format!("{}!templates/\n!templates/*.json\n", text))?
        }
        Ok(_) => {}
    }
    Ok(dir)
}

/// Schéma de la base, par version (`PRAGMA user_version`) : chaque étape part de la précédente.
const MIGRATIONS: [&str; 6] = [
    "CREATE TABLE IF NOT EXISTS tasks (
             id TEXT PRIMARY KEY,
             slug TEXT NOT NULL UNIQUE,
             title TEXT NOT NULL,
             prompt TEXT NOT NULL,
             base_branch TEXT,
             base_sha TEXT NOT NULL,
             model TEXT,
             autonomy TEXT NOT NULL,
             session_id TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             removed_at INTEGER
     );",
    "ALTER TABLE tasks ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN needs_human INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE verifications (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         passed INTEGER NOT NULL,
         results TEXT NOT NULL
     );
     CREATE INDEX verifications_task ON verifications (task_id, id);",
    "CREATE TABLE reviews (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         model TEXT NOT NULL,
         review TEXT NOT NULL
     );
     CREATE INDEX reviews_task ON reviews (task_id, id);",
    "CREATE TABLE runs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         number INTEGER NOT NULL,
         branch TEXT NOT NULL,
         target TEXT NOT NULL,
         base_sha TEXT NOT NULL,
         status TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         closed_at INTEGER
     );
     CREATE TABLE run_items (
         run_id INTEGER NOT NULL,
         task_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         status TEXT NOT NULL,
         message TEXT,
         results TEXT,
         sha TEXT,
         updated_at INTEGER NOT NULL,
         PRIMARY KEY (run_id, task_id)
     );",
    "CREATE TABLE graphs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         title TEXT NOT NULL,
         objective TEXT NOT NULL,
         summary TEXT NOT NULL,
         status TEXT NOT NULL,
         config TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         message TEXT
     );
     CREATE TABLE graph_nodes (
         graph_id INTEGER NOT NULL,
         node_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         spec TEXT NOT NULL,
         model TEXT,
         state TEXT NOT NULL,
         attempts INTEGER NOT NULL DEFAULT 0,
         message TEXT,
         task_id TEXT,
         PRIMARY KEY (graph_id, node_id)
     );
     CREATE TABLE graph_events (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         graph_id INTEGER NOT NULL,
         node_id TEXT,
         at INTEGER NOT NULL,
         kind TEXT NOT NULL,
         text TEXT NOT NULL
     );
     CREATE INDEX graph_events_graph ON graph_events (graph_id, id);",
    "ALTER TABLE graph_nodes ADD COLUMN output TEXT;
     ALTER TABLE graph_nodes ADD COLUMN x REAL;
     ALTER TABLE graph_nodes ADD COLUMN y REAL;",
];

pub(crate) fn open_db(root: &Path) -> Result<Connection> {
    let dir = ensure_state_dir(root)?;
    crate::git::exclude_locally(root, WORKTREES_DIR)?;
    let mut db = Connection::open(dir.join("ideuh.db")).map_err(sql)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")
        .map_err(sql)?;
    let version: usize = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(sql)?;
    for (i, step) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = db.transaction().map_err(sql)?;
        tx.execute_batch(step).map_err(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))
            .map_err(sql)?;
        tx.commit().map_err(sql)?;
    }
    Ok(db)
}

pub(crate) fn sql(e: rusqlite::Error) -> Error {
    Error::msg(format!("base des tâches : {e}"))
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: r.get("id")?,
        slug: r.get("slug")?,
        title: r.get("title")?,
        prompt: r.get("prompt")?,
        base_branch: r.get("base_branch")?,
        base_sha: r.get("base_sha")?,
        model: r.get("model")?,
        autonomy: Autonomy::parse(&r.get::<_, String>("autonomy")?),
        session_id: r.get("session_id")?,
        created_at: r.get("created_at")?,
        attempts: r.get("attempts")?,
        needs_human: r.get("needs_human")?,
    })
}

pub(crate) fn find(db: &Connection, id: &str) -> Result<TaskRow> {
    db.query_row(
        "SELECT * FROM tasks WHERE id = ?1 AND removed_at IS NULL",
        [id],
        read_row,
    )
    .optional()
    .map_err(sql)?
    .ok_or_else(|| Error::msg("tâche introuvable"))
}

// ---------------------------------------------------------------------------
// Création
// ---------------------------------------------------------------------------

/// « Corriger le défilement de l'éditeur » → `corriger-le-defilement-de-l-editeur`.
pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().flat_map(|c| fold_accent(c).chars().collect::<Vec<_>>()) {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "tache".into() } else { out }
}

fn fold_accent(c: char) -> String {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'À' | 'Â' | 'Ä' | 'Á' => "a".into(),
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => "e".into(),
        'î' | 'ï' | 'í' | 'Î' | 'Ï' => "i".into(),
        'ô' | 'ö' | 'ó' | 'Ô' | 'Ö' => "o".into(),
        'ù' | 'û' | 'ü' | 'ú' | 'Ù' | 'Û' | 'Ü' => "u".into(),
        'ç' | 'Ç' => "c".into(),
        'œ' | 'Œ' => "oe".into(),
        'æ' | 'Æ' => "ae".into(),
        _ => c.to_string(),
    }
}

/// Slug libre : ni tâche, ni branche, ni dossier existants du même nom.
fn unique_slug(db: &Connection, repo: &Repository, root: &Path, base: &str) -> Result<String> {
    for n in 1.. {
        let slug = if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        };
        let taken_db: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE slug = ?1)", [&slug], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        let taken_branch = repo
            .find_branch(&format!("{BRANCH_PREFIX}{slug}"), BranchType::Local)
            .is_ok();
        let taken_dir = root.join(WORKTREES_DIR).join(&slug).exists();
        if !taken_db && !taken_branch && !taken_dir {
            return Ok(slug);
        }
    }
    unreachable!()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTask {
    pub title: String,
    pub prompt: String,
    /// Branche ou révision de départ ; vide = HEAD du projet.
    pub base: Option<String>,
    pub model: Option<String>,
    pub autonomy: Autonomy,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    pub task: TaskInfo,
    /// Préparation de l'environnement (dépendances partagées ou non…).
    pub notes: Vec<String>,
}

#[tauri::command]
pub async fn task_create(root: String, task: NewTask, app: AppHandle) -> Result<Created> {
    let root = guard::check(&app, &root)?;
    blocking(move || create(&root, task)).await
}

pub fn create(root: &Path, new: NewTask) -> Result<Created> {
    let title = new.title.trim().to_string();
    if title.is_empty() {
        return Err(Error::msg("titre de tâche vide"));
    }
    let (workdir, sub) = repo_paths(root)?;
    let repo = Repository::open(&workdir)?;
    let base = new.base.as_deref().map(str::trim).filter(|b| !b.is_empty());
    let base_sha = match base {
        Some(b) => repo.revparse_single(b)?.peel_to_commit()?.id(),
        None => repo
            .head()
            .ok()
            .and_then(|h| h.target())
            .ok_or_else(|| Error::msg("dépôt sans commit : faites un premier commit avant de créer une tâche"))?,
    };
    let base_branch = base.map(String::from).or_else(|| {
        repo.head()
            .ok()
            .filter(|h| h.is_branch())
            .and_then(|h| h.shorthand().ok().map(String::from))
    });

    let db = open_db(root)?;
    let slug = unique_slug(&db, &repo, root, &slugify(&title))?;
    let branch = format!("{BRANCH_PREFIX}{slug}");
    let worktree = root.join(WORKTREES_DIR).join(&slug);
    std::fs::create_dir_all(root.join(WORKTREES_DIR))?;
    let wt = worktree.to_string_lossy().into_owned();
    git(
        &workdir,
        &["worktree", "add", "-b", &branch, &wt, &base_sha.to_string()],
        LOCAL_TIMEOUT,
    )?;

    let notes = prepare_dependencies(root, &worktree, &sub);
    let row = TaskRow {
        id: uuid::Uuid::new_v4().to_string(),
        slug,
        title,
        prompt: new.prompt.trim().to_string(),
        base_branch,
        base_sha: base_sha.to_string(),
        model: new.model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()),
        autonomy: new.autonomy,
        session_id: uuid::Uuid::new_v4().to_string(),
        created_at: chrono::Utc::now().timestamp(),
        attempts: 0,
        needs_human: false,
    };
    db.execute(
        "INSERT INTO tasks (id, slug, title, prompt, base_branch, base_sha, model, autonomy, session_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            row.id,
            row.slug,
            row.title,
            row.prompt,
            row.base_branch,
            row.base_sha,
            row.model,
            row.autonomy.as_str(),
            row.session_id,
            row.created_at
        ],
    )
    .map_err(sql)?;
    Ok(Created {
        task: info(&db, root, (&workdir, &sub), &row),
        notes,
    })
}

/// Dépendances partagées quand c'est sûr : `node_modules` du projet repris (liens physiques,
/// sans copie de données) tant que le fichier de verrou est identique ; sinon l'agent devra
/// installer. Le cache de compilation Rust est partagé via sccache s'il est installé.
pub(crate) fn prepare_dependencies(root: &Path, worktree: &Path, sub: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    // Le projet peut être un sous-dossier du dépôt : même chemin relatif dans le worktree.
    let target = worktree.join(sub);
    let modules = root.join("node_modules");
    if modules.is_dir() {
        let lock = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock"]
            .into_iter()
            .find(|l| root.join(l).is_file());
        let same = lock.is_some_and(|l| std::fs::read(root.join(l)).ok() == std::fs::read(target.join(l)).ok());
        if same {
            let mut cmd = std::process::Command::new("cp");
            cmd.args(["-al", &modules.to_string_lossy(), &target.to_string_lossy()]);
            match Run::new("cp", std::time::Duration::from_secs(300)).exec(cmd) {
                Ok(_) => notes.push("node_modules partagé (liens physiques)".into()),
                Err(e) => notes.push(format!("node_modules non partagé : {e}")),
            }
        } else {
            notes.push("node_modules à installer dans la tâche (fichier de verrou absent ou différent)".into());
        }
    }
    if root.join("Cargo.toml").is_file() || root.join("src-tauri/Cargo.toml").is_file() {
        notes.push(if find_in_path("sccache").is_some() {
            "Rust : cache de compilation partagé (sccache)".into()
        } else {
            "Rust : compilation complète dans la tâche (installer sccache pour partager le cache)".into()
        });
    }
    notes
}

/// Outil du PATH, ou des dossiers d'outils de l'utilisateur : une application lancée depuis
/// le bureau n'hérite pas forcément de `~/.cargo/bin` ni de `~/.local/bin`.
pub(crate) fn find_in_path(program: &str) -> Option<PathBuf> {
    let user_dirs = dirs::home_dir()
        .map(|h| vec![h.join(".cargo/bin"), h.join(".local/bin")])
        .unwrap_or_default();
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(user_dirs)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

// ---------------------------------------------------------------------------
// Liste et état
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn task_list(root: String, app: AppHandle) -> Result<Vec<TaskInfo>> {
    let root = guard::check(&app, &root)?;
    blocking(move || list(&root)).await
}

pub fn list(root: &Path) -> Result<Vec<TaskInfo>> {
    // Pas encore de base (ni de tâche) : rien à créer pour une simple lecture.
    if !root.join(STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let mut stmt = db
        .prepare("SELECT * FROM tasks WHERE removed_at IS NULL ORDER BY created_at")
        .map_err(sql)?;
    let rows = stmt
        .query_map([], read_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    Ok(rows.iter().map(|row| info(&db, root, (&workdir, &sub), row)).collect())
}

pub(crate) fn info(db: &Connection, root: &Path, (workdir, sub): (&Path, &Path), row: &TaskRow) -> TaskInfo {
    let worktree = root.join(WORKTREES_DIR).join(&row.slug);
    // Pas de `/` final quand le projet est la racine du dépôt : Claude range ses transcripts
    // sous le chemin exact du dossier, une barre en trop et la session ne serait pas retrouvée.
    let cwd = if sub.as_os_str().is_empty() {
        worktree.clone()
    } else {
        worktree.join(sub)
    };
    let branch = format!("{BRANCH_PREFIX}{}", row.slug);
    let (mut uncommitted, mut ahead, mut merged) = (0, 0, false);
    if let Ok(wt) = Repository::open(&worktree) {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(false)
            .include_ignored(false);
        uncommitted = wt.statuses(Some(&mut opts)).map(|s| s.len()).unwrap_or(0);
    }
    if let (Ok(repo), Ok(base)) = (Repository::open(workdir), Oid::from_str(&row.base_sha))
        && let Some(tip) = repo
            .find_branch(&branch, BranchType::Local)
            .ok()
            .and_then(|b| b.get().target())
    {
        ahead = repo.graph_ahead_behind(tip, base).map(|(a, _)| a).unwrap_or(0);
        let head = repo.head().ok().and_then(|h| h.target());
        merged = ahead > 0 && head.is_some_and(|h| h == tip || repo.graph_descendant_of(h, tip).unwrap_or(false));
    }
    let started = crate::conversations::transcript_path(&cwd, &row.session_id).is_some_and(|p| p.exists());
    let print = fingerprint(&worktree);
    let verification = last_verification(db, &row.id).ok().flatten().map(|v| VerifySummary {
        at: v.at,
        passed: v.passed,
        failed: v.results.iter().filter(|r| !r.passed).map(|r| r.name.clone()).collect(),
        current: print.as_ref().is_some_and(|f| *f == v.fingerprint),
    });
    let review = crate::reviewer::summary(db, &row.id, print.as_deref());
    let graph = db
        .query_row(
            "SELECT graph_id, node_id, state FROM graph_nodes WHERE task_id = ?1",
            [&row.id],
            |r| {
                Ok(GraphLink {
                    graph_id: r.get(0)?,
                    node_id: r.get(1)?,
                    state: r.get(2)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten();
    TaskInfo {
        id: row.id.clone(),
        slug: row.slug.clone(),
        title: row.title.clone(),
        prompt: row.prompt.clone(),
        branch,
        cwd: cwd.to_string_lossy().into_owned(),
        worktree: worktree.to_string_lossy().into_owned(),
        base_branch: row.base_branch.clone(),
        base_sha: row.base_sha.clone(),
        model: row.model.clone(),
        autonomy: row.autonomy,
        session_id: row.session_id.clone(),
        created_at: row.created_at,
        exists: worktree.is_dir(),
        uncommitted,
        ahead,
        merged,
        started,
        attempts: row.attempts,
        needs_human: row.needs_human,
        verification,
        review,
        graph,
    }
}

/// Fichiers modifiés par la tâche depuis sa base : commits de la branche et travail en
/// cours (non commité, nouveaux fichiers compris).
#[tauri::command]
pub async fn task_files(root: String, id: String, app: AppHandle) -> Result<Vec<CommitFile>> {
    let root = guard::check(&app, &root)?;
    blocking(move || files(&root, &id)).await
}

pub fn files(root: &Path, id: &str) -> Result<Vec<CommitFile>> {
    let db = open_db(root)?;
    let row = find(&db, id)?;
    changed_files(&root.join(WORKTREES_DIR).join(&row.slug), &row.base_sha)
}

/// Fichiers d'un worktree modifiés depuis une révision (commits et travail en cours).
pub(crate) fn changed_files(worktree: &Path, base_sha: &str) -> Result<Vec<CommitFile>> {
    let wt = Repository::open(worktree)?;
    let base = wt.find_commit(Oid::from_str(base_sha)?)?.tree()?;
    let mut opts = DiffOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    let mut diff = wt.diff_tree_to_workdir_with_index(Some(&base), Some(&mut opts))?;
    diff.find_similar(Some(git2::DiffFindOptions::new().renames(true)))?;
    let abs = |p: &Path| worktree.join(p).to_string_lossy().into_owned();
    let mut out: Vec<CommitFile> = diff
        .deltas()
        .filter_map(|d| {
            let path = d.new_file().path().or(d.old_file().path())?;
            let kind = match d.status() {
                Delta::Added | Delta::Untracked | Delta::Copied => ChangeKind::Added,
                Delta::Deleted => ChangeKind::Deleted,
                Delta::Renamed => ChangeKind::Renamed,
                _ => ChangeKind::Modified,
            };
            Some(CommitFile {
                path: abs(path),
                rel_path: path.to_string_lossy().into_owned(),
                old_path: (kind == ChangeKind::Renamed)
                    .then(|| d.old_file().path().map(abs))
                    .flatten(),
                kind,
            })
        })
        .collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Vérification et réparation
// ---------------------------------------------------------------------------

pub(crate) struct Verification {
    pub(crate) at: i64,
    pub(crate) fingerprint: String,
    pub(crate) passed: bool,
    pub(crate) results: Vec<GateResult>,
}

pub(crate) fn last_verification(db: &Connection, task_id: &str) -> Result<Option<Verification>> {
    db.query_row(
        "SELECT at, fingerprint, passed, results FROM verifications WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
        [task_id],
        |r| {
            Ok(Verification {
                at: r.get(0)?,
                fingerprint: r.get(1)?,
                passed: r.get(2)?,
                results: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
            })
        },
    )
    .optional()
    .map_err(sql)
}

/// Empreinte de l'état du worktree (HEAD, et chemin, taille et date des fichiers modifiés) :
/// une vérification automatique est inutile tant qu'elle ne change pas.
pub(crate) fn fingerprint(worktree: &Path) -> Option<String> {
    let repo = Repository::open(worktree).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    repo.head()
        .ok()
        .and_then(|h| h.target())
        .map(|o| o.to_string())
        .hash(&mut hasher);
    let mut opts = StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    let mut entries: Vec<(String, u64, u128)> = repo
        .statuses(Some(&mut opts))
        .ok()?
        .iter()
        .filter_map(|e| {
            let path = e.path().ok()?.to_string();
            let meta = std::fs::metadata(worktree.join(&path)).ok();
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            Some((path, meta.map_or(0, |m| m.len()), modified))
        })
        .collect();
    entries.sort();
    entries.hash(&mut hasher);
    Some(format!("{:016x}", hasher.finish()))
}

/// Vérifications en cours, annulables par tâche.
static RUNNING: LazyLock<Mutex<HashMap<String, Arc<Cancel>>>> = LazyLock::new(Default::default);
/// Vérifications simultanées, toutes tâches confondues.
pub(crate) static SLOTS: Slots = Slots::new();

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyOptions {
    /// Lancée automatiquement (fin de tour de l'agent) : ignorée si rien n'a changé.
    pub auto: bool,
    /// En cas d'échec, préparer le rapport pour l'agent (dans la limite des tentatives).
    pub repair: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyOutcome {
    /// Rien n'a changé depuis la dernière vérification : résultat repris tel quel.
    pub skipped: bool,
    pub passed: bool,
    pub results: Vec<GateResult>,
    pub attempts: u32,
    pub max_attempts: u32,
    /// Message pour l'agent : corriger d'après le rapport écrit dans son worktree.
    pub repair: Option<String>,
    pub needs_human: bool,
}

/// Progression envoyée à l'interface : gate qui démarre, `None` à la fin.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GateProgress {
    task_id: String,
    gate: Option<String>,
}

#[tauri::command]
pub async fn task_verify(
    root: String,
    id: String,
    options: VerifyOptions,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<VerifyOutcome> {
    let root = guard::check(&app, &root)?;
    let cfg = settings.get().tasks;
    blocking(move || {
        let emit = |gate: Option<&str>| {
            let _ = app.emit(
                "tasks:gate",
                GateProgress {
                    task_id: id.clone(),
                    gate: gate.map(String::from),
                },
            );
        };
        let out = verify(&root, &id, &options, &cfg, |g| emit(Some(g)));
        emit(None);
        out
    })
    .await
}

#[tauri::command]
pub fn task_verify_cancel(id: String) {
    if let Some(cancel) = RUNNING.lock().unwrap().get(&id) {
        cancel.cancel();
    }
}

pub fn verify(
    root: &Path,
    id: &str,
    opts: &VerifyOptions,
    cfg: &crate::settings::Tasks,
    progress: impl FnMut(&str),
) -> Result<VerifyOutcome> {
    verify_with(root, id, opts, cfg, &[], progress)
}

/// Comme [`verify`], avec des vérifications propres à la tâche après celles du projet
/// (commandes prévues par le Planner).
pub fn verify_with(
    root: &Path,
    id: &str,
    opts: &VerifyOptions,
    cfg: &crate::settings::Tasks,
    extra: &[gates::Gate],
    progress: impl FnMut(&str),
) -> Result<VerifyOutcome> {
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            row.title
        )));
    }
    let worktree = PathBuf::from(&task.worktree);
    let print = fingerprint(&worktree).unwrap_or_default();
    let max_attempts = cfg.max_attempts;
    if opts.auto
        && let Some(last) = last_verification(&db, id)?
        && last.fingerprint == print
    {
        return Ok(VerifyOutcome {
            skipped: true,
            passed: last.passed,
            results: last.results,
            attempts: row.attempts,
            max_attempts,
            repair: None,
            needs_human: row.needs_human,
        });
    }

    let mut all = gates::load(root)?.gates;
    all.extend_from_slice(extra);
    let cancel = Arc::new(Cancel::new());
    RUNNING.lock().unwrap().insert(id.to_string(), cancel.clone());
    let results = {
        let _slot = SLOTS.acquire(cfg.parallel_gates as usize);
        gates::run_all(Path::new(&task.cwd), &all, &build_env(), &cancel, progress)
    };
    RUNNING.lock().unwrap().remove(id);
    let results = results?;
    let passed = results.iter().all(|r| r.passed);
    db.execute(
        "INSERT INTO verifications (task_id, at, fingerprint, passed, results) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            chrono::Utc::now().timestamp(),
            print,
            passed,
            serde_json::to_string(&results)?
        ],
    )
    .map_err(sql)?;

    let (mut attempts, mut needs_human, mut repair) = (row.attempts, row.needs_human, None);
    if passed {
        (attempts, needs_human) = (0, false);
    } else if opts.repair {
        match next_attempt(&row, max_attempts) {
            Some(label) => {
                attempts += 1;
                repair = Some(write_report(&task, &results, &label)?);
            }
            None => needs_human = true,
        }
    }
    set_attempts(&db, id, attempts, needs_human)?;
    Ok(VerifyOutcome {
        skipped: false,
        passed,
        results,
        attempts,
        max_attempts,
        repair,
        needs_human,
    })
}

/// Tentative de réparation suivante (« tentative 2/3 »), ou `None` si elles sont épuisées.
pub(crate) fn next_attempt(row: &TaskRow, max: u32) -> Option<String> {
    (row.attempts < max).then(|| format!("tentative {}/{max}", row.attempts + 1))
}

pub(crate) fn set_attempts(db: &Connection, id: &str, attempts: u32, needs_human: bool) -> Result<()> {
    db.execute(
        "UPDATE tasks SET attempts = ?1, needs_human = ?2 WHERE id = ?3",
        params![attempts, needs_human, id],
    )
    .map_err(sql)?;
    Ok(())
}

/// Environnement des gates : cache de compilation Rust partagé s'il est disponible.
pub(crate) fn build_env() -> Vec<(String, String)> {
    find_in_path("sccache")
        .map(|p| vec![("RUSTC_WRAPPER".to_string(), p.to_string_lossy().into_owned())])
        .unwrap_or_default()
}

/// Écrit un rapport (`gates`, `review`…) dans le worktree, hors Git, et renvoie son chemin
/// tel que l'agent le voit (relatif au dossier de sa session quand c'est possible).
pub(crate) fn save_report(task: &TaskInfo, kind: &str, content: &str) -> Result<PathBuf> {
    let worktree = Path::new(&task.worktree);
    crate::git::exclude_locally(worktree, REPORTS_DIR)?;
    let dir = worktree.join(REPORTS_DIR);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{kind}-{}.md", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&file, content)?;
    Ok(file
        .strip_prefix(&task.cwd)
        .map(Path::to_path_buf)
        .unwrap_or(file.clone()))
}

/// Écrit le rapport des gates dans le worktree et renvoie le message pour l'agent.
fn write_report(task: &TaskInfo, results: &[GateResult], label: &str) -> Result<String> {
    let shown = save_report(task, "gates", &gates::report(&task.title, results))?;
    let failed: Vec<&str> = results.iter().filter(|r| !r.passed).map(|r| r.name.as_str()).collect();
    Ok(format!(
        "Les vérifications d'IDEuh ont échoué ({label}) : {}. Le rapport complet est dans {}. \
         Corrige la cause sans désactiver ni contourner les vérifications, relance les commandes \
         en échec pour confirmer, puis committe.",
        failed.join(", "),
        shown.display()
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationDetails {
    pub at: i64,
    pub passed: bool,
    pub results: Vec<GateResult>,
}

/// Résultats complets de la dernière vérification (sorties comprises).
#[tauri::command]
pub async fn task_verification(root: String, id: String, app: AppHandle) -> Result<Option<VerificationDetails>> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let db = open_db(&root)?;
        Ok(last_verification(&db, &id)?.map(|v| VerificationDetails {
            at: v.at,
            passed: v.passed,
            results: v.results,
        }))
    })
    .await
}

/// Rapport de la dernière vérification en échec, transmis à la demande de l'utilisateur
/// (hors du compte des tentatives automatiques).
#[tauri::command]
pub async fn task_repair_message(root: String, id: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let (workdir, sub) = repo_paths(&root)?;
        let db = open_db(&root)?;
        let row = find(&db, &id)?;
        let task = info(&db, &root, (&workdir, &sub), &row);
        let last = last_verification(&db, &id)?
            .filter(|v| !v.passed)
            .ok_or_else(|| Error::msg("aucune vérification en échec"))?;
        write_report(&task, &last.results, "à la demande")
    })
    .await
}

/// Remet à zéro les tentatives : la réparation automatique reprend.
#[tauri::command]
pub async fn task_retry(root: String, id: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        open_db(&root)?
            .execute("UPDATE tasks SET attempts = 0, needs_human = 0 WHERE id = ?1", [&id])
            .map_err(sql)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn gates_config(root: String, app: AppHandle) -> Result<gates::GatesConfig> {
    let root = guard::check(&app, &root)?;
    blocking(move || gates::load(&root)).await
}

/// Crée `.ideuh/gates.toml` d'après la détection s'il n'existe pas, et renvoie son chemin.
#[tauri::command]
pub async fn gates_edit(root: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || gates::ensure_file(&root).map(|p| p.to_string_lossy().into_owned())).await
}

// ---------------------------------------------------------------------------
// Session Claude
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub bypass: bool,
}

/// Commande de la session Claude de la tâche, dans son worktree : reprise si Claude a déjà
/// un transcript, sinon nouvelle session lancée avec la consigne.
#[tauri::command]
pub async fn task_launch(
    root: String,
    id: String,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<TaskLaunch> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || launch(&root, &id, &settings)).await
}

pub fn launch(root: &Path, id: &str, settings: &crate::settings::Settings) -> Result<TaskLaunch> {
    // Confiance au projet : couvre aussi les worktrees des tâches, qui sont dedans.
    crate::claude_cli::ensure_trusted(root, settings);
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            task.title
        )));
    }
    let mut args = if task.started {
        vec!["--resume".to_string(), row.session_id.clone()]
    } else {
        vec!["--session-id".to_string(), row.session_id.clone()]
    };
    let (options, bypass) = agent_options(&row, &task, settings, "", false)?;
    args.extend(options);
    // Première ouverture : la consigne part comme premier message de la session.
    if !task.started && !row.prompt.is_empty() {
        args.push(row.prompt.clone());
    }
    let mut env = Vec::new();
    if let Some(sccache) = find_in_path("sccache") {
        env.push(("RUSTC_WRAPPER".to_string(), sccache.to_string_lossy().into_owned()));
    }
    Ok(TaskLaunch {
        program: crate::conversations::claude_program(&settings.claude.binary)?,
        args,
        cwd: task.cwd,
        env,
        bypass,
    })
}

/// Options de Claude pour l'agent d'une tâche (modèle, autonomie, hooks, consigne système),
/// communes à la session interactive et à l'agent sans interface de l'orchestrateur.
/// `extra_prompt` complète la consigne système (critères d'acceptation…). `headless` :
/// agent sans interface, personne pour accorder une permission.
pub(crate) fn agent_options(
    row: &TaskRow,
    task: &TaskInfo,
    settings: &crate::settings::Settings,
    extra_prompt: &str,
    headless: bool,
) -> Result<(Vec<String>, bool)> {
    let mut args = Vec::new();
    if let Some(model) = &row.model {
        args.extend(["--model".to_string(), model.clone()]);
    }
    let bypass = row.autonomy == Autonomy::Bypass;
    args.extend(settings.claude.launch_args(bypass)?);
    match row.autonomy {
        // Sans interface, le mode auto refuse les écritures qu'il ne sait pas juger : les
        // modifications sont acceptées (dans le worktree), les commandes passent par le bac à sable.
        Autonomy::Auto if headless => args.extend(["--permission-mode".into(), "acceptEdits".into()]),
        Autonomy::Auto => args.extend(["--permission-mode".into(), "auto".into()]),
        Autonomy::Edits => args.extend(["--permission-mode".into(), "acceptEdits".into()]),
        Autonomy::Bypass => {}
    }
    // Hooks d'état (travaille / attend) et, en mode auto, bac à sable de Claude Code.
    let mut extra = crate::hooks::settings_value().unwrap_or_else(|| serde_json::json!({}));
    if row.autonomy == Autonomy::Auto {
        extra["sandbox"] = serde_json::json!({ "enabled": true, "autoAllowBashIfSandboxed": true });
    }
    args.extend(["--settings".to_string(), extra.to_string()]);
    let mut system = format!(
        "Tu travailles sur la tâche IDEuh « {} », dans un worktree Git dédié ({}) sur la branche {}. \
         Ne modifie rien en dehors de ce dossier.",
        row.title, task.worktree, task.branch
    );
    if extra_prompt.is_empty() {
        system += " Committe ton travail sur cette branche, avec des messages clairs, quand il est \
                   terminé : il sera ensuite fusionné dans le projet.";
    } else {
        system = format!("{system}\n\n{extra_prompt}");
    }
    args.extend(["--append-system-prompt".to_string(), system]);
    Ok((args, bypass))
}

// ---------------------------------------------------------------------------
// Fusion et suppression
// ---------------------------------------------------------------------------

/// Fusionne la branche de la tâche dans la branche courante du projet (`--no-ff`, pour que
/// l'historique garde la tâche groupée). Le travail non commité est d'abord commité.
#[tauri::command]
pub async fn task_merge(root: String, id: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || merge(&root, &id)).await
}

pub fn merge(root: &Path, id: &str) -> Result<String> {
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    let worktree = PathBuf::from(&task.worktree);
    if task.uncommitted > 0 {
        git(&worktree, &["add", "-A"], LOCAL_TIMEOUT)?;
        let msg = format!("{} (travail en cours de la tâche)", row.title);
        git(&worktree, &["commit", "-q", "-m", &msg], LOCAL_TIMEOUT)?;
    }
    let msg = format!("Tâche : {}", row.title);
    git(&workdir, &["merge", "--no-ff", "-m", &msg, &task.branch], LOCAL_TIMEOUT)?;
    git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
}

/// Supprime la tâche : worktree et branche. Sans `force`, refuse s'il reste du travail non
/// fusionné (commits ou modifications), pour ne rien perdre par erreur.
#[tauri::command]
pub async fn task_remove(root: String, id: String, force: bool, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || remove(&root, &id, force)).await
}

pub fn remove(root: &Path, id: &str, force: bool) -> Result<()> {
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    let unmerged = task.uncommitted > 0 || (task.ahead > 0 && !task.merged);
    if unmerged && !force {
        return Err(Error::msg(format!(
            "travail non fusionné dans « {} » ({} commit(s), {} fichier(s) non commité(s))",
            row.title, task.ahead, task.uncommitted
        )));
    }
    task_verify_cancel(row.id.clone());
    if task.exists {
        git(
            &workdir,
            &["worktree", "remove", "--force", &task.worktree],
            LOCAL_TIMEOUT,
        )?;
    }
    let _ = git(&workdir, &["worktree", "prune"], LOCAL_TIMEOUT);
    let _ = git(&workdir, &["branch", "-D", &task.branch], LOCAL_TIMEOUT);
    db.execute(
        "UPDATE tasks SET removed_at = ?1 WHERE id = ?2",
        params![chrono::Utc::now().timestamp(), row.id],
    )
    .map_err(sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("ideuh-tasks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo = Repository::init(&tmp).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        cfg.set_bool("commit.gpgsign", false).unwrap();
        std::fs::write(tmp.join("a.txt"), "a\n").unwrap();
        std::fs::write(tmp.join("package-lock.json"), "{}").unwrap();
        std::fs::create_dir_all(tmp.join("node_modules/dep")).unwrap();
        std::fs::write(tmp.join("node_modules/dep/index.js"), "x").unwrap();
        std::fs::write(tmp.join(".gitignore"), "node_modules/\n").unwrap();
        git(&tmp, &["add", "-A"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["commit", "-qm", "init"], LOCAL_TIMEOUT).unwrap();
        tmp
    }

    fn new(title: &str) -> NewTask {
        NewTask {
            title: title.into(),
            prompt: "Fais quelque chose".into(),
            base: None,
            model: None,
            autonomy: Autonomy::Auto,
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(
            slugify("Corriger le défilement de l'éditeur !"),
            "corriger-le-defilement-de-l-editeur"
        );
        assert_eq!(slugify("  ***  "), "tache");
        assert!(slugify(&"x".repeat(100)).len() <= 40);
    }

    #[test]
    fn task_lifecycle() {
        let root = repo();
        let created = create(&root, new("Recherche globale")).unwrap();
        let t = created.task;
        assert_eq!(t.slug, "recherche-globale");
        assert_eq!(t.branch, "agent/recherche-globale");
        assert!(Path::new(&t.worktree).join("a.txt").exists());
        // Dépendances partagées (verrou identique), sans être vues comme des modifications.
        assert!(Path::new(&t.worktree).join("node_modules/dep/index.js").exists());
        assert!(created.notes.iter().any(|n| n.contains("partagé")));
        assert_eq!((t.uncommitted, t.ahead, t.merged), (0, 0, false));

        // Le projet principal ne voit ni le worktree ni l'état d'IDEuh.
        let st = crate::git::status(&root).unwrap();
        assert!(
            st.changes.is_empty(),
            "{:?}",
            st.changes.iter().map(|c| &c.rel_path).collect::<Vec<_>>()
        );

        // Même titre : nouveau slug.
        let second = create(&root, new("Recherche globale")).unwrap().task;
        assert_eq!(second.slug, "recherche-globale-2");

        // Travail dans le worktree : visible, puis fusionné (commit automatique du reste).
        std::fs::write(Path::new(&t.worktree).join("a.txt"), "a\nb\n").unwrap();
        std::fs::write(Path::new(&t.worktree).join("neuf.txt"), "n\n").unwrap();
        let files = files(&root, &t.id).unwrap();
        let names: Vec<_> = files.iter().map(|f| (f.rel_path.as_str(), f.kind)).collect();
        assert_eq!(
            names,
            [("a.txt", ChangeKind::Modified), ("neuf.txt", ChangeKind::Added)]
        );
        assert_eq!(list(&root).unwrap()[0].uncommitted, 2);

        // Une tâche non fusionnée ne se supprime pas sans forcer.
        assert!(remove(&root, &t.id, false).is_err());
        let summary = merge(&root, &t.id).unwrap();
        assert!(summary.contains("Tâche : Recherche globale"), "{summary}");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a\nb\n");
        let after = list(&root).unwrap().into_iter().find(|x| x.id == t.id).unwrap();
        assert!(after.merged && after.uncommitted == 0, "{after:?}");

        // Fusionnée : suppression sans forcer ; worktree et branche disparaissent.
        remove(&root, &t.id, false).unwrap();
        assert!(!Path::new(&t.worktree).exists());
        let repo = Repository::open(&root).unwrap();
        assert!(repo.find_branch("agent/recherche-globale", BranchType::Local).is_err());
        assert_eq!(list(&root).unwrap().len(), 1);
        remove(&root, &second.id, true).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn verify_and_repair() {
        let root = repo();
        std::fs::create_dir_all(root.join(STATE_DIR)).unwrap();
        // Gate qui échoue tant que l'agent n'a pas créé `ok.txt`.
        std::fs::write(
            gates::gates_path(&root),
            "[[gate]]\nname = \"présence\"\ncommand = \"echo vérifie; test -f ok.txt\"\n",
        )
        .unwrap();
        let t = create(&root, new("Réparer")).unwrap().task;
        let cfg = crate::settings::Tasks::default();
        let repair = VerifyOptions {
            auto: true,
            repair: true,
        };
        let mut seen = Vec::new();
        let out = verify(&root, &t.id, &repair, &cfg, |g| seen.push(g.to_string())).unwrap();
        assert_eq!(seen, ["présence"]);
        assert!(!out.passed && !out.skipped && out.attempts == 1);
        let msg = out.repair.unwrap();
        assert!(
            msg.contains("tentative 1/3") && msg.contains(".ideuh-reports/gates-"),
            "{msg}"
        );
        // Le rapport est dans le worktree mais hors de Git.
        let listed = list(&root).unwrap();
        let info = listed.iter().find(|x| x.id == t.id).unwrap();
        assert_eq!(info.uncommitted, 0);
        let v = info.verification.as_ref().unwrap();
        assert!(!v.passed && v.current && v.failed == ["présence"]);

        // Rien n'a changé : la vérification automatique est sautée.
        let again = verify(&root, &t.id, &repair, &cfg, |_| {}).unwrap();
        assert!(again.skipped && again.attempts == 1);

        // L'agent corrige : vérification réussie, tentatives remises à zéro.
        std::fs::write(Path::new(&t.worktree).join("ok.txt"), "").unwrap();
        let fixed = verify(&root, &t.id, &repair, &cfg, |_| {}).unwrap();
        assert!(fixed.passed && fixed.attempts == 0 && fixed.repair.is_none());

        // Tentatives épuisées : la main revient à l'utilisateur.
        std::fs::remove_file(Path::new(&t.worktree).join("ok.txt")).unwrap();
        let cfg1 = crate::settings::Tasks { max_attempts: 1, ..cfg };
        let first = verify(&root, &t.id, &repair, &cfg1, |_| {}).unwrap();
        assert!(first.repair.is_some() && !first.needs_human);
        std::fs::write(Path::new(&t.worktree).join("autre.txt"), "").unwrap();
        let second = verify(&root, &t.id, &repair, &cfg1, |_| {}).unwrap();
        assert!(second.repair.is_none() && second.needs_human);

        remove(&root, &t.id, true).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launch_command() {
        let root = repo();
        let t = create(
            &root,
            NewTask {
                model: Some("sonnet".into()),
                ..new("Clavier")
            },
        )
        .unwrap()
        .task;
        let mut settings = crate::settings::Settings::default();
        // Binaire existant : la CI n'a pas Claude Code.
        settings.claude.binary = "/bin/sh".into();
        let l = launch(&root, &t.id, &settings).unwrap();
        assert_eq!(l.program, "/bin/sh");
        settings.claude.binary = "/nulle/part/claude".into();
        let err = launch(&root, &t.id, &settings).unwrap_err().to_string();
        assert!(err.contains("claude introuvable"), "{err}");
        settings.claude.binary = "/bin/sh".into();
        let l = launch(&root, &t.id, &settings).unwrap();
        assert_eq!(l.cwd, t.cwd);
        assert_eq!(
            t.cwd, t.worktree,
            "pas de / final : le transcript ne serait pas retrouvé"
        );
        assert_eq!(l.args[..2], ["--session-id".to_string(), t.session_id.clone()]);
        let joined = l.args.join(" ");
        assert!(joined.contains("--model sonnet"), "{joined}");
        assert!(joined.contains("--permission-mode auto"), "{joined}");
        assert!(joined.contains("\"sandbox\""), "{joined}");
        assert_eq!(l.args.last().unwrap(), "Fais quelque chose");
        assert!(!l.bypass);
        remove(&root, &t.id, true).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}

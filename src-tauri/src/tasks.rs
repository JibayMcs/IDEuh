//! Tâches parallèles (palier 1 de l'orchestrateur) : une tâche réunit une branche
//! `agent/<slug>`, un worktree `.agent-worktrees/<slug>`, une session Claude et son environnement.
//! Plusieurs Claude travaillent ainsi en même temps sans jamais partager de dossier de
//! travail (index Git, fichiers générés, verrous de dépendances…).
//!
//! État persisté dans `.ideuh/ideuh.db` (SQLite), exclu de Git comme `.agent-worktrees/`.

use std::path::{Path, PathBuf};

use git2::{BranchType, Delta, DiffOptions, Oid, Repository, StatusOptions};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::error::{Error, Result, blocking};
use crate::git::{ChangeKind, CommitFile};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::guard;
use crate::process::Run;
use crate::settings::SettingsState;

/// Dossier des worktrees des agents, à la racine du projet.
pub const WORKTREES_DIR: &str = ".agent-worktrees";
/// Dossier d'état d'IDEuh dans le projet (base SQLite, gates…).
pub const STATE_DIR: &str = ".ideuh";
const BRANCH_PREFIX: &str = "agent/";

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
struct TaskRow {
    id: String,
    slug: String,
    title: String,
    prompt: String,
    base_branch: Option<String>,
    base_sha: String,
    model: Option<String>,
    autonomy: Autonomy,
    session_id: String,
    created_at: i64,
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
}

// ---------------------------------------------------------------------------
// Base de données
// ---------------------------------------------------------------------------

/// Racine du dépôt et chemin du projet dans le dépôt (vide si le projet est la racine).
fn repo_paths(root: &Path) -> Result<(PathBuf, PathBuf)> {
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

fn open_db(root: &Path) -> Result<Connection> {
    let dir = root.join(STATE_DIR);
    std::fs::create_dir_all(&dir)?;
    crate::git::exclude_locally(root, STATE_DIR)?;
    crate::git::exclude_locally(root, WORKTREES_DIR)?;
    let db = Connection::open(dir.join("ideuh.db")).map_err(sql)?;
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS tasks (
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
    )
    .map_err(sql)?;
    Ok(db)
}

fn sql(e: rusqlite::Error) -> Error {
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
    })
}

fn find(db: &Connection, id: &str) -> Result<TaskRow> {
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
        task: info(root, (&workdir, &sub), &row),
        notes,
    })
}

/// Dépendances partagées quand c'est sûr : `node_modules` du projet repris (liens physiques,
/// sans copie de données) tant que le fichier de verrou est identique ; sinon l'agent devra
/// installer. Le cache de compilation Rust est partagé via sccache s'il est installé.
fn prepare_dependencies(root: &Path, worktree: &Path, sub: &Path) -> Vec<String> {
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

fn find_in_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    })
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
    let rows = stmt.query_map([], read_row).map_err(sql)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(info(root, (&workdir, &sub), &row.map_err(sql)?));
    }
    Ok(out)
}

fn info(root: &Path, (workdir, sub): (&Path, &Path), row: &TaskRow) -> TaskInfo {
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
    let worktree = root.join(WORKTREES_DIR).join(&row.slug);
    let wt = Repository::open(&worktree)?;
    let base = wt.find_commit(Oid::from_str(&row.base_sha)?)?.tree()?;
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
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(root, (&workdir, &sub), &row);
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
    if let Some(model) = &row.model {
        args.extend(["--model".to_string(), model.clone()]);
    }
    let bypass = row.autonomy == Autonomy::Bypass;
    args.extend(settings.claude.launch_args(bypass)?);
    match row.autonomy {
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
    args.extend([
        "--append-system-prompt".to_string(),
        format!(
            "Tu travailles sur la tâche IDEuh « {} », dans un worktree Git dédié ({}) sur la branche {}. \
             Ne modifie rien en dehors de ce dossier. Committe ton travail sur cette branche, avec des \
             messages clairs, quand il est terminé : il sera ensuite fusionné dans le projet.",
            row.title, task.worktree, task.branch
        ),
    ]);
    // Première ouverture : la consigne part comme premier message de la session.
    if !task.started && !row.prompt.is_empty() {
        args.push(row.prompt.clone());
    }
    let mut env = Vec::new();
    if let Some(sccache) = find_in_path("sccache") {
        env.push(("RUSTC_WRAPPER".to_string(), sccache.to_string_lossy().into_owned()));
    }
    Ok(TaskLaunch {
        program: crate::conversations::resolve_claude(&settings.claude.binary),
        args,
        cwd: task.cwd,
        env,
        bypass,
    })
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
    let task = info(root, (&workdir, &sub), &row);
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
    let task = info(root, (&workdir, &sub), &row);
    let unmerged = task.uncommitted > 0 || (task.ahead > 0 && !task.merged);
    if unmerged && !force {
        return Err(Error::msg(format!(
            "travail non fusionné dans « {} » ({} commit(s), {} fichier(s) non commité(s))",
            row.title, task.ahead, task.uncommitted
        )));
    }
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
        let settings = crate::settings::Settings::default();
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

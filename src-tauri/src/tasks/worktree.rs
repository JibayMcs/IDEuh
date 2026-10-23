//! Cycle de vie d'une tâche dans Git : création (branche `agent/<slug>` et worktree,
//! dépendances préparées), fusion dans la branche de base, suppression.

use std::path::{Path, PathBuf};

use git2::{BranchType, Repository};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use super::*;
use crate::error::{Error, Result, blocking};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::guard;
use crate::platform::Slash;
#[cfg(unix)]
use crate::process::Run;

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
    /// Outil de l'agent (Claude par défaut ; les graphes peuvent choisir Codex ou un modèle local).
    #[serde(default)]
    pub executor: Option<Executor>,
    /// Dépôt visé, relatif à la racine du projet (absent : le dépôt racine).
    #[serde(default)]
    pub repo: Option<String>,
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
    let repo_id = new.repo.clone().unwrap_or_default();
    let (workdir, sub) = repo_paths(root, &repo_id)?;
    // Dépôt imbriqué : les rapports écrits dans ses worktrees y sont exclus aussi.
    if !repo_id.is_empty() {
        crate::git::exclude_locally(&super::repo_dir(root, &repo_id), super::REPORTS_DIR)?;
    }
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
    let wt = worktree.slash();
    git(
        &workdir,
        &["worktree", "add", "-b", &branch, &wt, &base_sha.to_string()],
        LOCAL_TIMEOUT,
    )?;

    let notes = prepare_dependencies(&super::repo_dir(root, &repo_id), &worktree, &sub);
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
        executor: new.executor.unwrap_or(Executor::Claude),
        executor_session: None,
        repo: repo_id,
    };
    db.execute(
        "INSERT INTO tasks (id, slug, title, prompt, base_branch, base_sha, model, autonomy, session_id, created_at,
                            executor, repo)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
            row.created_at,
            row.executor,
            row.repo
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
            #[cfg(unix)]
            let shared = {
                let mut cmd = std::process::Command::new("cp");
                cmd.args(["-al", &modules.to_string_lossy(), &target.to_string_lossy()]);
                Run::new("cp", std::time::Duration::from_secs(300)).exec(cmd)
            };
            #[cfg(windows)]
            let shared = crate::platform::copy_tree(&modules, &target.join("node_modules"), true)
                .map_err(crate::error::Error::from);
            match shared {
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
    let dirs = crate::process::user_path()
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(user_dirs);
    crate::platform::find_in(dirs, program)
}

// ---------------------------------------------------------------------------
// Fusion et suppression
// ---------------------------------------------------------------------------

/// Issue de [`commit_work`].
#[derive(Debug, PartialEq, Eq)]
pub enum WorkCommit {
    /// Rien à commiter.
    Clean,
    /// Travail commité sur la branche de la tâche.
    Committed,
    /// Fusion en cours, résolue et indexée par l'agent : terminée par IDEuh.
    MergeFinished,
    /// Fusion en cours avec des conflits restants : rien n'est commité. Contient le message.
    Unresolved(String),
}

/// Fichiers encore en conflit dans le worktree : entrées non fusionnées de l'index, puis
/// marqueurs de conflit dans les fichiers indexés (après `git add -A`).
fn conflicts_left(wt: &Path) -> Vec<String> {
    let unmerged = git(wt, &["diff", "--name-only", "--diff-filter=U"], LOCAL_TIMEOUT).unwrap_or_default();
    let mut files: Vec<String> = unmerged.lines().map(str::to_string).collect();
    // `git add -A` est voulu ici, même si la fusion est ensuite refusée : `git grep --cached`
    // ne lit que l'index, et c'est le contenu indexé qui serait commité. Indexer le worktree
    // permet donc de voir les marqueurs exactement là où ils seraient commités. Rien n'est
    // commité ni résolu pour autant : MERGE_HEAD reste en place et la fusion reste en cours.
    if files.is_empty() && git(wt, &["add", "-A"], LOCAL_TIMEOUT).is_ok() {
        // Seuls les fichiers que la fusion apporte (du point de départ commun à MERGE_HEAD)
        // peuvent porter un marqueur de conflit : un fichier sans rapport avec elle (exemple de
        // conflit dans une documentation, fixture) ne doit jamais bloquer la tâche.
        let touched = git(wt, &["diff", "-z", "--name-only", "HEAD...MERGE_HEAD"], LOCAL_TIMEOUT).unwrap_or_default();
        let mut args = vec![
            "grep",
            "--cached",
            "-l",
            "-I",
            "-E",
            "-e",
            "^<<<<<<< ",
            "-e",
            "^>>>>>>> ",
            "--",
        ];
        // Chemins littéraux d'office (GIT_LITERAL_PATHSPECS posé par `git_cmd`).
        let specs: Vec<String> = touched
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect();
        args.extend(specs.iter().map(String::as_str));
        // `git grep` sort en erreur quand rien ne correspond : aucun marqueur.
        if !specs.is_empty() {
            let marked = git(wt, &args, LOCAL_TIMEOUT).unwrap_or_default();
            files.extend(marked.lines().map(str::to_string));
        }
    }
    files
}

/// Commite le travail laissé dans le worktree d'une tâche. Si une fusion y est en cours
/// (`MERGE_HEAD`) : terminée par `git commit --no-edit` une fois tous les conflits résolus
/// (l'agent n'a pas la signature GPG de l'utilisateur, IDEuh si) ; sinon rien n'est commité.
pub(crate) fn commit_work(wt: &Path, msg: &str) -> Result<WorkCommit> {
    let merging = git(wt, &["rev-parse", "--git-path", "MERGE_HEAD"], LOCAL_TIMEOUT)
        .map(|p| wt.join(p.trim()))
        .is_ok_and(|p| p.is_file());
    if merging {
        let left = conflicts_left(wt);
        if !left.is_empty() {
            return Ok(WorkCommit::Unresolved(format!(
                "fusion en cours avec {} fichier(s) encore en conflit, non commitée : {}",
                left.len(),
                left.join(", ")
            )));
        }
        git(wt, &["add", "-A"], LOCAL_TIMEOUT)?;
        git(wt, &["commit", "-q", "--no-edit"], LOCAL_TIMEOUT)?;
        return Ok(WorkCommit::MergeFinished);
    }
    if git(wt, &["status", "--porcelain"], LOCAL_TIMEOUT)?.trim().is_empty() {
        return Ok(WorkCommit::Clean);
    }
    git(wt, &["add", "-A"], LOCAL_TIMEOUT)?;
    git(wt, &["commit", "-q", "-m", msg], LOCAL_TIMEOUT)?;
    Ok(WorkCommit::Committed)
}

/// Fusionne la branche de la tâche dans la branche courante du projet (`--no-ff`, pour que
/// l'historique garde la tâche groupée). Le travail non commité est d'abord commité.
#[tauri::command]
pub async fn task_merge(root: String, id: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || merge(&root, &id)).await
}

pub fn merge(root: &Path, id: &str) -> Result<String> {
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    let worktree = PathBuf::from(&task.worktree);
    if task.uncommitted > 0 {
        let msg = format!("{} (travail en cours de la tâche)", row.title);
        if let WorkCommit::Unresolved(why) = commit_work(&worktree, &msg)? {
            return Err(Error::msg(why));
        }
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
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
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

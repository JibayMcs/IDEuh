//! Part récupérable d'un projet et son nettoyage. Tout est prudent : au moindre doute (base
//! illisible, nœud actif, travail non commité), l'élément est gardé.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use git2::{BranchType, Oid, Repository};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use super::walk::{Freed, walk};
use crate::error::{Error, Result};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::integration::{ItemStatus, RunStatus};
use crate::orchestrator::{GraphStatus, NodeState};
use crate::platform::Slash;
use crate::tasks::lifecycle::worktree_in_use;
use crate::tasks::storage::{SHARED_TARGET, building};
use crate::tasks::{STATE_DIR, repo_paths, worktree_dirs};

/// Un dossier de build intouché depuis ce délai est périmé.
const STALE_BUILD: Duration = Duration::from_secs(7 * 24 * 3600);
/// Un dossier plus récent n'est pas tenu pour orphelin : sa tâche est peut-être en création.
const ORPHAN_AGE: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RecoverKind {
    /// Worktree d'une tâche déjà intégrée.
    IntegratedTask,
    /// Worktree d'un run fusionné (ou abandonné).
    ClosedRun,
    /// Dossier de build périmé.
    StaleBuild,
    /// Dossier de worktree que plus aucune tâche ni aucun run ne connaît.
    Orphan,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recoverable {
    pub kind: RecoverKind,
    pub path: String,
    /// Chemin relatif au projet, pour l'affichage.
    pub label: String,
    /// Place réellement libérée (les liens physiques gardés ailleurs ne comptent pas).
    pub bytes: u64,
    /// Tâche à supprimer avec sa branche (run fusionné dans la branche de l'utilisateur).
    #[serde(skip)]
    drop_task: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningGraph {
    pub id: i64,
    pub title: String,
    pub active_nodes: usize,
}

struct Task {
    id: String,
    slug: String,
    repo: String,
}

struct Run {
    id: i64,
    repo: String,
    number: i64,
    branch: String,
    target: String,
    status: RunStatus,
}

/// Ce que la base du projet dit de ses worktrees.
#[derive(Default)]
pub(super) struct State {
    tasks: Vec<Task>,
    /// Tâches supprimées, par nom de dossier : leur nœud peut tourner encore.
    removed: HashMap<String, String>,
    runs: Vec<Run>,
    /// Éléments intégrés : (run, tâche).
    integrated: Vec<(i64, String)>,
    /// Tâches d'un nœud pas terminé (actif, bloqué, en attente…).
    open_tasks: HashSet<String>,
    pub(super) running: Vec<RunningGraph>,
    /// Un nœud travaille quelque part dans le projet.
    active: bool,
}

impl State {
    /// Le worktree nommé `name` porte une tâche, même supprimée, dont un nœud n'est pas terminé.
    fn has_open_node(&self, name: &str) -> bool {
        let live = self.tasks.iter().filter(|t| t.slug == name).map(|t| &t.id);
        live.chain(self.removed.get(name))
            .any(|id| self.open_tasks.contains(id))
    }
}

/// Lit la base sans la créer ni la migrer (le projet n'est peut-être pas ouvert). `Ok` vide
/// sans base ; erreur si elle est illisible (rien ne doit alors être tenu pour récupérable).
pub(super) fn read_state(root: &Path) -> Result<State> {
    let path = root.join(STATE_DIR).join("ideuh.db");
    if !path.is_file() {
        return Ok(State::default());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(crate::tasks::sql)?;
    state_of(&db).map_err(crate::tasks::sql)
}

fn state_of(db: &Connection) -> rusqlite::Result<State> {
    db.execute_batch("PRAGMA busy_timeout = 5000;")?;
    let tasks = db
        .prepare("SELECT id, slug, repo FROM tasks WHERE removed_at IS NULL")?
        .query_map([], |r| {
            Ok(Task {
                id: r.get(0)?,
                slug: r.get(1)?,
                repo: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let removed = db
        .prepare("SELECT slug, id FROM tasks WHERE removed_at IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let runs = db
        .prepare("SELECT id, repo, number, branch, target, status FROM runs")?
        .query_map([], |r| {
            Ok(Run {
                id: r.get(0)?,
                repo: r.get(1)?,
                number: r.get(2)?,
                branch: r.get(3)?,
                target: r.get(4)?,
                status: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let integrated = db
        .prepare("SELECT run_id, task_id FROM run_items WHERE status = ?1")?
        .query_map([ItemStatus::Integrated], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let graphs: Vec<(i64, String, GraphStatus)> = db
        .prepare("SELECT id, title, status FROM graphs WHERE status != 'deleted' ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let nodes: Vec<(i64, NodeState, Option<String>)> = db
        .prepare(
            "SELECT n.graph_id, n.state, n.task_id FROM graph_nodes n JOIN graphs g ON g.id = n.graph_id
             WHERE g.status != 'deleted'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut active: HashMap<i64, usize> = HashMap::new();
    let mut open_tasks = HashSet::new();
    for (graph, node, task) in nodes {
        if node.is_active() {
            *active.entry(graph).or_default() += 1;
        }
        if !node.is_done() {
            open_tasks.extend(task);
        }
    }
    let busy = !active.is_empty();
    let running = graphs
        .into_iter()
        .filter(|(_, _, status)| *status == GraphStatus::Running)
        .map(|(id, title, _)| RunningGraph {
            id,
            title,
            active_nodes: active.get(&id).copied().unwrap_or(0),
        })
        .collect();
    Ok(State {
        tasks,
        removed,
        runs,
        integrated,
        open_tasks,
        running,
        active: busy,
    })
}

/// Dossier plus ancien que `age` à l'instant `now`.
fn older_than(modified: Option<SystemTime>, now: SystemTime, age: Duration) -> bool {
    modified.is_some_and(|m| now.duration_since(m).is_ok_and(|d| d >= age))
}

/// Dernière écriture d'un dossier de build : lui-même et ses deux premiers niveaux (cargo y
/// ajoute des fichiers à chaque compilation), sans parcourir tout le contenu.
fn last_build(dir: &Path) -> Option<SystemTime> {
    fn newest(dir: &Path, depth: usize) -> Option<SystemTime> {
        let mut at = std::fs::symlink_metadata(dir).and_then(|m| m.modified()).ok();
        if depth > 0 {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    at = at.max(newest(&e.path(), depth - 1));
                }
            }
        }
        at
    }
    newest(dir, 2)
}

/// Dossiers de build Rust d'un worktree (`target/` marqué par cargo), à toute profondeur.
fn targets_in(worktree: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk(
        worktree,
        (),
        &mut |parent, name, is_dir, ()| {
            if !is_dir || matches!(name, ".git" | "node_modules" | "vendor") {
                return None;
            }
            let path = parent.join(name);
            if name == "target" && path.join("CACHEDIR.TAG").is_file() {
                found.push(path);
                return None;
            }
            Some(())
        },
        &mut |(), _| {},
    );
    found
}

/// `commit` est contenu dans la branche locale `branch`.
fn contained(repo: &Repository, commit: Oid, branch: &str) -> bool {
    repo.find_branch(branch, BranchType::Local)
        .ok()
        .and_then(|b| b.get().target())
        .is_some_and(|tip| tip == commit || repo.graph_descendant_of(tip, commit).unwrap_or(false))
}

/// Worktree sans rien à perdre : aucune modification, et son commit contenu dans `branch`.
fn integrated_into(worktree: &Path, branch: &str) -> bool {
    let clean = crate::tasks::verify::scan(worktree).is_some_and(|(changed, _)| changed == 0);
    clean
        && Repository::open(worktree).is_ok_and(|repo| {
            repo.head()
                .ok()
                .and_then(|h| h.target())
                .is_some_and(|head| contained(&repo, head, branch))
        })
}

/// Un dossier orphelin peut partir : un reste sans dépôt, ou un worktree propre dont le commit
/// reste sur une branche. Un clone (`.git` en dossier) ou un worktree verrouillé est gardé.
fn disposable(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return false;
    }
    if !dot_git.exists() {
        return true;
    }
    let Ok(repo) = Repository::open(dir) else {
        // Pointeur vers des métadonnées disparues : reste d'un worktree déjà retiré de Git.
        return std::fs::read_to_string(&dot_git).is_ok_and(|text| {
            text.strip_prefix("gitdir:")
                .is_some_and(|path| !dir.join(path.trim()).exists())
        });
    };
    if repo.path().join("locked").exists() || crate::tasks::verify::scan(dir).is_none_or(|(n, _)| n > 0) {
        return false;
    }
    if !repo.head_detached().unwrap_or(true) {
        return true;
    }
    let Some(head) = repo.head().ok().and_then(|h| h.target()) else {
        return false;
    };
    repo.branches(Some(BranchType::Local)).is_ok_and(|branches| {
        branches.flatten().any(|(b, _)| {
            b.get()
                .target()
                .is_some_and(|tip| tip == head || repo.graph_descendant_of(tip, head).unwrap_or(false))
        })
    })
}

/// Part récupérable du projet à l'instant `now`, poids compris.
pub(super) fn plan(root: &Path, state: &State, now: SystemTime) -> Vec<Recoverable> {
    let processing = crate::integration::is_processing(root);
    let busy = state.active || processing;
    let mut found: Vec<(RecoverKind, PathBuf, Option<String>)> = Vec::new();
    // Worktrees gardés, dont les builds périmés restent récupérables.
    let mut kept: Vec<PathBuf> = Vec::new();

    let open_runs: HashSet<PathBuf> = state
        .runs
        .iter()
        .filter(|r| r.status == RunStatus::Open)
        .map(|r| crate::integration::run_worktree(root, &r.repo, r.number))
        .collect();
    let closed_runs: HashSet<PathBuf> = state
        .runs
        .iter()
        .filter(|r| r.status != RunStatus::Open)
        .map(|r| crate::integration::run_worktree(root, &r.repo, r.number))
        .collect();

    for base in worktree_dirs(root) {
        let Ok(entries) = std::fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let dir = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let modified = entry.metadata().and_then(|m| m.modified()).ok();
            if name == SHARED_TARGET {
                if !busy && older_than(last_build(&dir), now, STALE_BUILD) && !building(&dir) {
                    found.push((RecoverKind::StaleBuild, dir, None));
                }
                continue;
            }
            if name.starts_with('.') {
                // Copie de référence des vérifications (`.baseline-*`), restée après un arrêt.
                if name.starts_with(".baseline-") && !busy && older_than(modified, now, STALE_BUILD) {
                    found.push((RecoverKind::Orphan, dir, None));
                }
                continue;
            }
            // Une session PTY (terminal, conversation, tâche) ouverte dans ce dossier : il reste.
            if crate::pty::open_in(&dir) {
                continue;
            }
            if open_runs.contains(&dir) {
                if !busy {
                    kept.push(dir);
                }
                continue;
            }
            if let Some(task) = state.tasks.iter().find(|t| t.slug == name) {
                if state.open_tasks.contains(&task.id)
                    || crate::tasks::verify::is_running(std::slice::from_ref(&task.id))
                {
                    // Nœud pas terminé : rien tant qu'un nœud du projet travaille.
                    if !busy {
                        kept.push(dir);
                    }
                    continue;
                }
                // Dernière intégration de la tâche, dans un run ouvert ou fusionné.
                let run = state
                    .integrated
                    .iter()
                    .filter(|(_, t)| *t == task.id)
                    .filter_map(|(id, _)| state.runs.iter().find(|r| r.id == *id))
                    .filter(|r| r.status != RunStatus::Abandoned && r.repo == task.repo)
                    .max_by_key(|r| r.id);
                let done = run.filter(|r| {
                    let branch = if r.status == RunStatus::Open {
                        &r.branch
                    } else {
                        &r.target
                    };
                    integrated_into(&dir, branch)
                });
                match done {
                    Some(r) => {
                        // La branche ne part que fusionnée dans la branche de l'utilisateur.
                        let drop_task = (r.status == RunStatus::Merged).then(|| task.id.clone());
                        found.push((RecoverKind::IntegratedTask, dir, drop_task));
                    }
                    None => kept.push(dir),
                }
                continue;
            }
            if closed_runs.contains(&dir) {
                if !processing && disposable(&dir) {
                    found.push((RecoverKind::ClosedRun, dir, None));
                }
                continue;
            }
            // Une tâche supprimée de force peut avoir laissé son nœud en route.
            if busy || state.has_open_node(&name) {
                continue;
            }
            if older_than(modified, now, ORPHAN_AGE) && disposable(&dir) {
                found.push((RecoverKind::Orphan, dir, None));
            }
        }
    }
    for worktree in kept {
        for target in targets_in(&worktree) {
            if older_than(last_build(&target), now, STALE_BUILD) && !building(&target) {
                found.push((RecoverKind::StaleBuild, target, None));
            }
        }
    }

    found.sort_by(|a, b| a.1.cmp(&b.1));
    let mut freed = Freed::default();
    found
        .into_iter()
        .map(|(kind, path, drop_task)| Recoverable {
            kind,
            bytes: freed.of(&path),
            label: path.strip_prefix(root).unwrap_or(&path).slash(),
            path: path.slash(),
            drop_task,
        })
        .collect()
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleanup {
    pub freed: u64,
    pub removed: Vec<String>,
    /// Éléments confirmés mais gardés : devenus actifs entre-temps, ou suppression en échec.
    pub kept: Vec<String>,
}

/// Supprime, parmi les éléments `approved` (chemins), ceux qui sont toujours récupérables.
pub(super) fn cleanup(root: &Path, approved: &[String], now: SystemTime) -> Result<Cleanup> {
    let _lease = crate::lease::ensure(root)?;
    let state = read_state(root)?;
    let current = plan(root, &state, now);
    let mut out = Cleanup::default();
    for path in approved {
        let Some(item) = current.iter().find(|i| i.path == *path) else {
            out.kept.push(format!("{path} : n'est plus récupérable"));
            continue;
        };
        match remove(root, item) {
            Ok(()) => {
                out.freed += item.bytes;
                out.removed.push(item.label.clone());
            }
            Err(e) => out.kept.push(format!("{} : {e}", item.label)),
        }
    }
    // Worktrees disparus : Git les oublie, leurs branches restent.
    for repo in crate::repos::ids(root) {
        if let Ok((workdir, _)) = repo_paths(root, &repo) {
            let _ = git(&workdir, &["worktree", "prune"], LOCAL_TIMEOUT);
        }
    }
    Ok(out)
}

pub(super) fn remove(root: &Path, item: &Recoverable) -> Result<()> {
    let path = Path::new(&item.path);
    // Occupation revérifiée juste avant la suppression : des modifications, un nœud ou une
    // session apparus depuis le plan gardent le dossier.
    if matches!(item.kind, RecoverKind::IntegratedTask | RecoverKind::ClosedRun)
        && crate::tasks::verify::scan(path).is_none_or(|(changed, _)| changed > 0)
    {
        return Err(Error::msg("des modifications non commitées sont apparues"));
    }
    if matches!(item.kind, RecoverKind::IntegratedTask | RecoverKind::Orphan) {
        // Nœud relancé ou remis en attente depuis le plan.
        let state = read_state(root)?;
        let name = path.file_name().and_then(|n| n.to_str());
        if name.is_some_and(|n| state.has_open_node(n)) {
            return Err(Error::msg("un nœud de la tâche n'est pas terminé"));
        }
        if item.kind == RecoverKind::Orphan && (state.active || crate::integration::is_processing(root)) {
            return Err(Error::msg("un nœud ou la file d'intégration travaille dans le projet"));
        }
    }
    if let Some(reason) = worktree_in_use(root, path) {
        return Err(Error::msg(reason));
    }
    // `remove_dir_all` ne suit ni les liens symboliques ni les jonctions : les dépendances
    // partagées du projet ne sont pas touchées.
    std::fs::remove_dir_all(path)?;
    if let Some(task) = &item.drop_task {
        // Dossier déjà parti : reste la branche et la ligne de la tâche. Refus (autre branche
        // courante) : elles restent, sans coût sur le disque.
        let _ = crate::tasks::remove(root, task, false);
    }
    Ok(())
}

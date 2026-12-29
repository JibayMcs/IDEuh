//! Cycle de vie des builds : ce qui ne sert plus est supprimé sans attendre la fusion du run.
//! Une tâche intégrée qu'aucun nœud ne peut reprendre perd ses dossiers de build (`target/`,
//! `node_modules` et `vendor` non liés) ; son worktree, devenu léger, reste jusqu'à la fusion.
//! Le budget disque du projet (`[tasks] disk_budget_gb`) applique le même ménage à toutes les
//! tâches terminées. Jamais rien sur un nœud pas terminé, ni dans un worktree occupé : toute
//! suppression passe par [`worktree_in_use`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use git2::Repository;
use rusqlite::{Connection, OpenFlags, params};

use super::storage::building;
use super::*;
use crate::error::Result;
use crate::integration::{ItemStatus, RUN_DIR, RunStatus};
use crate::orchestrator::{GraphStatus, NodeState};

/// Ce que la base dit des tâches encore présentes.
struct Finished {
    /// Intégrées à un run non abandonné.
    integrated: HashSet<String>,
    /// Portées par des nœuds : vrai quand tous sont terminés.
    nodes: HashMap<String, bool>,
    slugs: Vec<(String, String)>,
}

impl Finished {
    fn read(db: &Connection) -> Result<Self> {
        let integrated = db
            .prepare(
                "SELECT i.task_id FROM run_items i JOIN runs r ON r.id = i.run_id
                 WHERE i.status = ?1 AND r.status != ?2",
            )
            .and_then(|mut s| {
                s.query_map(params![ItemStatus::Integrated, RunStatus::Abandoned], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(sql)?;
        let states: Vec<(String, NodeState)> = db
            .prepare(
                "SELECT n.task_id, n.state FROM graph_nodes n JOIN graphs g ON g.id = n.graph_id
                 WHERE n.task_id IS NOT NULL AND g.status != ?1",
            )
            .and_then(|mut s| {
                s.query_map([GraphStatus::Deleted], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(sql)?;
        let mut nodes = HashMap::new();
        for (task, state) in states {
            *nodes.entry(task).or_insert(true) &= state.is_done();
        }
        let slugs = db
            .prepare("SELECT id, slug FROM tasks WHERE removed_at IS NULL")
            .and_then(|mut s| {
                s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(sql)?;
        Ok(Self {
            integrated,
            nodes,
            slugs,
        })
    }

    /// Intégrée, et plus aucun nœud ne peut la reprendre (correction, relais d'escalade).
    fn settled(&self, task: &str) -> bool {
        self.integrated.contains(task) && self.nodes.get(task).copied().unwrap_or(true)
    }

    /// Terminée : tous ses nœuds le sont, ou, hors de tout graphe, elle est intégrée.
    fn over(&self, task: &str) -> bool {
        self.nodes
            .get(task)
            .copied()
            .unwrap_or_else(|| self.integrated.contains(task))
    }
}

/// Dossiers de build d'un worktree, à toute profondeur : `target/` marqués par Cargo,
/// `node_modules` et `vendor`. Les liens ne sont pas suivis.
fn build_dirs(worktree: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![worktree.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = e.path();
            match e.file_name().to_str() {
                Some(".git") => {}
                Some("node_modules" | "vendor") => found.push(path),
                Some("target") if path.join("CACHEDIR.TAG").is_file() => found.push(path),
                _ => stack.push(path),
            }
        }
    }
    found
}

fn is_target(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n == "target")
}

/// Aucun fichier suivi par Git sous ce dossier ; une dépendance doit en plus être ignorée (un
/// `vendor` du dépôt, même pas encore commité, fait partie du travail).
fn derived(repo: &Repository, worktree: &Path, dir: &Path) -> bool {
    let Ok(relative) = dir.strip_prefix(worktree) else {
        return false;
    };
    let prefix = format!("{}/", crate::platform::Slash::slash(relative));
    let Ok(index) = repo.index() else {
        return false;
    };
    if index.iter().any(|e| e.path.starts_with(prefix.as_bytes())) {
        return false;
    }
    is_target(dir) || repo.is_path_ignored(relative).unwrap_or(false)
}

/// Raison qui interdit de supprimer quoi que ce soit dans `path`, un worktree ou un dossier qu'il
/// contient (`None` : libre) : session PTY ouverte, compilation ou vérification en cours, nœud
/// actif, tâche ou run en cours d'intégration. À consulter juste avant chaque suppression.
pub(crate) fn worktree_in_use(root: &Path, path: &Path) -> Option<&'static str> {
    // Le worktree qui contient `path` ; hors des dossiers de worktrees, `path` lui-même.
    let found = worktree_dirs(root).into_iter().find_map(|base| {
        let name = path
            .strip_prefix(&base)
            .ok()?
            .components()
            .next()?
            .as_os_str()
            .to_owned();
        Some((base.join(&name), name.to_string_lossy().into_owned()))
    });
    let worktree = found.as_ref().map_or(path, |(dir, _)| dir.as_path());
    if crate::pty::open_in(worktree) {
        return Some("une session est ouverte dans ce dossier");
    }
    if building(path) || build_dirs(worktree).iter().any(|d| is_target(d) && building(d)) {
        return Some("un build est en cours");
    }
    let (_, name) = found?;
    claimed(root, &name).unwrap_or(Some("l'état du projet est illisible"))
}

/// Part de [`worktree_in_use`] tenue par l'orchestration, pour le worktree nommé `name`. La base
/// est lue sans être créée ni migrée.
fn claimed(root: &Path, name: &str) -> rusqlite::Result<Option<&'static str>> {
    // Dossiers communs (`.target`, `.baseline-*`) et copies de run : pas de tâche à eux.
    let shared = name.starts_with('.');
    let run = name.starts_with(RUN_DIR);
    if (shared || run) && crate::integration::is_processing(root) {
        return Ok(Some("la file d'intégration est en cours"));
    }
    let path = root.join(STATE_DIR).join("ideuh.db");
    if !path.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA busy_timeout = 5000;")?;
    // Tâche supprimée comprise : son nœud peut tourner encore dans le dossier.
    let task: Option<String> = db
        .prepare("SELECT id FROM tasks WHERE slug = ?1")?
        .query_map([name], |r| r.get(0))?
        .next()
        .transpose()?;
    if let Some(task) = &task {
        if crate::tasks::verify::is_running(std::slice::from_ref(task)) {
            return Ok(Some("une vérification est en cours"));
        }
        let statuses: Vec<ItemStatus> = db
            .prepare(
                "SELECT i.status FROM run_items i JOIN runs r ON r.id = i.run_id
                 WHERE i.task_id = ?1 AND r.status = ?2",
            )?
            .query_map(params![task, RunStatus::Open], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if statuses.into_iter().any(ItemStatus::is_pending) {
            return Ok(Some("la tâche est en cours d'intégration"));
        }
    } else if !shared && !run {
        return Ok(None);
    }
    // Nœuds de la tâche ; pour une copie de run, les nœuds sans tâche (vérifications, tests) qui
    // y tournent ; pour un dossier commun, tous les nœuds du projet.
    let nodes: Vec<(NodeState, Option<String>)> = db
        .prepare(
            "SELECT n.state, n.task_id FROM graph_nodes n JOIN graphs g ON g.id = n.graph_id
             WHERE g.status != ?1",
        )?
        .query_map([GraphStatus::Deleted], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let active = nodes
        .iter()
        .any(|(state, id)| state.is_active() && (shared || *id == task));
    Ok(active.then_some("un nœud est actif"))
}

/// Supprime un dossier de build du worktree, s'il est toujours libre. `None` : worktree occupé.
fn remove_dir(root: &Path, worktree: &Path, dir: &Path) -> Option<u64> {
    let bytes = crate::disk::owned_bytes(dir);
    // Après la mesure, qui peut être longue.
    if worktree_in_use(root, worktree).is_some() {
        return None;
    }
    // `remove_dir_all` ne suit ni les liens symboliques ni les jonctions.
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Some(bytes),
        Err(e) => {
            eprintln!("[ideuh] {} : {e}", dir.display());
            Some(0)
        }
    }
}

/// Supprime les dossiers de build du worktree d'une tâche ; renvoie la place libérée. Une
/// dépendance reprise en liens physiques ne coûte presque rien : elle reste (sous Windows, où les
/// liens physiques ne sont pas identifiés, elle part aussi et sera reprise).
fn lighten(root: &Path, worktree: &Path) -> u64 {
    if worktree_in_use(root, worktree).is_some() {
        return 0;
    }
    let Ok(repo) = Repository::open(worktree) else {
        return 0;
    };
    let mut freed = 0;
    let mut dependencies = false;
    for dir in build_dirs(worktree) {
        if !derived(&repo, worktree, &dir) || (!is_target(&dir) && crate::disk::mostly_linked(&dir)) {
            continue;
        }
        let Some(bytes) = remove_dir(root, worktree, &dir) else {
            break;
        };
        freed += bytes;
        dependencies |= !is_target(&dir);
    }
    if dependencies {
        // Reprise de la tâche : son environnement sera préparé à nouveau.
        super::setup::forget_prepared(worktree);
    }
    freed
}

fn lighten_task(root: &Path, slug: &str) -> u64 {
    lighten(root, &super::worktree_path(root, slug))
}

/// Tâche tout juste intégrée ou nœud terminé : si plus rien ne peut la reprendre, ses builds
/// partent. Renvoie la place libérée.
pub(crate) fn release_builds(root: &Path, task: &str) -> u64 {
    let state = open_db(root).and_then(|db| Finished::read(&db));
    match state {
        Ok(state) if state.settled(task) => state
            .slugs
            .iter()
            .find(|(id, _)| id == task)
            .map_or(0, |(_, slug)| lighten_task(root, slug)),
        Ok(_) => 0,
        Err(e) => {
            eprintln!("[ideuh] ménage de la tâche {task} : {e}");
            0
        }
    }
}

/// Vide les `target/` d'un worktree sur le point d'être supprimé (run clos) : des dizaines de Go
/// feraient dépasser à `git worktree remove` son délai. Rien si le worktree est occupé.
pub(crate) fn clear_targets(root: &Path, worktree: &Path) {
    for dir in build_dirs(worktree).iter().filter(|d| is_target(d)) {
        if let Some(reason) = worktree_in_use(root, worktree) {
            eprintln!("[ideuh] {} : target/ gardés, {reason}", worktree.display());
            return;
        }
        if let Err(e) = std::fs::remove_dir_all(dir) {
            eprintln!("[ideuh] {} : {e}", dir.display());
        }
    }
}

/// État du budget disque d'un projet après contrôle.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Budget {
    /// Place occupée par `.ideuh/`, ménage fait.
    pub used: u64,
    pub limit: u64,
    pub freed: u64,
}

impl Budget {
    pub fn exceeded(&self) -> bool {
        self.used > self.limit
    }
}

/// Contrôle la place prise par `.ideuh/` (les liens physiques gardés ailleurs ne comptent pas) ;
/// au-delà de `limit` octets, les builds des tâches terminées sont supprimés. `None` : pas de
/// budget (0).
pub(crate) fn enforce_budget(root: &Path, limit: u64) -> Result<Option<Budget>> {
    if limit == 0 {
        return Ok(None);
    }
    let state_dir = root.join(STATE_DIR);
    let mut used = crate::disk::owned_bytes(&state_dir);
    let mut freed = 0;
    if used > limit {
        let state = Finished::read(&open_db(root)?)?;
        for (id, slug) in &state.slugs {
            if state.over(id) {
                freed += lighten_task(root, slug);
            }
        }
        used = crate::disk::owned_bytes(&state_dir);
    }
    Ok(Some(Budget { used, limit, freed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_cli::{LOCAL_TIMEOUT, git};

    const MIB: usize = 1 << 20;

    fn write(path: &Path, size: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7u8; size]).unwrap();
    }

    fn repository() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-lifecycle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let g = |args: &[&str]| git(&root, args, LOCAL_TIMEOUT).unwrap();
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "T"]);
        g(&["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-q", "-m", "base"]);
        open_db(&root).unwrap();
        root
    }

    /// Tâche avec worktree chargé : `target/`, dépendances installées, liées, et `vendor` du dépôt.
    fn task(root: &Path, id: &str, integrated: bool) -> PathBuf {
        let dir = worktrees_dir(root).join(id);
        std::fs::create_dir_all(worktrees_dir(root)).unwrap();
        let path = crate::platform::Slash::slash(dir.as_path());
        git(
            root,
            &["worktree", "add", "-q", "-b", &format!("agent/{id}"), &path],
            LOCAL_TIMEOUT,
        )
        .unwrap();
        write(&dir.join("app/target/CACHEDIR.TAG"), 10);
        write(&dir.join("app/target/debug/bin"), MIB);
        write(&dir.join("node_modules/installe"), MIB);
        write(&root.join("node_modules/partage"), MIB);
        std::fs::create_dir_all(dir.join("web/node_modules")).unwrap();
        std::fs::hard_link(root.join("node_modules/partage"), dir.join("web/node_modules/partage")).unwrap();
        write(&dir.join("vendor/source.go"), 10);
        let db = open_db(root).unwrap();
        db.execute_batch(&format!(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
                 VALUES ('{id}', '{id}', '{id}', '', '', 'auto', '', 0);
             INSERT OR IGNORE INTO runs (id, number, branch, target, base_sha, status, created_at)
                 VALUES (1, 1, 'ideuh/run-1', 'main', '', 'open', 0);"
        ))
        .unwrap();
        if integrated {
            db.execute_batch(&format!(
                "INSERT INTO run_items (run_id, task_id, position, status, updated_at)
                     VALUES (1, '{id}', 0, 'integrated', 0);"
            ))
            .unwrap();
        }
        dir
    }

    /// Nœud du graphe n° 1 portant la tâche `task`.
    fn node(root: &Path, node: &str, task: &str, state: &str) {
        open_db(root)
            .unwrap()
            .execute_batch(&format!(
                "INSERT OR IGNORE INTO graphs (id, title, objective, summary, status, config, created_at)
                     VALUES (1, 'G', '', '', 'running', '{{}}', 0);
                 INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
                     VALUES (1, '{node}', 0, '{{}}', '{state}', '{task}');"
            ))
            .unwrap();
    }

    #[test]
    fn integrated_task_loses_its_builds_and_keeps_its_worktree() {
        let root = repository();
        let dir = task(&root, "t", true);
        // Relais d'escalade en cours sur la même tâche : rien ne bouge.
        node(&root, "a", "t", "escalated");
        node(&root, "a-relais", "t", "running");
        assert_eq!(release_builds(&root, "t"), 0);
        assert!(dir.join("app/target").exists());
        open_db(&root)
            .unwrap()
            .execute_batch("UPDATE graph_nodes SET state = 'merged' WHERE node_id = 'a-relais'")
            .unwrap();
        assert!(release_builds(&root, "t") >= 2 * MIB as u64);
        assert!(!dir.join("app/target").exists() && !dir.join("node_modules").exists());
        assert_eq!(
            dir.join("web/node_modules/partage").exists(),
            cfg!(unix),
            "dépendance liée"
        );
        assert!(dir.join("vendor/source.go").exists(), "vendor non ignoré");
        assert!(dir.join(".gitignore").exists());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn budget_cleans_finished_tasks_and_never_active_ones() {
        let root = repository();
        let done = task(&root, "fini", true);
        let active = task(&root, "actif", false);
        let manual = task(&root, "manuel", false);
        node(&root, "a", "fini", "merged");
        node(&root, "b", "actif", "running");
        assert_eq!(enforce_budget(&root, 0).unwrap(), None);
        let within = enforce_budget(&root, 1 << 30).unwrap().unwrap();
        assert!(!within.exceeded() && within.freed == 0);
        assert!(done.join("app/target").exists());
        let over = enforce_budget(&root, MIB as u64).unwrap().unwrap();
        assert!(over.exceeded() && over.freed >= 2 * MIB as u64, "{over:?}");
        assert!(!done.join("app/target").exists());
        for kept in [active, manual] {
            assert!(kept.join("app/target").exists() && kept.join("node_modules").exists());
        }
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn open_session_keeps_every_build() {
        let root = repository();
        let dir = task(&root, "t", true);
        let session = crate::pty::open_dir(&dir.join("app"));
        assert_eq!(release_builds(&root, "t"), 0);
        assert_eq!(enforce_budget(&root, MIB as u64).unwrap().unwrap().freed, 0);
        clear_targets(&root, &dir);
        assert!(dir.join("app/target").exists() && dir.join("node_modules").exists());
        drop(session);
        assert!(release_builds(&root, "t") >= 2 * MIB as u64);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn running_build_keeps_every_build() {
        let root = repository();
        let dir = task(&root, "t", true);
        write(&dir.join("app/target/debug/.cargo-lock"), 0);
        let lock = std::fs::File::open(dir.join("app/target/debug/.cargo-lock")).unwrap();
        lock.lock().unwrap();
        assert_eq!(release_builds(&root, "t"), 0);
        clear_targets(&root, &dir);
        assert!(dir.join("app/target").exists() && dir.join("node_modules").exists());
        lock.unlock().unwrap();
        drop(lock);
        // Un processus lancé par un autre test peut hériter un instant du descripteur.
        for _ in 0..50 {
            if worktree_in_use(&root, &dir).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        clear_targets(&root, &dir);
        assert!(!dir.join("app/target").exists() && dir.join("node_modules").exists());
        crate::test_util::remove_dir(root);
    }
}

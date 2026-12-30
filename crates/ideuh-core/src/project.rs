use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::RecursiveMode;
use serde::Serialize;

use crate::assistants::AssistantRegistry;
use crate::conversations;
use crate::core::{Core, ProjectEvent, WorkspaceId};
use crate::error::{Error, Result};
use crate::platform::Canonicalize;
use crate::platform::Slash;
use crate::watch::{self, Watcher};

const MAX_RECENTS: usize = 12;

/// Travail à finir avant la fermeture d'un onglet, voir [`ProjectState::before_close`].
type Hook = Arc<dyn Fn() + Send + Sync>;
/// Ce qu'un crochet arrêterait à cet instant, à montrer avant de fermer.
type Announce = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Crochet de fermeture inscrit par un onglet.
struct BeforeClose {
    id: u64,
    owner: WorkspaceId,
    hook: Hook,
    announce: Option<Announce>,
}

#[derive(Default, Clone)]
pub struct ProjectState {
    /// Watchers de chaque onglet : ils vivent tant que son projet est ouvert ; les remplacer
    /// arrête les anciens.
    watchers: Arc<Mutex<HashMap<WorkspaceId, Vec<Watcher>>>>,
    before_close: Arc<Mutex<Vec<BeforeClose>>>,
    next_hook: Arc<AtomicU64>,
}

impl ProjectState {
    /// `hook` tourne avant que la fermeture de l'onglet `owner` ne tue ses processus : de quoi
    /// arrêter proprement un programme débogué. La fermeture l'attend : il borne lui-même sa durée,
    /// et peut être rappelé. À retirer avec [`Self::forget_before_close`].
    pub fn before_close(&self, owner: WorkspaceId, hook: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.next_hook.fetch_add(1, Ordering::Relaxed);
        self.before_close.lock().unwrap().push(BeforeClose {
            id,
            owner,
            hook: Arc::new(hook),
            announce: None,
        });
        id
    }

    pub fn forget_before_close(&self, id: u64) {
        self.before_close.lock().unwrap().retain(|known| known.id != id);
    }

    /// Ajoute au crochet `id` de quoi dire ce qu'il arrêterait (`None` : rien en cours).
    pub fn announce_before_close(&self, id: u64, what: impl Fn() -> Option<String> + Send + Sync + 'static) {
        let mut hooks = self.before_close.lock().unwrap();
        if let Some(known) = hooks.iter_mut().find(|known| known.id == id) {
            known.announce = Some(Arc::new(what));
        }
    }

    /// Ce que les crochets d'un onglet, ou de tous, arrêteraient.
    pub fn pending_before_close(&self, owner: Option<&WorkspaceId>) -> Vec<String> {
        let announces: Vec<Announce> = {
            let hooks = self.before_close.lock().unwrap();
            let concerned = hooks
                .iter()
                .filter(|known| owner.is_none_or(|owner| *owner == known.owner));
            concerned.filter_map(|known| known.announce.clone()).collect()
        };
        announces.iter().filter_map(|announce| announce()).collect()
    }

    /// Fait tourner ensemble les crochets d'un onglet, ou de tous (fermeture de l'application), et
    /// attend leur fin. Bloquant.
    pub fn run_before_close(&self, owner: Option<&WorkspaceId>) {
        // Hors du verrou : un onglet peut se fermer, et retirer le sien, pendant ce temps.
        let hooks: Vec<Hook> = {
            let hooks = self.before_close.lock().unwrap();
            let concerned = hooks
                .iter()
                .filter(|known| owner.is_none_or(|owner| *owner == known.owner));
            concerned.map(|known| known.hook.clone()).collect()
        };
        std::thread::scope(|scope| {
            let running: Vec<_> = hooks.iter().map(|hook| scope.spawn(|| hook())).collect();
            for hook in running {
                // Un crochet qui panique n'empêche pas de fermer.
                let _ = hook.join();
            }
        });
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub root: String,
    pub name: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FsChanged {
    pub paths: Vec<String>,
    /// HEAD, index ou refs ont bougé : le statut Git doit être recalculé.
    pub git: bool,
    /// Le travail d'une tâche parallèle a bougé (fichiers ou Git de son worktree).
    pub tasks: bool,
}

/// Ce que l'ouverture fait dans le dossier du projet. Un projet sans état d'IDEuh reste intact.
fn prepare(root: &Path) -> Result<()> {
    // Anciens `.conversations/` et `.agent-worktrees/` : déplacés dans `.ideuh/` élément par
    // élément. Ce qui ne peut pas bouger (graphe actif, processus dedans, destination déjà
    // présente…) reste à l'ancien emplacement, où le code le retrouve, et sera retenté. Sans le
    // bail, l'instance qui le tient s'en charge : ses graphes en pause ne sont pas déplacés.
    // La migration d'anciens dossiers écrit dans `.ideuh/` : elle prend le bail comme un acte
    // d'orchestration.
    let lease = if crate::tasks::migrate::pending(root) {
        crate::lease::ensure(root).ok()
    } else {
        crate::lease::pin(root)
    };
    if lease.is_some() {
        match crate::tasks::migrate::migrate(root) {
            Ok(report) => {
                report.done.iter().for_each(|n| eprintln!("[ideuh] migration : {n}"));
                if let Some(w) = report.warning() {
                    eprintln!("[ideuh] {w}");
                }
            }
            Err(e) => eprintln!("[ideuh] {e}"),
        }
    }
    conversations::init(root)
}

/// Ouvre le projet `path` dans l'onglet `owner`.
pub async fn project_open(core: &Core, path: &str, owner: WorkspaceId) -> Result<ProjectInfo> {
    let root = PathBuf::from(path).canonical()?;
    if !root.is_dir() {
        return Err(Error::msg(format!("{} n'est pas un dossier", root.display())));
    }
    let previous = crate::tabs::root_of(core, &owner);
    crate::tabs::set_root(core, &owner, &root);
    // Projet remplacé dans cet onglet : son index s'arrête s'il n'est ouvert nulle part ailleurs.
    if let Some(old) = previous.filter(|o| o != &root) {
        crate::index::release(core, &old);
    }
    // Annoncé aux serveurs MCP lancés à part (Claude dans un autre terminal).
    crate::mcp::announce(core, &crate::tabs::roots(core));
    // Images, vidéos et sons du projet lus par l'aperçu (protocole asset, lectures partielles
    // pour se déplacer dans une vidéo).
    if let Err(e) = core.host.allow_media(&root) {
        eprintln!("[ideuh] aperçu des médias indisponible : {e}");
    }
    // Bail du projet : tenu par une autre instance, le projet s'ouvre quand même et
    // l'orchestrateur reste en lecture seule (lease.rs). Celui d'un projet remplacé est rendu.
    // Sans `.ideuh/`, il n'est pris qu'au premier acte d'orchestration.
    crate::lease::release_closed(&crate::tabs::roots(core));
    let r = root.clone();
    crate::error::blocking(move || prepare(&r)).await?;
    // Sans surveillance, le projet s'ouvre quand même (rafraîchissements manuels).
    let watchers = [watch_project(core, &root), watch_sessions(core, &root)]
        .into_iter()
        .filter_map(|w| w.inspect_err(|e| eprintln!("[ideuh] {e}")).ok())
        .collect();
    core.projects.watchers.lock().unwrap().insert(owner, watchers);
    crate::tasks::storage::watching(&root);
    crate::index::open(core, &root);
    // Ménage (journaux des agents, dossier de build partagé), sans retarder l'ouverture.
    let (r, settings) = (root.clone(), core.settings.get());
    std::thread::spawn(move || crate::tasks::storage::maintenance(&r, &settings));
    push_recent(core, &root)?;

    Ok(ProjectInfo {
        name: root.file_name().map(|n| n.slash()).unwrap_or_else(|| root.slash()),
        root: root.slash(),
    })
}

/// Dépôts du projet pour la surveillance : la racine et/ou ses sous-dossiers. Un chemin relève
/// du dépôt le plus profond qui le contient ; le travail d'un agent, du worktree de sa tâche.
/// Ouverts dans le thread qui s'en sert (git2::Repository n'est pas Sync).
struct WatchRepos {
    root: PathBuf,
    /// Copies de travail, de la plus profonde à la moins profonde.
    repos: Vec<(PathBuf, git2::Repository)>,
    /// Worktrees des tâches déjà ouverts (leurs .gitignore sont ceux de leur dépôt).
    worktrees: HashMap<std::ffi::OsString, git2::Repository>,
}

impl WatchRepos {
    fn open(root: &Path) -> Self {
        let mut repos: Vec<(PathBuf, git2::Repository)> = crate::repos::discover(root)
            .into_iter()
            .filter_map(|r| {
                let repo = git2::Repository::discover(&r.dir).ok()?;
                let workdir = repo.workdir()?.to_path_buf();
                Some((workdir, repo))
            })
            .collect();
        repos.sort_by_key(|(wd, _)| std::cmp::Reverse(wd.components().count()));
        repos.dedup_by(|a, b| a.0 == b.0);
        Self {
            root: root.to_path_buf(),
            repos,
            worktrees: HashMap::new(),
        }
    }

    /// Dépôt qui contient `p`, et le chemin relatif à sa copie de travail.
    fn of<'a>(&self, p: &'a Path) -> Option<(&git2::Repository, &Path, &'a Path)> {
        self.repos
            .iter()
            .find_map(|(wd, repo)| p.strip_prefix(wd).ok().map(|rel| (repo, wd.as_path(), rel)))
    }

    /// Sous-chemin d'un worktree de tâche : (dossier de la tâche, chemin dans le worktree).
    fn task_path<'a>(&self, p: &'a Path) -> Option<(std::ffi::OsString, &'a Path)> {
        let rel = p.strip_prefix(&self.root).ok()?;
        // Nouveau dossier des worktrees, puis l'ancien tant que la migration y a laissé des éléments.
        let inner = rel
            .strip_prefix(crate::tasks::WORKTREES_DIR)
            .or_else(|_| rel.strip_prefix(crate::tasks::LEGACY_WORKTREES_DIR))
            .ok()?;
        let mut parts = inner.components();
        // Le dossier des worktrees lui-même : nom vide.
        let slug = parts.next().map(|c| c.as_os_str().to_owned()).unwrap_or_default();
        Some((slug, parts.as_path()))
    }

    /// `rest` est-il ignoré par Git dans le worktree `slug` ? (`dir` : un dossier.) Le dépôt du
    /// worktree s'il s'ouvre, sinon celui qui contient la racine du projet.
    fn ignored_in_task(&mut self, slug: &std::ffi::OsStr, rest: &Path, dir: bool) -> bool {
        if rest.as_os_str().is_empty() {
            return false;
        }
        let rest = if dir {
            PathBuf::from(format!("{}/", rest.display()))
        } else {
            rest.to_path_buf()
        };
        if !self.worktrees.contains_key(slug)
            && let Ok(repo) = git2::Repository::open(crate::tasks::worktree_path(&self.root, slug))
        {
            self.worktrees.insert(slug.to_owned(), repo);
        }
        let repo = self
            .worktrees
            .get(slug)
            .or_else(|| self.of(&self.root).map(|(r, _, _)| r));
        repo.is_some_and(|r| r.is_path_ignored(&rest).unwrap_or(false))
    }
}

fn watch_project(core: &Core, root: &Path) -> Result<Watcher> {
    let core = core.clone();
    let repo_root = root.to_path_buf();
    let mut repos: Option<WatchRepos> = None;

    let excludes = core.settings.get().files.watch_exclude;
    watch::watch_tree(
        root,
        Duration::from_millis(250),
        skip_dir(root, excludes),
        move |changed| {
            let repos = repos.get_or_insert_with(|| WatchRepos::open(&repo_root));
            // Hors dépôt Git, pas de .gitignore : on se rabat sur la liste des réglages.
            let excludes = core.settings.get().files.watch_exclude;

            let mut git = false;
            let mut tasks = false;
            let mut paths = Vec::new();
            for p in changed {
                if let Some((slug, rest)) = repos.task_path(&p) {
                    if slug.is_empty() {
                        continue;
                    }
                    // Travail d'un agent : seuls les fichiers suivis par Git comptent, pas
                    // les sorties de build (target/, node_modules/…) ni le dossier partagé.
                    let noise = slug == crate::tasks::storage::SHARED_TARGET
                        || rest.starts_with(crate::tasks::REPORTS_DIR)
                        || repos.ignored_in_task(&slug, rest, false);
                    if !noise {
                        crate::tasks::storage::invalidate(Some(&crate::tasks::worktree_path(&repo_root, &slug)));
                        tasks = true;
                    }
                    continue;
                }
                if let Some((repo, workdir, rel)) = repos.of(&p) {
                    if rel.starts_with(".git") {
                        // Seuls les fichiers qui changent le statut nous intéressent (pas objects/, logs/…).
                        let r = rel.slash();
                        // Opérations en cours (fusion, rebase…) et refs compactées comprises.
                        const STATE_FILES: [&str; 7] = [
                            "HEAD",
                            "index",
                            "packed-refs",
                            "MERGE_HEAD",
                            "ORIG_HEAD",
                            "CHERRY_PICK_HEAD",
                            "REVERT_HEAD",
                        ];
                        let name = r.trim_start_matches(".git/");
                        if name.starts_with("worktrees/") || name.starts_with("refs/heads/agent/") {
                            tasks = true;
                        }
                        if let Some(admin) = name.strip_prefix("worktrees/") {
                            // Index ou HEAD d'un worktree : son état seul est à recalculer (tout
                            // vider recalculait les 130 worktrees à chaque commit d'un agent).
                            let dir = admin.split('/').next().unwrap_or_default();
                            let gitdir = workdir.join(".git/worktrees").join(dir).join("gitdir");
                            match crate::tasks::storage::worktree_of_gitdir(&gitdir) {
                                Some(wt) => crate::tasks::storage::invalidate(Some(&wt)),
                                None => crate::tasks::storage::invalidate(None),
                            }
                        }
                        if STATE_FILES.contains(&name) || name.starts_with("refs") || name.starts_with("rebase-") {
                            git = true;
                        }
                        continue;
                    }
                    // Événements dans target/, node_modules/… : bruit pur pendant un build.
                    if repo.is_path_ignored(rel).unwrap_or(false) {
                        continue;
                    }
                } else if let Ok(rel) = p.strip_prefix(&repo_root)
                    && (rel.starts_with(crate::tasks::STATE_DIR)
                        || rel
                            .components()
                            .any(|c| excludes.iter().any(|e| c.as_os_str() == e.as_str())))
                {
                    // Hors Git : l'état d'IDEuh (base SQLite, journaux des agents) est écrit en
                    // continu ; le signaler relancerait l'arbre, le LSP… à chaque écriture.
                    continue;
                }
                paths.push(p.slash());
            }
            crate::index::files_changed(&core, &repo_root, &paths);
            if git || tasks || !paths.is_empty() {
                crate::tabs::emit_project(
                    &core,
                    &repo_root,
                    ProjectEvent::FsChanged(FsChanged { paths, git, tasks }),
                );
            }
        },
    )
}

/// Dossiers que la surveillance du projet ignore : le callback de [`watch_project`] jetterait
/// leurs événements, et chacun coûterait un watch inotify (sorties de build, `node_modules`
/// des worktrees d'agents…). Leur création ou suppression reste vue depuis le dossier parent.
fn skip_dir(root: &Path, excludes: Vec<String>) -> impl FnMut(&Path) -> bool + Send + 'static {
    let root = root.to_path_buf();
    let mut repos = WatchRepos::open(&root);
    move |dir| {
        // `.ideuh` se parcourt pour atteindre `worktrees/` ; ses autres sous-dossiers (journaux,
        // médias, conversations) sont ignorés comme le reste de l'état d'IDEuh.
        if dir == root.join(crate::tasks::STATE_DIR) {
            return false;
        }
        if let Some((slug, rest)) = repos.task_path(dir) {
            return slug == crate::tasks::storage::SHARED_TARGET
                || rest.starts_with(crate::tasks::REPORTS_DIR)
                // Le « / » final fait jouer les motifs `dossier/` même pour un dossier qui
                // n'existe que dans un worktree.
                || repos.ignored_in_task(&slug, rest, true);
        }
        let Some((repo, _, rel)) = repos.of(dir) else {
            return dir.strip_prefix(&root).is_ok_and(|rel| {
                rel.starts_with(crate::tasks::STATE_DIR)
                    || rel
                        .components()
                        .any(|c| excludes.iter().any(|e| c.as_os_str() == e.as_str()))
            });
        };
        if rel.starts_with(".git") {
            // Seuls HEAD, index, refs/, worktrees/ et les opérations en cours comptent.
            return rel.components().nth(1).is_some_and(|c| {
                let name = c.as_os_str().to_string_lossy();
                !(name == "refs" || name == "worktrees" || name.starts_with("rebase-"))
            });
        }
        !rel.as_os_str().is_empty() && repo.is_path_ignored(format!("{}/", rel.display())).unwrap_or(false)
    }
}

/// Surveille les transcripts du projet : les titres arrivent après le premier prompt, et des
/// sessions peuvent être créées hors de l'IDE.
fn watch_sessions(core: &Core, root: &Path) -> Result<Watcher> {
    let dir = sessions_dir(root).ok_or_else(|| Error::msg("HOME introuvable"))?;
    // Créer le dossier nous-mêmes est sans risque : l'outil le créerait de toute façon.
    std::fs::create_dir_all(&dir)?;
    let core = core.clone();
    let root = root.to_path_buf();
    // Délai long : pendant qu'il répond, l'assistant écrit en continu dans le transcript.
    watch::watch(&dir, RecursiveMode::NonRecursive, Duration::from_secs(2), move |_| {
        crate::tabs::emit_project(&core, &root, ProjectEvent::ConversationsChanged);
    })
}

/// Dossier de sessions à surveiller : un seul assistant en a un.
fn sessions_dir(root: &Path) -> Option<PathBuf> {
    AssistantRegistry::shared().iter().find_map(|a| a.sessions_dir(root))
}

fn recents_file(core: &Core) -> Result<PathBuf> {
    let dir = core.paths.config_dir()?;
    std::fs::create_dir_all(dir)?;
    Ok(dir.join("recent-projects.json"))
}

fn load_recents(core: &Core) -> Result<Vec<String>> {
    match std::fs::read_to_string(recents_file(core)?) {
        Ok(s) => Ok(serde_json::from_str(&s).unwrap_or_default()),
        Err(_) => Ok(vec![]),
    }
}

pub fn push_recent(core: &Core, root: &Path) -> Result<()> {
    let root = root.slash();
    let mut list = load_recents(core)?;
    list.retain(|p| p != &root);
    list.insert(0, root);
    list.truncate(MAX_RECENTS);
    std::fs::write(recents_file(core)?, serde_json::to_string_pretty(&list)?)?;
    Ok(())
}

/// Projets récents qui existent encore.
pub fn recents(core: &Core) -> Vec<String> {
    load_recents(core)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .collect()
}

/// Comme [`recents`], mais une liste illisible est signalée à l'interface.
#[cfg(test)]
pub fn recent_projects(core: &Core) -> Result<Vec<String>> {
    Ok(load_recents(core)?
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .collect())
}

/// Dossier passé en argument (`ideuh ~/mon-projet`), s'il existe.
pub fn startup_project() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let cwd = std::env::current_dir().ok()?;
    folder_from_args(&args, &cwd).map(|p| p.to_string_lossy().into_owned())
}

/// Dossier désigné par une ligne de commande (`args[0]` est l'exécutable) : premier argument
/// qui n'est pas une option, résolu par rapport à `cwd`, s'il est un dossier existant. Les modes
/// `--hook`, `--mcp` et `--install` (sous-processus de Claude) ne désignent jamais de dossier.
pub fn folder_from_args(args: &[String], cwd: &Path) -> Option<PathBuf> {
    if is_cli_mode(args) {
        return None;
    }
    args.iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(|a| cwd.join(a))
        .filter(|p| p.is_dir())
}

/// Ce que demande une ligne de commande : un mode sans fenêtre, ou l'interface.
#[derive(Debug, PartialEq)]
pub enum Launch {
    Hook,
    Mcp,
    /// Langage à installer (vide s'il manque).
    Install(String),
    Interface,
}

/// Mode désigné par `args` (le premier est l'exécutable). Seul le premier argument compte, et
/// les suivants ne sont lus que si le mode en a besoin.
pub fn launch_of(mut args: impl Iterator<Item = String>) -> Launch {
    match args.nth(1).as_deref() {
        Some("--hook") => Launch::Hook,
        Some("--mcp") => Launch::Mcp,
        Some("--install") => Launch::Install(args.next().unwrap_or_default()),
        _ => Launch::Interface,
    }
}

/// Lancement en mode sous-processus (`--hook`, `--mcp`, `--install`).
pub fn is_cli_mode(args: &[String]) -> bool {
    launch_of(args.iter().cloned()) != Launch::Interface
}

/// Onglet fermé : ses watchers et ses processus (terminaux, sessions, serveurs de langage,
/// débogueurs) s'arrêtent, après ses crochets ([`ProjectState::before_close`]) ; l'index de son
/// projet aussi s'il n'est ouvert nulle part ailleurs.
pub fn closed(core: &Core, label: &WorkspaceId, root: Option<&Path>) {
    core.projects.run_before_close(Some(label));
    core.projects.watchers.lock().unwrap().remove(label);
    core.pty.kill_owned(label);
    core.lsp.kill_owned(label);
    core.dap.kill_owned(label);
    if let Some(root) = root {
        crate::index::release(core, root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ouverture et lectures de l'interface : rien n'est créé dans un projet neuf.
    #[test]
    fn opening_a_project_creates_nothing() {
        let root = std::env::temp_dir().join(format!("ideuh-open-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonical().unwrap();
        prepare(&root).unwrap();
        assert_eq!(crate::lease::other(&root), None);
        crate::scheduler::recover(&root).unwrap();
        assert!(crate::orchestrator::store::list_graphs(&root).unwrap().is_empty());
        assert!(crate::tasks::list(&root).unwrap().is_empty());
        assert!(crate::integration::run_infos(&root).unwrap().is_empty());
        crate::gates::load(&root).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        crate::test_util::remove_dir(root);
    }

    /// Ouverture complète par le cœur seul, sans interface Tauri.
    #[test]
    fn opens_a_project_without_tauri() {
        use crate::core::{CoreEvent, CoreParts, testing};
        use crate::settings::{Settings, SettingsState};

        let base = std::env::temp_dir().join(format!("ideuh-project-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("projet")).unwrap();
        let (_, recorder) = testing::core_in(&base);
        // Sans index : il écrirait son instantané dans le cache de l'utilisateur.
        let mut settings = Settings::default();
        settings.analysis.index = false;
        let core = Core::new(CoreParts {
            paths: crate::core::AppPaths::under(&base),
            host: recorder.clone(),
            events: recorder.clone(),
            settings: SettingsState::new(settings),
        });
        let tab = crate::tabs::open_folder(&core, None).unwrap();
        recorder.take_events();

        let path = base.join("projet").slash();
        let info = crate::core::executor::block_on(project_open(&core, &path, tab.clone())).unwrap();
        let root = base.join("projet").canonical().unwrap();
        assert_eq!(
            (info.name.as_str(), info.root.as_str()),
            ("projet", root.slash().as_str())
        );
        assert_eq!(crate::tabs::root_of(&core, &tab), Some(root.clone()));
        assert_eq!(recent_projects(&core).unwrap(), [root.slash()]);
        assert!(core.projects.watchers.lock().unwrap().contains_key(&tab));
        assert!(recorder.take_events().iter().any(|e| matches!(
            e,
            CoreEvent::Project { event: ProjectEvent::IndexStatus(s), .. } if s.disabled
        )));

        closed(&core, &tab, Some(&root));
        assert!(!core.projects.watchers.lock().unwrap().contains_key(&tab));
        // Le dossier des transcripts créé pour la surveillance est celui de l'utilisateur.
        if let Some(dir) = sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
        crate::test_util::remove_dir(base);
    }

    /// Les crochets d'un onglet passent avant l'arrêt de ce qu'il surveille, et seulement les siens.
    #[test]
    fn hooks_run_before_the_tab_is_torn_down() {
        let base = std::env::temp_dir().join(format!("ideuh-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let (core, _) = crate::core::testing::core_in(&base);
        let (one, two) = (WorkspaceId::tab(1), WorkspaceId::tab(2));
        core.projects.watchers.lock().unwrap().insert(one.clone(), Vec::new());

        let calls = Arc::new(Mutex::new(Vec::new()));
        let hook = |name: &'static str| {
            let (calls, state, tab) = (calls.clone(), core.projects.clone(), one.clone());
            move || {
                let watched = state.watchers.lock().unwrap().contains_key(&tab);
                calls.lock().unwrap().push((name, watched));
            }
        };
        let first = core.projects.before_close(one.clone(), hook("un"));
        core.projects.before_close(one.clone(), || panic!("bogue"));
        core.projects.before_close(two.clone(), hook("deux"));

        closed(&core, &one, None);
        assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [("un", true)]);
        assert!(!core.projects.watchers.lock().unwrap().contains_key(&one));

        // Application fermée : tous, sauf ceux qui ont été retirés.
        core.projects.forget_before_close(first);
        core.projects.run_before_close(None);
        assert_eq!(*calls.lock().unwrap(), [("deux", false)]);
        crate::test_util::remove_dir(base);
    }

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn folder_from_args_resolves_against_cwd() {
        let base = std::env::temp_dir().join(format!("ideuh-args-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("proj")).unwrap();
        std::fs::write(base.join("file.txt"), "").unwrap();
        assert_eq!(
            folder_from_args(&argv(&["ideuh", "proj"]), &base),
            Some(base.join("proj"))
        );
        assert_eq!(folder_from_args(&argv(&["ideuh", "."]), &base), Some(base.join(".")));
        assert_eq!(
            folder_from_args(&argv(&["ideuh", "--foo", "proj"]), &base),
            Some(base.join("proj"))
        );
        let abs = base.join("proj");
        let a = argv(&["ideuh", abs.to_str().unwrap()]);
        assert_eq!(folder_from_args(&a, Path::new("/nope")), Some(abs));
        assert_eq!(folder_from_args(&argv(&["ideuh"]), &base), None);
        assert_eq!(folder_from_args(&argv(&["ideuh", "--verbose"]), &base), None);
        assert_eq!(folder_from_args(&argv(&["ideuh", "missing"]), &base), None);
        assert_eq!(folder_from_args(&argv(&["ideuh", "file.txt"]), &base), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_modes_never_name_a_folder() {
        let base = std::env::temp_dir();
        for mode in ["--hook", "--mcp", "--install"] {
            assert!(is_cli_mode(&argv(&["ideuh", mode, "x"])));
            assert_eq!(folder_from_args(&argv(&["ideuh", mode, "."]), &base), None);
        }
        assert!(!is_cli_mode(&argv(&["ideuh", "."])));
        assert!(!is_cli_mode(&argv(&["ideuh"])));
    }

    #[test]
    fn skip_dir_spares_only_what_the_callback_uses() {
        let root = std::env::temp_dir().join(format!("ideuh-skip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("wiki")).unwrap();
        git2::Repository::init(&root).unwrap();
        std::fs::create_dir_all(root.join(crate::tasks::STATE_DIR)).unwrap();
        std::fs::write(root.join(crate::tasks::STATE_DIR).join(".gitignore"), "*\n").unwrap();
        std::fs::write(root.join("wiki/.gitignore"), "node_modules/\n").unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let mut skip = skip_dir(&root, Vec::new());
        let wt = |p: &str| root.join(crate::tasks::WORKTREES_DIR).join(p);

        for kept in [
            root.clone(),
            root.join("src"),
            root.join("wiki"),
            root.join(".git"),
            root.join(".git/refs/heads"),
            root.join(".git/worktrees/a"),
            root.join(crate::tasks::STATE_DIR),
            wt(""),
            wt("a"),
            wt("a/wiki/src"),
        ] {
            assert!(!skip(&kept), "{} écarté à tort", kept.display());
        }
        // Dossiers absents du dépôt principal compris : `node_modules/` vise un dossier.
        for skipped in [
            root.join(".git/objects"),
            root.join("wiki/node_modules"),
            wt("a/wiki/node_modules"),
            root.join(crate::tasks::STATE_DIR).join("logs"),
            crate::tasks::conversations_dir(&root),
            wt(crate::tasks::storage::SHARED_TARGET),
            wt(&format!("a/{}", crate::tasks::REPORTS_DIR)),
        ] {
            assert!(skip(&skipped), "{} surveillé à tort", skipped.display());
        }
        crate::test_util::remove_dir(root);
    }

    /// Projet sans dépôt à sa racine, avec des dépôts dans ses sous-dossiers : chacun a ses
    /// .gitignore et son .git.
    #[test]
    fn skip_dir_in_nested_repositories() {
        let root = std::env::temp_dir().join(format!("ideuh-skip-nested-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("api")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        git2::Repository::init(root.join("api")).unwrap();
        std::fs::write(root.join("api/.gitignore"), "target/\n").unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let mut skip = skip_dir(&root, vec!["node_modules".into()]);
        for kept in [
            root.clone(),
            root.join("docs"),
            root.join("api"),
            root.join("api/src"),
            root.join("api/.git/refs/heads"),
            root.join(crate::tasks::STATE_DIR),
            root.join(crate::tasks::WORKTREES_DIR).join("a"),
        ] {
            assert!(!skip(&kept), "{} écarté à tort", kept.display());
        }
        for skipped in [
            root.join("api/target"),
            root.join("api/.git/objects"),
            root.join("docs/node_modules"),
            root.join(crate::tasks::STATE_DIR).join("logs"),
        ] {
            assert!(skip(&skipped), "{} surveillé à tort", skipped.display());
        }
        crate::test_util::remove_dir(root);
    }
}

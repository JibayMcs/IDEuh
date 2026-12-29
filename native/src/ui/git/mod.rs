//! Git d'un projet. [`GitProject`] est l'état commun aux vues : dépôts, dépôt affiché, statut relu
//! au fil de la surveillance du cœur, une opération à la fois, récupération en arrière-plan. Les
//! vues : [`changes`] (panneau des modifications), [`diff`], [`conflicts`] (résolution et reprise
//! d'une opération), [`rebase`] (rebase interactif), [`history`] (historique, annotations) et
//! [`branches`] (menu des branches).
//!
//! Toute écriture passe par `ideuh_core::git_cli` (le `git` du système), par [`GitProject::run`].

pub mod branches;
pub mod changes;
pub mod conflicts;
pub mod diff;
pub mod focus;
pub mod history;
mod ops;
pub mod rebase;
mod repo_switch;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use gpui::{App, Context, Entity, KeyBinding, SharedString, Subscription, Task, Window, actions};
use gpui_component::WindowExt;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::error::Result;
use ideuh_core::git::{self, FileChange, GitStatus};
use ideuh_core::git_cli::git_fetch_background;
use ideuh_core::git_model::messages::GitOp;
use ideuh_core::git_model::queue::{Failure, GitQueue, Running};
use ideuh_core::local_store;
use ideuh_core::platform::Slash;
use ideuh_core::repos::{self, RepoRef};
use smol::lock::Mutex;

use self::focus::TaskTree;
use super::graph::flatten;
use super::graph::pages::PageShown;
use super::i18n::{lang, t, t_count};
use crate::app::{Status, Workspace};

actions!(ideuh_git, [CloseForm]);

/// Contexte d'un nom à saisir (branche, tag) : Échap l'abandonne, sans fermer ce qui l'entoure.
const FORM_CONTEXT: &str = "IdeuhGitForm";
/// Contexte du message de commit : le raccourci par défaut de « Commit et push » n'est écouté que là.
pub const MESSAGE_CONTEXT: &str = "IdeuhCommitMessage";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseForm, Some(FORM_CONTEXT))]);
    diff::init(cx);
}

/// Attente avant de relire : la surveillance parle souvent plusieurs fois de suite.
const REFRESH_DELAY: Duration = Duration::from_millis(150);
/// Rythme auquel on regarde si une récupération en arrière-plan est due.
const FETCH_CHECK: Duration = Duration::from_secs(60);

/// Fichiers nommés dans une question ; les autres sont comptés.
const NAMED: usize = 8;

/// File tenue pour plusieurs opérations de suite (commit puis push) : aucune autre ne passe entre
/// elles, et toutes portent sur le même dossier, même si les vues en montrent un autre entre-temps.
/// Libérée quand elle est abandonnée et que la dernière est finie.
#[derive(Clone)]
pub struct Held {
    #[expect(dead_code, reason = "libère la file")]
    running: Arc<Running>,
    dir: Option<String>,
}

/// Dernière récupération, et son échec éventuel (automatique seulement).
#[derive(Debug, Clone)]
pub struct LastFetch {
    pub at: DateTime<Local>,
    pub error: Option<String>,
}

pub struct GitProject {
    workspace: Entity<Workspace>,
    repos: Vec<RepoRef>,
    /// Dépôt affiché ; `None` avant la première lecture, ou sans dépôt.
    active: Option<String>,
    /// Worktrees des tâches du projet, et tâche suivie : son worktree est affiché à la place du
    /// dépôt.
    trees: Vec<TaskTree>,
    focus: Option<String>,
    /// Dossier du dépôt (ou du worktree suivi) dont `status` est l'état.
    dir: Option<String>,
    status: GitStatus,
    /// Dossier quitté en dernier, et son état : une opération qui s'y termine en a encore besoin.
    left: Option<(String, GitStatus)>,
    error: Option<SharedString>,
    /// Change à chaque lecture : une vue y voit qu'elle doit relire ce qu'elle montre.
    revision: u64,
    loaded: bool,
    queue: GitQueue,
    /// Opération menée par celui qui tient la file, si ce n'est plus celle qui l'a prise.
    step: Option<GitOp>,
    /// Opérations dont l'état d'après n'est pas encore relu.
    settling: usize,
    /// Pris par ce qui parle au dépôt distant : la récupération en arrière-plan n'occupe pas la
    /// file, mais deux commandes ne mettent pas à jour les mêmes branches distantes ensemble.
    remote: Arc<Mutex<()>>,
    /// Lecture demandée par la surveillance en cours ; `true` : à relancer à son arrivée.
    reading: Option<bool>,
    timer: Option<Task<()>>,
    /// Numéro de la dernière lecture lancée, et de la dernière retenue : une lecture plus ancienne
    /// que l'état affiché est ignorée.
    ticket: u64,
    applied: u64,
    fetched: Instant,
    last_fetch: Option<LastFetch>,
    /// Clé de la page affichée au centre, et fichier que montre celle des conflits.
    page: Option<String>,
    resolving: Option<String>,
    _background: Task<()>,
    _subscriptions: [Subscription; 3],
}

/// Ce qu'une lecture rapporte.
struct Snapshot {
    repos: Vec<RepoRef>,
    active: Option<String>,
    dir: Option<String>,
    /// Le worktree demandé n'existe plus : c'est le dépôt qui a été lu.
    lost: bool,
    status: Result<GitStatus>,
}

/// Dépôt à afficher : celui voulu s'il existe encore, sinon celui de la racine, sinon le premier.
fn choose<'a>(repos: &'a [RepoRef], wanted: Option<&str>) -> Option<&'a RepoRef> {
    let find = |id: &str| repos.iter().find(|repo| repo.id == id);
    wanted
        .and_then(find)
        .or_else(|| find(""))
        .or_else(|| repos.first())
}

/// Dépôts du projet et état de celui à afficher, ou du worktree `tree`. Bloquant.
fn read(core: &Core, root: &str, wanted: Option<String>, tree: Option<String>) -> Snapshot {
    let repos = repos::discover(Path::new(root));
    // Un choix enregistré illisible ne prive pas du panneau : dépôt par défaut.
    let wanted = wanted.or_else(|| local_store::active_repo(core, root).ok().flatten());
    let chosen = choose(&repos, wanted.as_deref()).cloned();
    let (active, dir) = chosen.map(|repo| (repo.id, repo.dir)).unzip();
    let (tree, lost) = match tree {
        Some(tree) if Path::new(&tree).is_dir() => (Some(tree), false),
        tree => (None, tree.is_some()),
    };
    let dir = tree.or(dir);
    let status = match &dir {
        Some(dir) => git::status(Path::new(dir)),
        None => Ok(GitStatus::default()),
    };
    Snapshot {
        repos,
        active,
        dir,
        lost,
        status,
    }
}

impl GitProject {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&workspace, |this, _, cx| {
                // Le projet vient d'être prêt.
                if this.ticket == 0 {
                    this.refresh(cx);
                }
            }),
            // Seulement les événements de ce projet : la portée est déjà respectée.
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::Project {
                    event: ProjectEvent::FsChanged(change),
                    ..
                } = event
                    && (change.git
                        || !change.paths.is_empty()
                        || (change.tasks && this.focus.is_some()))
                {
                    this.schedule_refresh(cx);
                }
            }),
            cx.subscribe(&workspace, |this, _, shown: &PageShown, cx| {
                this.page = shown.0.clone();
                cx.notify();
            }),
        ];
        let background = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FETCH_CHECK).await;
                if this.update(cx, |this, cx| this.fetch_if_due(cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            workspace,
            repos: Vec::new(),
            active: None,
            trees: Vec::new(),
            focus: None,
            dir: None,
            status: GitStatus::default(),
            left: None,
            error: None,
            revision: 0,
            loaded: false,
            queue: GitQueue::default(),
            step: None,
            settling: 0,
            remote: Arc::default(),
            reading: None,
            timer: None,
            ticket: 0,
            applied: 0,
            fetched: Instant::now(),
            last_fetch: None,
            page: None,
            resolving: None,
            _background: background,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    pub fn repos(&self) -> &[RepoRef] {
        &self.repos
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// Dépôt qui contient ce fichier, ou worktree d'une tâche : le plus profond, si l'un est dans
    /// l'autre.
    pub fn repo_of(&self, path: &Path) -> Option<&RepoRef> {
        let holds = |repo: &&RepoRef| path.starts_with(&repo.dir);
        let trees = self.trees.iter().map(|tree| &tree.tree);
        let repos = self.repos.iter().chain(trees).filter(holds);
        repos.max_by_key(|repo| repo.dir.len())
    }

    /// Dossier du dépôt affiché, `root` des fonctions du cœur ; `None` tant qu'il n'est pas lu.
    pub fn dir(&self) -> Option<&str> {
        self.dir.as_deref()
    }

    pub fn status(&self) -> &GitStatus {
        &self.status
    }

    pub fn changes(&self) -> &[FileChange] {
        &self.status.changes
    }

    pub fn change(&self, path: &str) -> Option<&FileChange> {
        self.status.changes.iter().find(|c| c.path == path)
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// L'état du dépôt affiché a été lu.
    pub fn is_read(&self) -> bool {
        self.loaded
    }

    pub fn busy(&self) -> Option<GitOp> {
        let taken = self.queue.busy()?;
        Some(self.step.clone().unwrap_or(taken))
    }

    /// Aucune opération en cours, et l'état d'après la dernière est lu : le dossier affiché peut
    /// changer sans rien perdre de ce qu'elle a à dire.
    pub fn is_settled(&self) -> bool {
        self.busy().is_none() && self.settling == 0
    }

    /// Dernier état connu de `dir`, s'il est affiché ou vient d'être quitté.
    pub fn status_in(&self, dir: &str) -> Option<&GitStatus> {
        if self.dir() == Some(dir) {
            return Some(&self.status);
        }
        let left = self.left.as_ref().filter(|(left, _)| left == dir);
        left.map(|(_, status)| status)
    }

    pub fn last_fetch(&self) -> Option<&LastFetch> {
        self.last_fetch.as_ref()
    }

    /// Fichier modifié que montre l'onglet affiché (diff, conflit) : sa ligne est repérée.
    pub fn viewed(&self) -> Option<&str> {
        match self.page.as_deref()? {
            conflicts::KEY => self.resolving.as_deref(),
            key => key.strip_prefix(diff::WORKING),
        }
    }

    /// La page des conflits montre ce fichier ; `None` : elle est fermée.
    fn resolve_in_page(&mut self, path: Option<&str>, cx: &mut Context<Self>) {
        if self.resolving.as_deref() != path {
            self.resolving = path.map(String::from);
            cx.notify();
        }
    }

    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    pub fn core(&self, cx: &App) -> Core {
        self.workspace.read(cx).core().clone()
    }

    /// Cœur et racine du projet ; `None` tant qu'il n'est pas prêt.
    fn project(&self, cx: &App) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        let root = workspace.root().filter(|_| ready)?.slash();
        Some((workspace.core().clone(), root))
    }

    /// Affiche un dépôt du projet, et ne suit plus de tâche ; le choix est gardé, comme dans la
    /// version Tauri. Refusé pendant une opération, qui porte sur le dépôt affiché.
    pub fn select(&mut self, repo: &str, cx: &mut Context<Self>) {
        if self.active.as_deref() == Some(repo) {
            self.focus_task(None, cx);
            return;
        }
        if self.busy().is_some() {
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.active = Some(repo.to_string());
        self.focus = None;
        let repo = repo.to_string();
        executor::spawn_blocking(move || {
            if let Err(e) = local_store::save_active_repo(&core, &root, &repo) {
                eprintln!("[ideuh] dépôt choisi non enregistré : {e}");
            }
        });
        self.look_elsewhere(cx);
    }

    fn schedule_refresh(&mut self, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_DELAY).await;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        }));
    }

    /// Relit les dépôts et l'état. Une seule lecture à la fois : elle peut être longue sur un gros
    /// dépôt.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.reading {
            *again = true;
            return;
        }
        if self.project(cx).is_none() {
            return;
        }
        self.reading = Some(false);
        let reading = self.read_now(cx);
        cx.spawn(async move |this, cx| {
            reading.await;
            let _ = this.update(cx, |this, cx| {
                if this.reading.take() == Some(true) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Lecture lancée tout de suite, sans attendre celle en cours : après une opération, l'état
    /// doit être celui d'après elle.
    fn read_now(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some((core, root)) = self.project(cx) else {
            return Task::ready(());
        };
        self.ticket += 1;
        let ticket = self.ticket;
        let wanted = self.active.clone();
        let tree = self.focused().map(|focused| focused.tree.dir.clone());
        let reading = executor::spawn_blocking(move || read(&core, &root, wanted, tree));
        cx.spawn(async move |this, cx| {
            let Ok(snapshot) = reading.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.apply(ticket, snapshot, cx));
        })
    }

    fn apply(&mut self, ticket: u64, read: Snapshot, cx: &mut Context<Self>) {
        if ticket <= self.applied {
            return;
        }
        self.applied = ticket;
        self.repos = read.repos;
        match read.status {
            Ok(status) => {
                self.status = status;
                self.error = None;
            }
            Err(error) => {
                // L'état d'un autre dépôt ne vaut rien pour celui-ci.
                if self.dir != read.dir {
                    self.status = GitStatus::default();
                }
                self.error = Some(error.to_string().into());
            }
        }
        if read.lost {
            self.focus = None;
        }
        self.active = read.active;
        self.dir = read.dir;
        self.loaded = true;
        self.revision += 1;
        cx.notify();
    }

    /// Mène une opération sur le dépôt affiché, une à la fois, puis relit l'état. Rend son
    /// résultat une fois l'état relu ; `None` si elle a été refusée, ce qui est dit dans une
    /// notification. Elle va au bout même si la tâche rendue est abandonnée.
    fn attempt<T: Send + 'static, F>(
        &mut self,
        op: GitOp,
        work: impl FnOnce(Core, String) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<std::result::Result<T, String>>>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        match self.hold(op.clone(), window, cx) {
            Some(held) => self.attempt_held(held, op, work, window, cx),
            None => Task::ready(None),
        }
    }

    /// Prend la file pour `op` et ce qui la suivra ([`Self::run_held`]), sur le dossier affiché.
    /// Occupée, c'est dit dans une notification.
    pub fn hold(&mut self, op: GitOp, window: &mut Window, cx: &mut Context<Self>) -> Option<Held> {
        self.hold_in(self.dir.clone(), op, window, cx)
    }

    /// Comme [`Self::hold`], sur le dossier `dir`.
    pub fn hold_in(
        &mut self,
        dir: Option<String>,
        op: GitOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Held> {
        if let Err(other) = self.busy().map_or(Ok(()), Err) {
            if let Some(text) = Failure::Busy(other).message(lang()) {
                window.push_notification(Notification::warning(text), cx);
            }
            return None;
        }
        let running = self.queue.start(op).ok()?;
        self.step = None;
        Some(Held {
            running: Arc::new(running),
            dir,
        })
    }

    fn attempt_held<T: Send + 'static, F>(
        &mut self,
        held: Held,
        op: GitOp,
        work: impl FnOnce(Core, String) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<std::result::Result<T, String>>>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let (Some((core, _)), Some(dir)) = (self.project(cx), held.dir.clone()) else {
            return Task::ready(None);
        };
        let distant = matches!(
            op,
            GitOp::Fetch | GitOp::Pull | GitOp::Push | GitOp::PushTag { .. }
        );
        let remote = distant.then(|| self.remote.clone());
        self.step = Some(op);
        self.settling += 1;
        let work = work(core, dir);
        let work = executor::spawn(async move {
            // Tenue jusqu'à la fin de la commande, que la vue existe encore ou non.
            let _held = held;
            // Une récupération en arrière-plan finit d'abord.
            let _remote = match &remote {
                Some(remote) => Some(remote.lock().await),
                None => None,
            };
            work.await
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(work.await);
            let reading = this.update(cx, |this, cx| {
                cx.notify();
                this.read_now(cx)
            });
            reading.ok()?.await;
            let _ = this.update(cx, |this, cx| {
                this.settling -= 1;
                cx.notify();
            });
            Some(result)
        })
    }

    /// Comme [`Self::attempt`] ; un échec est dit dans une notification, et rend aussi `None`.
    pub fn run<T: Send + 'static, F>(
        &mut self,
        op: GitOp,
        work: impl FnOnce(Core, String) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        match self.hold(op.clone(), window, cx) {
            Some(held) => self.run_held(held, op, work, window, cx),
            None => Task::ready(None),
        }
    }

    /// Comme [`Self::run`], avec la file déjà prise par [`Self::hold`].
    pub fn run_held<T: Send + 'static, F>(
        &mut self,
        held: Held,
        op: GitOp,
        work: impl FnOnce(Core, String) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let running = self.attempt_held(held, op, work, window, cx);
        cx.spawn_in(window, async move |_, cx| match running.await? {
            Ok(value) => Some(value),
            Err(error) => {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(error), cx);
                });
                None
            }
        })
    }

    /// Comme [`Self::run`], pour une opération dont il n'y a que la réussite à annoncer. `work`
    /// rend ce que la commande a écrit, ou un texte vide.
    pub fn perform<F>(
        &mut self,
        op: GitOp,
        work: impl FnOnce(Core, String) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<String>> + Send + 'static,
    {
        let dir = self.dir.clone().unwrap_or_default();
        let running = self.run(op.clone(), work, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let output = running.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finished(&op, &dir, output.as_deref(), window, cx);
            });
        })
        .detach();
    }

    /// Dit la réussite d'une opération sur `dir` (`output`, `None` après un échec), et les conflits qu'elle
    /// laisse.
    fn finished(
        &mut self,
        op: &GitOp,
        dir: &str,
        output: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(output) = output {
            if *op == GitOp::Fetch {
                self.fetched(None, cx);
            }
            if let Some(text) = op.done(lang(), output) {
                window.push_notification(Notification::success(text), cx);
            }
        }
        let status = self.status_in(dir);
        let operation = status.and_then(|status| status.operation.as_deref());
        if let Some(text) = op.conflicts(lang(), operation) {
            window.push_notification(Notification::warning(text), cx);
        }
    }

    // -----------------------------------------------------------------------
    // Questions
    // -----------------------------------------------------------------------

    /// Pose une question sur le dossier affiché, et lance `act` si l'utilisateur accepte. Le dossier
    /// a pu changer pendant qu'elle était ouverte (tâche terminée, conflits d'un run) : rien n'est
    /// alors lancé, et c'est dit.
    pub fn ask(
        &mut self,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(asked) = self.dir.clone() else {
            return;
        };
        // La branche aussi : une fusion ou une réécriture visent ce qui était courant à la question.
        let branch = git::current_branch(Path::new(&asked));
        let git = cx.entity();
        question.ask(window, cx, move |window, cx| {
            git.update(cx, |git, cx| {
                if git.is_still_in(&asked, branch.as_deref(), window, cx) {
                    act(git, window, cx);
                }
            });
        });
    }

    /// Le dossier affiché est toujours `asked`, et sa branche toujours `branch` (celles de la
    /// question) ; sinon, une notification le dit et rien ne se lance.
    fn is_still_in(
        &self,
        asked: &str,
        branch: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let same_folder = self.dir() == Some(asked);
        let same = same_folder && git::current_branch(Path::new(asked)).as_deref() == branch;
        if !same {
            let key = match same_folder {
                true => "native.git.branchChanged",
                false => "native.git.folderChanged",
            };
            window.push_notification(Notification::warning(t(key)), cx);
        }
        same
    }

    // -----------------------------------------------------------------------
    // Textes non enregistrés
    // -----------------------------------------------------------------------

    /// Fichiers du dépôt affiché dont l'éditeur a un texte que Git ne voit pas.
    fn unsaved<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Path> {
        self.unsaved_in(self.dir().into_iter().collect(), cx)
    }

    /// Comme [`Self::unsaved`], pour ces dossiers (dépôts ou worktrees de tâches).
    fn unsaved_in<'a>(&'a self, dirs: Vec<&'a str>, cx: &'a App) -> impl Iterator<Item = &'a Path> {
        let files = self.workspace.read(cx).unsaved().iter();
        files.map(PathBuf::as_path).filter(move |path| {
            let repo = self.repo_of(path);
            repo.is_some_and(|repo| dirs.contains(&repo.dir.as_str()))
        })
    }

    /// Avertissement avant une action qui change les fichiers sur le disque ; `None` si l'éditeur
    /// n'a rien à enregistrer.
    pub fn unsaved_warning(&self, cx: &App) -> Option<String> {
        self.unsaved_warning_in(self.dir().into_iter().collect(), cx)
    }

    /// Comme [`Self::unsaved_warning`], pour ces dossiers.
    pub fn unsaved_warning_in(&self, dirs: Vec<&str>, cx: &App) -> Option<String> {
        let files = named(self.unsaved_in(dirs, cx))?;
        Some(format!("{}\n{files}", t("native.git.unsaved.text")))
    }

    /// Lance `act`, après confirmation si des textes ne sont pas enregistrés.
    fn warned(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(text) = self.unsaved_warning(cx) else {
            return act(self, window, cx);
        };
        let question = Question::new(
            t("native.git.unsaved.title"),
            text.into(),
            t("native.git.unsaved.ok"),
        );
        self.ask(question, window, cx, act);
    }

    // -----------------------------------------------------------------------
    // Récupération en arrière-plan (`[git] auto_fetch_minutes`)
    // -----------------------------------------------------------------------

    fn fetched(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.fetched = Instant::now();
        self.last_fetch = Some(LastFetch {
            at: Local::now(),
            error,
        });
        cx.notify();
    }

    /// Récupération silencieuse si le délai réglé est écoulé : jamais de demande de mot de passe,
    /// et l'échec n'est dit que dans l'infobulle de « Fetch ».
    fn fetch_if_due(&mut self, cx: &mut Context<Self>) {
        let Some((core, _)) = self.project(cx) else {
            return;
        };
        let minutes = core.settings.get().git.auto_fetch_minutes;
        let due = Duration::from_secs(u64::from(minutes) * 60);
        if minutes == 0
            || !self.status.is_repo
            || self.busy().is_some()
            || self.fetched.elapsed() < due
        {
            return;
        }
        self.fetch_in_background(cx);
    }

    fn fetch_in_background(&mut self, cx: &mut Context<Self>) {
        let (Some((core, _)), Some(dir)) = (self.project(cx), self.dir.clone()) else {
            return;
        };
        // Hors de la file : elle ne touche que les branches distantes, et ne doit pas faire refuser
        // ce que demande l'utilisateur. Seul ce qui parle aussi au dépôt distant l'attend.
        let Some(remote) = self.remote.try_lock_arc() else {
            return;
        };
        self.fetched = Instant::now();
        let fetched = dir.clone();
        let work = executor::spawn(async move {
            // Tenu jusqu'à la fin de la récupération.
            let _remote = remote;
            git_fetch_background(&core, &dir).await
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(work.await);
            let _ = this.update(cx, |this, cx| {
                // Un autre dépôt a été choisi entre-temps.
                if this.dir.as_ref() != Some(&fetched) {
                    return;
                }
                match result {
                    Ok(true) => {
                        this.fetched(None, cx);
                        this.refresh(cx);
                    }
                    // Pas de dépôt distant.
                    Ok(false) => {}
                    Err(error) => this.fetched(Some(error), cx),
                }
            });
        })
        .detach();
    }
}

/// Noms de fichiers pour une question, un par ligne ; `None` s'il n'y en a pas.
fn named<'a>(paths: impl Iterator<Item = &'a Path>) -> Option<String> {
    let mut names: Vec<String> = paths
        .map(|path| path.file_name().unwrap_or(path.as_os_str()).slash())
        .collect();
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    if more > 0 {
        names.push(t_count("git.rollback.more", more as i64, &[]).into());
    }
    (!names.is_empty()).then(|| names.join("\n"))
}

/// Question posée avant une action Git ; `done` est appelé si l'utilisateur choisit `accept`.
pub struct Question {
    pub title: SharedString,
    pub text: SharedString,
    pub accept: SharedString,
    pub refuse: SharedString,
    danger: bool,
}

impl Question {
    pub fn new(title: SharedString, text: SharedString, accept: SharedString) -> Self {
        Self {
            title,
            text,
            accept,
            refuse: t("common.actions.cancel"),
            danger: true,
        }
    }

    /// L'action ne perd rien : son bouton n'est pas rouge.
    pub fn harmless(mut self) -> Self {
        self.danger = false;
        self
    }

    /// Pose la question.
    pub fn ask(
        self,
        window: &mut Window,
        cx: &mut App,
        done: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        let done = Rc::new(done);
        let variant = if self.danger {
            ButtonVariant::Danger
        } else {
            ButtonVariant::Primary
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let done = done.clone();
            alert
                .title(self.title.clone())
                .description(self.text.clone())
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(self.accept.clone())
                        .ok_variant(variant)
                        .cancel_text(self.refuse.clone()),
                )
                .confirm()
                .on_ok(move |_, window, cx| {
                    done(window, cx);
                    true
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wanted_repository_is_kept_while_it_exists() {
        let repo = |id: &str| RepoRef {
            id: id.into(),
            dir: format!("/p/{id}"),
            branch: None,
        };
        let chosen = |repos: &[RepoRef], wanted| choose(repos, wanted).map(|repo| repo.id.clone());
        let nested = [repo("api"), repo("front")];
        assert_eq!(chosen(&nested, Some("front")).as_deref(), Some("front"));
        assert_eq!(chosen(&nested, Some("parti")).as_deref(), Some("api"));
        let rooted = [repo("api"), repo("")];
        assert_eq!(chosen(&rooted, None).as_deref(), Some(""));
        assert_eq!(chosen(&[], Some("api")), None);
    }
}

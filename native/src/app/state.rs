//! État de l'application et distribution des événements du cœur.
//!
//! [`AppState`] suit les onglets (le cœur en est propriétaire, `ideuh_core::tabs`) et tient un
//! [`Workspace`] par onglet dont la vue a été demandée. Une vue s'abonne à l'entité dont la portée
//! lui convient :
//!
//! | Portée (`Scope`) | Entité qui émet le `CoreEvent`                      |
//! | ---------------- | --------------------------------------------------- |
//! | `App`            | [`AppState`]                                        |
//! | `Project`        | chaque [`Workspace`] où ce projet est ouvert        |
//!
//! Une vue de projet ne reçoit donc jamais l'événement d'un autre projet. L'état de l'entité est
//! à jour quand l'événement arrive aux abonnés.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, EventEmitter, Global, SharedString, Task,
};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, Scope, WorkspaceId, executor};
use ideuh_core::error::Result;
use ideuh_core::lease::{self, Holder};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::project::{self, ProjectInfo};
use ideuh_core::settings::{Settings, settings_path, settings_save_to};
use ideuh_core::tabs::{self, TabsInfo};

use super::NextLaunch;
use super::asks::{AutoAccepted, PendingAsk};
use super::closing::Closing;
use super::host::{self, Request, Requests, ViewRequest};
use super::layout::LayoutFile;
use super::updates::Updates;
use crate::ui::i18n::t;

/// L'état de l'application, retrouvé par [`super::state`].
pub(super) struct Current(pub Entity<AppState>);

impl Global for Current {}

pub struct AppState {
    core: Core,
    tabs: TabsInfo,
    workspaces: HashMap<WorkspaceId, Entity<Workspace>>,
    pub(super) window: Option<AnyWindowHandle>,
    /// Fermeture refusée, tant que sa boîte est affichée (voir [`super::closing`]).
    pub(super) closing: Option<Closing>,
    /// Change à chaque demande ou abandon de fermeture : une réponse périmée est ignorée.
    pub(super) close_ticket: u64,
    /// Questions du cœur en attente (voir [`super::asks`]).
    pub(super) asks: Vec<PendingAsk>,
    /// Le panneau des réglages remplace le contenu de l'onglet.
    settings_open: bool,
    /// Changements de réglages à enregistrer, dans l'ordre, par un seul fil.
    edits: mpsc::Sender<Job>,
    /// Fichier des réglages ; `None` si le système n'a pas de dossier de configuration.
    settings_file: Option<PathBuf>,
    /// Disposition des panneaux (voir [`super::layout`]).
    pub(super) layout: LayoutFile,
    /// Mises à jour (voir [`super::updates`]).
    pub(super) updates: Updates,
    /// Ce qui sera lancé une fois l'application fermée.
    pub(super) next: NextLaunch,
    /// Lecture du canal : s'arrête avec l'état.
    _requests: Task<()>,
}

/// Changement de réglages : le fichier à écrire, et ce qu'on y change.
struct Edit {
    file: PathBuf,
    mutate: Box<dyn FnOnce(&mut Settings) + Send>,
}

/// Ce que fait le fil des réglages, dans l'ordre demandé.
enum Job {
    Edit(Edit),
    /// Autre écriture à finir avant de quitter.
    Run(Box<dyn FnOnce() + Send>),
    /// Répond une fois ce qui précède écrit.
    Flush(mpsc::Sender<()>),
}

/// Attente en quittant : un disque qui ne répond pas ne retient pas l'application.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Enregistre les changements un par un, chacun sur les réglages laissés par le précédent. Le fil
/// s'arrête avec l'état.
fn save_edits(core: Core) -> mpsc::Sender<Job> {
    let (edits, queue) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        for job in queue {
            match job {
                Job::Edit(edit) => {
                    let mut settings = core.settings.get();
                    (edit.mutate)(&mut settings);
                    if let Err(e) = settings_save_to(&core, &edit.file, settings) {
                        core.emit(CoreEvent::SettingsError(e.to_string()));
                    }
                }
                Job::Run(work) => work(),
                Job::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    });
    edits
}

/// Commande de l'utilisateur qui a échoué : message à afficher.
pub struct CommandFailed(pub SharedString);

impl EventEmitter<CoreEvent> for AppState {}
impl EventEmitter<CommandFailed> for AppState {}

impl AppState {
    /// Crée l'état et commence à lire les demandes du cœur, y compris celles déjà en attente.
    pub fn start(core: Core, requests: Requests, cx: &mut App) -> Entity<Self> {
        #[cfg(test)]
        super::test_slot::hold(&core, cx);
        let state = cx.new(|cx: &mut Context<Self>| {
            let reading = cx.spawn(async move |this, cx| {
                while let Ok(request) = requests.recv().await {
                    let served = match request {
                        Request::Window(request) => this
                            .read_with(cx, |this, _| this.window)
                            .map(|window| cx.update(|cx| host::serve(request, window, cx))),
                        Request::View(request) => {
                            this.update(cx, |this, cx| this.view(request, cx))
                        }
                        Request::Event(event) => {
                            this.update(cx, |this, cx| this.distribute(event, cx))
                        }
                    };
                    if served.is_err() {
                        break;
                    }
                }
            });
            Self {
                settings_open: false,
                edits: save_edits(core.clone()),
                settings_file: settings_path().ok(),
                layout: LayoutFile::of_user(&core),
                tabs: tabs::list(&core),
                core,
                workspaces: HashMap::new(),
                window: None,
                asks: Vec::new(),
                closing: None,
                close_ticket: 0,
                updates: Updates::default(),
                next: NextLaunch::default(),
                _requests: reading,
            }
        });
        cx.set_global(Current(state.clone()));
        state
    }

    pub fn core(&self) -> &Core {
        &self.core
    }

    /// Onglets et onglet actif.
    pub fn tabs(&self) -> &TabsInfo {
        &self.tabs
    }

    /// Projet (ou accueil) d'un onglet ; `None` tant que l'onglet n'a pas été activé.
    pub fn workspace(&self, id: &WorkspaceId) -> Option<&Entity<Workspace>> {
        self.workspaces.get(id)
    }

    pub fn workspaces(&self) -> impl Iterator<Item = &Entity<Workspace>> {
        self.workspaces.values()
    }

    pub fn active(&self) -> Option<&Entity<Workspace>> {
        self.workspace(&self.tabs.active)
    }

    /// Fenêtre où s'affichent les dialogues du cœur.
    pub fn set_window(&mut self, window: AnyWindowHandle) {
        self.window = Some(window);
    }

    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    /// Montre ou referme le panneau des réglages.
    pub fn show_settings(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.settings_open != open {
            self.settings_open = open;
            cx.notify();
        }
    }

    /// Change un réglage et l'enregistre, hors du fil principal. Le résultat revient en
    /// `SettingsChanged` ; un échec, en `SettingsError`.
    pub fn update_settings(&self, mutate: impl FnOnce(&mut Settings) + Send + 'static) {
        let Some(file) = self.settings_file.clone() else {
            self.core
                .emit(CoreEvent::SettingsError(t("native.settings.noFile").into()));
            return;
        };
        // Échec impossible : le fil vit tant que l'état.
        let _ = self.edits.send(Job::Edit(Edit {
            file,
            mutate: Box::new(mutate),
        }));
    }

    /// Fait `work` sur le fil des réglages, que [`Self::flush_settings`] attend.
    pub(crate) fn write_before_quit(&self, work: impl FnOnce() + Send + 'static) {
        let _ = self.edits.send(Job::Run(Box::new(work)));
    }

    /// En quittant : attend que les changements encore en file soient écrits. Bloquant.
    pub(crate) fn flush_settings(&self) {
        let (done, flushed) = mpsc::channel();
        if self.edits.send(Job::Flush(done)).is_ok() && flushed.recv_timeout(FLUSH_TIMEOUT).is_err()
        {
            eprintln!("[ideuh] réglages non enregistrés à temps");
        }
    }

    /// Autre fichier que celui de l'utilisateur, pour les tests.
    #[cfg(test)]
    pub(crate) fn set_settings_file(&mut self, file: PathBuf) {
        self.settings_file = Some(file);
    }

    fn view(&mut self, request: ViewRequest, cx: &mut Context<Self>) {
        match request {
            ViewRequest::Open { id, root } => {
                let core = self.core.clone();
                let workspace = cx.new(|cx| {
                    let mut workspace = Workspace::new(core, id.clone());
                    if let Some(root) = root {
                        workspace.open(root.into(), cx);
                    }
                    workspace
                });
                self.workspaces.insert(id, workspace);
                // `tabs::restore` n'annonce pas les onglets : ils se lisent ici.
                self.tabs = tabs::list(&self.core);
            }
            ViewRequest::Show(id) => {
                self.tabs.active = id;
                self.settings_open = false;
            }
            ViewRequest::Close(id) => {
                self.workspaces.remove(&id);
            }
        }
        cx.notify();
    }

    fn distribute(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        // Les questions MCP sont prises avant le routage : le cœur ne les envoie qu'aux onglets
        // ouverts, et l'agent attendrait quinze minutes sans boîte.
        if let CoreEvent::Project { event, .. } = &event {
            match event {
                ProjectEvent::McpAsk(ask) => return self.asked(ask.clone(), cx),
                ProjectEvent::McpExpired { id } => return self.ask_expired(*id, cx),
                ProjectEvent::McpAuto(question) => {
                    cx.emit(AutoAccepted(question.clone()));
                    return;
                }
                _ => {}
            }
        }
        let targets = match event.scope() {
            Scope::App => {
                if let CoreEvent::TabsChanged(tabs) = &event {
                    self.tabs = tabs.clone();
                }
                cx.emit(event);
                cx.notify();
                return;
            }
            Scope::Project(root) => tabs::loaded_on(&self.core, root),
        };
        for id in targets {
            if let Some(workspace) = self.workspaces.get(&id) {
                workspace.update(cx, |workspace, cx| workspace.receive(event.clone(), cx));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Commandes des onglets
    // -----------------------------------------------------------------------

    /// Ouvre un dossier : dans l'onglet actif s'il est vide, sinon dans un onglet à lui. Déjà
    /// ouvert, son onglet est activé.
    pub fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.show_settings(false, cx);
        self.background(cx, move |core| {
            let root = path.canonical()?;
            let tabs = tabs::list(core);
            let name = root.slash();
            let known = tabs.tabs.iter().any(|t| t.root.as_ref() == Some(&name));
            let empty = tabs
                .tabs
                .iter()
                .find(|t| t.label == tabs.active && t.loaded && t.root.is_none());
            match empty {
                // `project_open` rattache le dossier à l'onglet.
                Some(tab) if !known => Ok(Some((tab.label.clone(), root))),
                // Déjà ouvert ailleurs : on y va, et l'accueil d'où l'on vient disparaît.
                Some(tab) => {
                    tabs::open_folder(core, Some(&root))?;
                    tabs::close(core, &tab.label).map(|()| None)
                }
                None => tabs::open_folder(core, Some(&root)).map(|_| None),
            }
        })
        .on_done(cx, |this, in_place, cx| {
            if let Some((id, root)) = in_place
                && let Some(workspace) = this.workspaces.get(&id)
            {
                workspace.update(cx, |workspace, cx| workspace.open(root, cx));
            }
        });
    }

    /// Demande un dossier à l'utilisateur et l'ouvre.
    pub fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let title = t("native.home.open_folder");
        self.background(cx, move |core| core.host.pick_folder(&title))
            .on_done(cx, |this, picked, cx| {
                if let Some(path) = picked {
                    this.open_folder(path, cx);
                }
            });
    }

    /// Onglet vide, sur l'accueil.
    pub fn new_tab(&mut self, cx: &mut Context<Self>) {
        self.show_settings(false, cx);
        self.background(cx, |core| tabs::open_folder(core, None))
            .on_done(cx, |_, _, _| {});
    }

    pub fn activate(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        self.show_settings(false, cx);
        self.background(cx, move |core| tabs::activate(core, &id))
            .on_done(cx, |_, _, _| {});
    }

    /// Montre l'accueil : son onglet s'il y en a un, sinon un nouveau.
    pub fn show_home(&mut self, cx: &mut Context<Self>) {
        let mut tabs = self.tabs.tabs.iter();
        match tabs.find(|tab| tab.root.is_none()) {
            Some(tab) => self.activate(tab.label.clone(), cx),
            None => self.new_tab(cx),
        }
    }

    /// Déplace l'onglet de la position `from` à la position `to` (glisser-déposer).
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let mut labels: Vec<WorkspaceId> =
            self.tabs.tabs.iter().map(|tab| tab.label.clone()).collect();
        if from == to || from >= labels.len() || to >= labels.len() {
            return;
        }
        let moved = labels.remove(from);
        labels.insert(to, moved);
        self.background(cx, move |core| {
            tabs::reorder(core, &labels);
            Ok(())
        })
        .on_done(cx, |_, _, _| {});
    }

    /// Lance un travail du cœur hors du fil principal (disque, processus, dialogues). Son échec est
    /// émis en [`CommandFailed`].
    pub(super) fn background<T: Send + 'static>(
        &self,
        _cx: &mut Context<Self>,
        work: impl FnOnce(&Core) -> Result<T> + Send + 'static,
    ) -> Running<T> {
        let core = self.core.clone();
        Running(executor::spawn_blocking(move || work(&core)))
    }
}

/// Travail en cours, voir [`AppState::background`].
#[must_use = "sans `on_done`, un échec passerait inaperçu"]
pub(super) struct Running<T>(executor::Task<Result<T>>);

impl<T: Send + 'static> Running<T> {
    pub(super) fn on_done(
        self,
        cx: &mut Context<AppState>,
        done: impl FnOnce(&mut AppState, T, &mut Context<AppState>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = flatten(self.0.await);
            let _ = this.update(cx, |this, cx| match result {
                Ok(value) => done(this, value, cx),
                Err(message) => cx.emit(CommandFailed(message)),
            });
        })
        .detach();
    }
}

/// Un travail qui panique est un échec comme un autre.
pub(super) fn flatten<T, E: std::fmt::Display>(
    joined: std::result::Result<Result<T>, E>,
) -> std::result::Result<T, SharedString> {
    match joined {
        Ok(result) => result.map_err(|e| e.to_string().into()),
        Err(e) => Err(e.to_string().into()),
    }
}

// ---------------------------------------------------------------------------
// Projet d'un onglet
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Accueil : aucun projet.
    Empty,
    Opening,
    Ready,
    Failed(SharedString),
}

/// Le projet d'un onglet. Émet les `CoreEvent` de ce projet, et d'eux seuls.
pub struct Workspace {
    core: Core,
    id: WorkspaceId,
    root: Option<PathBuf>,
    status: Status,
    lease: Option<Holder>,
    lease_warning: Option<SharedString>,
    /// Fichiers de l'éditeur non enregistrés : la fermeture les protège.
    unsaved: Vec<PathBuf>,
    /// Skill modifié et pas enregistré dans la page Skills : protégé de même.
    draft: Option<PathBuf>,
}

impl EventEmitter<CoreEvent> for Workspace {}

impl Workspace {
    fn new(core: Core, id: WorkspaceId) -> Self {
        Self {
            core,
            id,
            root: None,
            status: Status::Empty,
            lease: None,
            lease_warning: None,
            unsaved: Vec::new(),
            draft: None,
        }
    }

    pub fn core(&self) -> &Core {
        &self.core
    }

    /// Propriétaire à donner au cœur pour un terminal, un serveur de langage ou un débogueur : ils
    /// s'arrêtent alors avec l'onglet.
    pub fn id(&self) -> &WorkspaceId {
        &self.id
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Instance qui pilote le projet quand ce n'est pas celle-ci : l'orchestrateur y est en
    /// lecture seule (le cœur refuse les actions, `lease::ensure`).
    pub fn driven_elsewhere(&self) -> Option<&Holder> {
        self.lease.as_ref()
    }

    /// Raison pour laquelle le bail n'a pas pu être pris.
    pub fn lease_warning(&self) -> Option<&SharedString> {
        self.lease_warning.as_ref()
    }

    /// Fichiers de l'éditeur non enregistrés.
    pub fn unsaved(&self) -> &[PathBuf] {
        &self.unsaved
    }

    pub fn set_unsaved(&mut self, files: Vec<PathBuf>) {
        self.unsaved = files;
    }

    /// Skill modifié et pas enregistré dans la page Skills.
    pub fn draft(&self) -> Option<&Path> {
        self.draft.as_deref()
    }

    pub fn set_draft(&mut self, file: Option<PathBuf>) {
        self.draft = file;
    }

    /// Ouvre un projet dans cet onglet, par le cœur.
    fn open(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root = Some(root.clone());
        self.status = Status::Opening;
        cx.notify();
        let (core, id) = (self.core.clone(), self.id.clone());
        let opening = executor::spawn(async move {
            let ProjectInfo { root, .. } = project::project_open(&core, &root.slash(), id).await?;
            let holder = lease::project_lease(&core, &root).await?;
            let warning = lease::project_lease_warning(&core, &root).await?;
            Ok((PathBuf::from(root), holder, warning))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(opening.await);
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((root, holder, warning)) => {
                        this.root = Some(root);
                        this.lease = holder;
                        this.lease_warning = warning.map(Into::into);
                        this.status = Status::Ready;
                    }
                    Err(message) => this.status = Status::Failed(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn receive(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        if let CoreEvent::Project { event, .. } = &event {
            match event {
                ProjectEvent::LeaseChanged(holder) => self.lease = holder.clone(),
                ProjectEvent::LeaseWarning(reason) => {
                    self.lease_warning = reason.clone().map(Into::into)
                }
                _ => {}
            }
        }
        cx.emit(event);
        cx.notify();
    }
}

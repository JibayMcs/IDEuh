//! Serveurs de langage d'un projet. [`LspProject`] est l'état commun à l'éditeur, au panneau
//! Problèmes et à la pastille d'état : il porte le gestionnaire du cœur
//! (`ideuh_core::lsp_client::LanguageServers`), lui transmet la vie des fichiers ouverts, et reçoit
//! sur le fil principal ce que les serveurs annoncent.
//!
//! Démarrage, mise en veille, choix du serveur : tout est décidé par le cœur, avec les réglages
//! communs aux deux versions.

mod health;
pub(in crate::ui) mod install;
mod log;
mod status;
#[cfg(test)]
pub mod tests;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{Context, Entity, EventEmitter, SharedString, Subscription, Task};
use gpui_component::input::{InputEdit, Rope};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, WorkspaceId, executor};
use ideuh_core::lsp_client::client::{
    ClientEvent, ClientHost, ClientOptions, ClientState, ClientStatus, LanguageClient, StatusReason,
};
use ideuh_core::lsp_client::document::editor_language;
use ideuh_core::lsp_client::jsonrpc::BoxFuture;
use ideuh_core::lsp_client::manager::{Backend, LanguageServers, StartReason, language_for};
use ideuh_core::lsp_client::position::{Position, Range, TextEdit};
use ideuh_core::lsp_client::types::{Diagnostic, Severity, WorkspaceEdit};
use ideuh_core::settings::AnalysisMode;
use ideuh_core::toolchain::{Language, LanguageStatus};

use self::install::Install;
use super::i18n::{lang, t, t_with};
use crate::app::{self, AppState, Status, Workspace};
pub use health::Health;
pub(in crate::ui) use status::show_log;
pub use status::{badge, banner, project_health, subject};

/// Lignes de journal gardées par serveur.
const LOG_LINES: usize = 2_000;

/// Langage du catalogue qui sert un fichier, s'il y en a un.
pub fn language_of(path: &Path) -> Option<&'static Language> {
    language_for(editor_language(path)?)
}

/// Réponse à une édition demandée par un serveur. Détruite sans réponse, elle vaut un refus.
#[derive(Debug, Clone)]
pub struct Reply(smol::channel::Sender<bool>);

impl Reply {
    pub fn send(&self, applied: bool) {
        let _ = self.0.try_send(applied);
    }
}

/// Édition qu'un serveur demande d'appliquer.
#[derive(Debug, Clone)]
pub struct ApplyEdit {
    pub edit: WorkspaceEdit,
    pub title: String,
    /// À montrer avant de l'appliquer.
    pub preview: bool,
    pub reply: Reply,
}

/// Ce que l'éditeur doit savoir ; le reste (états, journaux) s'observe.
#[derive(Debug, Clone)]
pub enum LspUpdate {
    /// Les serveurs peuvent recevoir les documents déjà ouverts.
    Started,
    /// Les diagnostics d'un fichier ont changé : [`LspProject::diagnostics`].
    Diagnostics(PathBuf),
    Notice(SharedString),
    OpenAt {
        path: PathBuf,
        range: Option<Range>,
    },
    Apply(ApplyEdit),
}

impl EventEmitter<LspUpdate> for LspProject {}

/// La boîte à outils change depuis les réglages, pour tous les projets ouverts.
#[derive(Debug, Clone)]
pub enum ToolchainChange {
    /// Un langage va être désinstallé : son serveur s'arrête, l'envoyeur étant gardé jusque-là.
    Removing(&'static str, smol::channel::Sender<()>),
    /// Un langage vient d'être installé ou désinstallé.
    Changed(&'static str),
}

impl EventEmitter<ToolchainChange> for AppState {}

/// Message d'un serveur, en route vers le fil principal. Un seul canal : l'ordre est gardé.
enum Message {
    Event {
        language: String,
        event: ClientEvent,
    },
    Apply {
        language: String,
        request: ApplyEdit,
    },
}

/// L'éditeur vu par les clients du cœur, qui l'appellent depuis n'importe quel fil.
struct Host(smol::channel::Sender<Message>);

impl ClientHost for Host {
    fn event(&self, language: &str, event: ClientEvent) {
        let language = language.to_string();
        let _ = self.0.try_send(Message::Event { language, event });
    }

    fn apply_edit(
        &self,
        language: &str,
        edit: WorkspaceEdit,
        title: String,
        preview: bool,
    ) -> BoxFuture<bool> {
        let (reply, answer) = smol::channel::bounded(1);
        let request = ApplyEdit {
            edit,
            title,
            preview,
            reply: Reply(reply),
        };
        let language = language.to_string();
        let _ = self.0.try_send(Message::Apply { language, request });
        Box::pin(async move { answer.recv().await.unwrap_or(false) })
    }
}

/// Journal d'un serveur.
#[derive(Default)]
struct Log {
    lines: VecDeque<String>,
    version: u64,
}

/// Nombre de problèmes par gravité.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub errors: usize,
    pub warnings: usize,
    /// Informations et suggestions.
    pub infos: usize,
}

impl Counts {
    fn of(&mut self, severity: Severity) -> &mut usize {
        match severity {
            Severity::Error => &mut self.errors,
            Severity::Warning => &mut self.warnings,
            Severity::Info | Severity::Hint => &mut self.infos,
        }
    }

    fn add(&mut self, list: &[Diagnostic]) {
        list.iter().for_each(|d| *self.of(d.severity) += 1);
    }

    fn remove(&mut self, list: &[Diagnostic]) {
        list.iter().for_each(|d| *self.of(d.severity) -= 1);
    }
}

/// Diagnostics d'un fichier, par serveur.
type FileProblems = BTreeMap<String, Vec<Diagnostic>>;

pub struct LspProject {
    core: Core,
    workspace: Entity<Workspace>,
    /// `None` tant que le projet n'est pas ouvert et les serveurs disponibles pas connus.
    servers: Option<LanguageServers>,
    starting: Option<Task<()>>,
    /// État et journal de chaque serveur, par langage du catalogue.
    statuses: HashMap<String, ClientStatus>,
    logs: HashMap<String, Log>,
    problems: BTreeMap<PathBuf, FileProblems>,
    /// Tenu à jour avec `problems`.
    counts: Counts,
    /// Change avec `problems` : ce qui les affiche ne les relit qu'alors.
    problems_version: u64,
    /// Boîte à outils : ce qui est installé pour chaque langage.
    languages: Vec<LanguageStatus>,
    installs: HashMap<&'static str, Install>,
    sender: smol::channel::Sender<Message>,
    _reading: Task<()>,
    _subscriptions: [Subscription; 6],
}

/// Serveurs réels, sauf dans les tests, qui ne lancent jamais ceux de la machine.
fn backend(core: &Core, owner: &WorkspaceId, cx: &gpui::App) -> Arc<dyn Backend> {
    #[cfg(test)]
    {
        let _ = (core, owner);
        tests::backend(cx)
    }
    #[cfg(not(test))]
    {
        let _ = cx;
        Arc::new(ideuh_core::lsp_client::CoreBackend::new(
            core.clone(),
            owner.clone(),
        ))
    }
}

impl LspProject {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let (sender, messages) = smol::channel::unbounded();
        let reading = cx.spawn(async move |this, cx| {
            while let Ok(message) = messages.recv().await {
                if this
                    .update(cx, |this, cx| this.receive(message, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        let subscriptions = [
            cx.observe(&workspace, |this, _, cx| this.start(cx)),
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, _| {
                if let CoreEvent::Project {
                    event: ProjectEvent::FsChanged(change),
                    ..
                } = event
                    && let Some(servers) = this.servers.clone()
                {
                    let paths = change.paths.iter().map(PathBuf::from).collect();
                    executor::spawn(async move { servers.files_changed(paths).await });
                }
            }),
            cx.subscribe(&app::state(cx), |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::SettingsChanged(_) = event {
                    if let Some(servers) = &this.servers {
                        servers.settings_changed();
                    }
                    cx.notify();
                }
            }),
            cx.subscribe(
                &app::state(cx),
                |this, _, change: &ToolchainChange, cx| match change {
                    ToolchainChange::Removing(id, stopping) => {
                        if let Some(servers) = this.servers.clone() {
                            let (id, stopping) = (*id, stopping.clone());
                            executor::spawn(async move {
                                servers.stop(id, None).await;
                                drop(stopping);
                            });
                        }
                    }
                    ToolchainChange::Changed(id) => {
                        this.installs.remove(id);
                        this.restart(id);
                        this.read_languages(cx);
                    }
                },
            ),
            // Onglet fermé ou application quittée : les serveurs s'arrêtent proprement.
            cx.on_release(|this, _| {
                if let Some(servers) = this.servers.take() {
                    executor::spawn(async move { servers.shutdown().await });
                }
            }),
            cx.on_app_quit(|this, _| {
                let servers = this.servers.take();
                async move {
                    if let Some(servers) = servers {
                        let _ = executor::spawn(async move { servers.shutdown().await }).await;
                    }
                }
            }),
        ];
        let mut this = Self {
            core: workspace.read(cx).core().clone(),
            workspace,
            servers: None,
            starting: None,
            statuses: HashMap::new(),
            logs: HashMap::new(),
            problems: BTreeMap::new(),
            counts: Counts::default(),
            problems_version: 0,
            languages: Vec::new(),
            installs: HashMap::new(),
            sender,
            _reading: reading,
            _subscriptions: subscriptions,
        };
        this.start(cx);
        this
    }

    /// Prépare les serveurs du projet dès qu'il est ouvert ; aucun ne démarre ici.
    fn start(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        if self.servers.is_some() || self.starting.is_some() || *workspace.status() != Status::Ready
        {
            return;
        }
        let Some(root) = workspace.root().map(Path::to_path_buf) else {
            return;
        };
        let backend = backend(&self.core, workspace.id(), cx);
        let options = ClientOptions {
            locale: lang().code().into(),
            ..ClientOptions::default()
        };
        let host = Arc::new(Host(self.sender.clone()));
        let servers = LanguageServers::new(root, backend, host, options);
        self.read_languages(cx);
        self.starting = Some(cx.spawn(async move |this, cx| {
            let ready = servers.clone();
            let _ = executor::spawn(async move { ready.start().await }).await;
            let _ = this.update(cx, |this, cx| {
                this.servers = Some(servers);
                this.starting = None;
                cx.emit(LspUpdate::Started);
                cx.notify();
            });
        }));
    }

    // -----------------------------------------------------------------------
    // Documents, transmis par l'éditeur
    // -----------------------------------------------------------------------

    /// Un fichier est ouvert. `by_user` : par un geste, ce qui démarre l'analyse « à la demande ».
    pub fn opened(&self, path: &Path, text: &str, by_user: bool) {
        if let (Some(servers), Some(language)) = (&self.servers, editor_language(path)) {
            servers.open(path, language, text, by_user);
        }
    }

    /// Modifications dans l'ordre, chacune avec le texte qu'elle laisse.
    pub fn edited(&self, path: &Path, edits: &[(InputEdit, Rope)]) {
        let Some(servers) = self
            .servers
            .as_ref()
            .filter(|_| language_of(path).is_some())
        else {
            return;
        };
        let position = |row: usize, column: usize| Position::new(row as u32, column as u32);
        let changes: Vec<TextEdit> = edits
            .iter()
            .map(|(edit, text)| {
                let (start, end) = (edit.start_position, edit.old_end_position);
                TextEdit {
                    range: Range::new(
                        position(start.row, start.column),
                        position(end.row, end.column),
                    ),
                    new_text: text.slice(edit.start_byte..edit.new_end_byte).to_string(),
                }
            })
            .collect();
        servers.change(path, &changes);
    }

    pub fn saved(&self, path: &Path) {
        if let Some(servers) = &self.servers {
            servers.did_save(path);
        }
    }

    pub fn closed(&self, path: &Path) {
        if let Some(servers) = &self.servers {
            servers.close(path);
        }
    }

    /// Clic ou frappe dans un fichier : démarre l'analyse de son langage si elle dort.
    pub fn interacted(&self, path: &Path) {
        if let (Some(servers), Some(language)) = (&self.servers, editor_language(path)) {
            servers.activate(language, StartReason::FileInteraction);
        }
    }

    /// Client prêt à répondre pour ce fichier.
    pub fn client_for(&self, path: &Path) -> Option<LanguageClient> {
        self.servers.as_ref()?.client_for(path)
    }

    /// Clients de tous les langages qui tournent.
    pub fn clients(&self) -> Vec<LanguageClient> {
        self.servers
            .as_ref()
            .map_or_else(Vec::new, LanguageServers::clients)
    }

    // -----------------------------------------------------------------------
    // Annonces des serveurs
    // -----------------------------------------------------------------------

    fn receive(&mut self, message: Message, cx: &mut Context<Self>) {
        let (language, event) = match message {
            Message::Event { language, event } => (language, event),
            Message::Apply { language, request } => {
                // Les documents ont pu changer depuis que le serveur a calculé ses positions.
                let clients = self.servers.iter().flat_map(LanguageServers::clients);
                let mut clients = clients.filter(|client| client.language().id == language);
                if clients.any(|client| client.is_current(&request.edit)) {
                    cx.emit(LspUpdate::Apply(request));
                }
                return;
            }
        };
        match event {
            ClientEvent::Status(status) => {
                self.statuses.insert(language, status);
            }
            ClientEvent::Log(line) => {
                let Log { lines, version } = self.logs.entry(language).or_default();
                lines.extend(line.lines().map(String::from));
                let extra = lines.len().saturating_sub(LOG_LINES);
                lines.drain(..extra);
                *version += 1;
            }
            ClientEvent::Notify(message) => cx.emit(LspUpdate::Notice(message.into())),
            ClientEvent::Diagnostics { path, list } => {
                let files = self.problems.entry(path.clone()).or_default();
                self.counts.add(&list);
                let old = match list.is_empty() {
                    true => files.remove(&language),
                    false => files.insert(language, list),
                };
                self.counts.remove(&old.unwrap_or_default());
                self.problems_version += 1;
                if files.is_empty() {
                    self.problems.remove(&path);
                }
                cx.emit(LspUpdate::Diagnostics(path));
            }
            ClientEvent::DiagnosticsCleared => {
                self.problems.retain(|path, files| {
                    if let Some(old) = files.remove(&language) {
                        self.counts.remove(&old);
                        self.problems_version += 1;
                        cx.emit(LspUpdate::Diagnostics(path.clone()));
                    }
                    !files.is_empty()
                });
            }
            ClientEvent::OpenAt { path, range } => cx.emit(LspUpdate::OpenAt { path, range }),
            // Pas de CodeLens dans cette version.
            ClientEvent::RefreshCodeLenses => return,
        }
        cx.notify();
    }

    /// Diagnostics d'un fichier, tous serveurs confondus.
    pub fn diagnostics(&self, path: &Path) -> impl Iterator<Item = &Diagnostic> {
        self.problems
            .get(path)
            .into_iter()
            .flat_map(|files| files.values().flatten())
    }

    /// Fichiers qui ont des diagnostics.
    pub fn files_with_problems(&self) -> impl Iterator<Item = &Path> {
        self.problems.keys().map(PathBuf::as_path)
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Change à chaque changement des diagnostics d'un fichier.
    pub fn problems_version(&self) -> u64 {
        self.problems_version
    }

    // -----------------------------------------------------------------------
    // État des serveurs
    // -----------------------------------------------------------------------

    pub fn status(&self, language: &str) -> Option<&ClientStatus> {
        self.statuses.get(language)
    }

    /// Un serveur au moins tourne ou démarre.
    pub fn is_running(&self) -> bool {
        self.statuses.values().any(running)
    }

    /// Ce que vaut l'analyse, vue du fichier `path` s'il y en a un.
    pub fn health(&self, path: Option<&Path>, mode: AnalysisMode) -> Health {
        let subject = path.and_then(|path| {
            let language = language_of(path)?;
            Some(health::Subject {
                language,
                missing: self.missing(path).is_some(),
                install: self.installing(language.id),
            })
        });
        let statuses = self.statuses.iter().map(|(id, s)| (id.as_str(), s));
        health::health(mode, self.servers.is_none(), subject, statuses)
    }

    /// Langage de `path` qu'aucun serveur disponible n'analyse, proposition écartée ou non.
    pub fn missing(&self, path: &Path) -> Option<&'static Language> {
        self.servers.as_ref()?.missing_for(editor_language(path)?)
    }

    /// Repropose l'installation d'un langage écarté par « Plus tard ». N'installe rien.
    pub fn restore_offer(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(servers) = &self.servers {
            servers.restore_offer(id);
        }
        cx.notify();
    }

    pub fn log(&self, language: &str) -> impl Iterator<Item = &String> {
        let log = self.logs.get(language);
        log.into_iter().flat_map(|log| &log.lines)
    }

    /// Change à chaque ligne ajoutée au journal.
    pub fn log_version(&self, language: &str) -> u64 {
        self.logs.get(language).map_or(0, |log| log.version)
    }

    /// Démarre le serveur d'un langage, à la demande de l'utilisateur.
    pub fn start_now(&self, language: &Language) {
        if let (Some(servers), Some(name)) = (&self.servers, language.monaco.first()) {
            servers.activate(name, StartReason::Menu);
        }
    }

    fn sleep(&self, id: &'static str) {
        if let Some(servers) = self.servers.clone() {
            executor::spawn(async move { servers.sleep(id).await });
        }
    }

    /// Met en veille tous les serveurs démarrés.
    pub fn sleep_all(&self) {
        let Some(servers) = &self.servers else {
            return;
        };
        for (id, _) in self.statuses.iter().filter(|(_, status)| running(status)) {
            let (servers, id) = (servers.clone(), id.clone());
            executor::spawn(async move { servers.sleep(&id).await });
        }
    }

    /// Langage de `path` dont le serveur est installé mais ne tourne pas.
    pub fn startable(&self, path: &Path) -> Option<&'static Language> {
        let language = language_of(path)?;
        let installed = self
            .language_status(language.id)
            .is_some_and(|l| l.installed);
        let idle = !self.status(language.id).is_some_and(running);
        (installed && idle).then_some(language)
    }

    pub(in crate::ui) fn restart(&self, id: &'static str) {
        if let Some(servers) = self.servers.clone() {
            executor::spawn(async move { servers.restart(id).await });
        }
    }
}

fn running(status: &ClientStatus) -> bool {
    matches!(status.state, ClientState::Starting | ClientState::Ready)
}

/// Explication d'un état, dans la langue de l'interface.
fn reason_text(reason: &StatusReason) -> SharedString {
    match reason {
        StatusReason::LaunchFailed(error) => error.clone().into(),
        StatusReason::InitFailed(error) => t_with("lsp.status.initFailed", &[("error", error)]),
        StatusReason::Exited(code) => {
            let code = code.map_or_else(|| "?".to_string(), |code| code.to_string());
            t_with("lsp.status.exited", &[("code", &code)])
        }
        StatusReason::Sleeping => t("lsp.status.sleeping"),
        StatusReason::Idle(minutes) => t_with(
            "lsp.status.idleTimeout",
            &[("minutes", &minutes.to_string())],
        ),
        StatusReason::Disabled => t("lsp.status.disabled"),
    }
}

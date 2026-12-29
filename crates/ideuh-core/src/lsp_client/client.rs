//! Client d'un serveur de langage : démarrage, documents ouverts, diagnostics, arrêt. Les requêtes
//! de l'éditeur sont dans `features.rs`, celles du serveur dans `server_requests.rs`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use super::document::{Document, Documents, document_language_id};
use super::jsonrpc::{BoxFuture, Connection, Result, RpcError, Transport};
use super::position::{Encoding, Range, Text, TextEdit};
use super::server_requests::Handler;
use super::types::{Diagnostic, Sources, Texts, WorkspaceEdit, client_capabilities, is_set, list, string};
use super::uri::{path_to_uri, uri_to_path};
use crate::core::{StreamSink, executor};
use crate::error::Result as CoreResult;
use crate::lsp::LspEvent;
use crate::toolchain::Language;

/// Attente après une frappe avant de redemander les diagnostics « pull ».
const PULL_DELAY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientState {
    Starting,
    Ready,
    Error,
    Stopped,
}

/// Explication d'un état. `Display` donne le texte français ; l'interface peut traduire.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StatusReason {
    #[error("{0}")]
    LaunchFailed(String),
    #[error("Initialisation impossible : {0}")]
    InitFailed(String),
    #[error("Le serveur s'est arrêté (code {})", .0.map_or("?".to_string(), |c| c.to_string()))]
    Exited(Option<i32>),
    #[error("En veille : cliquez ou tapez dans un fichier pour relancer l'analyse")]
    Sleeping,
    #[error("En veille après {0} min sans activité : cliquez ou tapez dans un fichier pour relancer")]
    Idle(u32),
    #[error("Analyse désactivée")]
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientStatus {
    pub state: ClientState,
    /// Serveur lancé, et s'il est géré par IDEuh (sinon, celui du système).
    pub server: Option<String>,
    pub managed: bool,
    pub reason: Option<StatusReason>,
    /// Travail en cours signalé par le serveur (indexation…).
    pub progress: Option<String>,
}

/// Ce que le client annonce à l'éditeur, dans l'ordre.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    Status(ClientStatus),
    /// Ligne du journal du serveur.
    Log(String),
    /// Message à montrer à l'utilisateur.
    Notify(String),
    /// Tous les diagnostics d'un fichier (liste vide : plus aucun).
    Diagnostics {
        path: PathBuf,
        list: Vec<Diagnostic>,
    },
    /// Le serveur s'arrête : ses diagnostics ne valent plus rien.
    DiagnosticsCleared,
    /// Le serveur demande d'afficher un fichier.
    OpenAt {
        path: PathBuf,
        range: Option<Range>,
    },
    /// Les CodeLens affichés sont à redemander.
    RefreshCodeLenses,
}

/// Ce que les clients attendent de l'éditeur. `language` : identifiant du catalogue (`rust`…).
/// Aucune de ces méthodes n'est appelée en tenant un verrou du client ou du gestionnaire.
pub trait ClientHost: Send + Sync {
    /// Appelé depuis n'importe quel fil ; ne doit pas bloquer longtemps.
    fn event(&self, language: &str, event: ClientEvent);

    /// Applique une édition, après aperçu si demandé ; vrai si elle l'a été.
    fn apply_edit(&self, language: &str, edit: WorkspaceEdit, title: String, preview: bool) -> BoxFuture<bool>;

    /// Texte d'un fichier fermé, pour convertir les colonnes d'un serveur en UTF-16. Bloquant.
    fn read_text(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// Serveur lancé.
pub struct Launched {
    pub transport: Arc<dyn Transport>,
    pub server: String,
    pub managed: bool,
    pub initialization_options: Value,
}

/// Lancement des serveurs : `backend.rs` pour les vrais, un serveur factice dans les tests.
pub trait Launcher: Send + Sync {
    fn launch(&self, root: &Path, language: &str, events: StreamSink<LspEvent>) -> BoxFuture<CoreResult<Launched>>;
}

#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Langue des messages du serveur (diagnostics…), s'il la gère.
    pub locale: String,
    /// Délai de l'initialisation : jdtls ou Kotlin y chargent parfois tout le projet.
    pub initialize_timeout: Duration,
    pub request_timeout: Duration,
    /// Temps laissé au serveur pour s'arrêter proprement.
    pub stop_grace: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            locale: "fr".into(),
            initialize_timeout: Duration::from_secs(300),
            request_timeout: Duration::from_secs(60),
            stop_grace: Duration::from_millis(1500),
        }
    }
}

/// Diagnostics d'un fichier. Un serveur peut en envoyer et en faire demander à la fois
/// (rust-analyzer : ceux de cargo et les siens) : les uns ne remplacent pas les autres.
#[derive(Default)]
struct FileDiagnostics {
    pushed: Vec<Diagnostic>,
    pulled: Vec<Diagnostic>,
}

impl FileDiagnostics {
    fn all(&self) -> Vec<Diagnostic> {
        self.pushed.iter().chain(&self.pulled).cloned().collect()
    }
}

#[derive(Clone, Copy)]
enum Channel {
    Pushed,
    Pulled,
}

/// Travail en cours annoncé par `$/progress`.
pub(super) struct Progress {
    pub token: Value,
    pub title: String,
    pub text: String,
}

pub(super) struct State {
    pub status: ClientStatus,
    pub progress: Vec<Progress>,
    diagnostics: BTreeMap<PathBuf, FileDiagnostics>,
    /// Dernier résultat « pull » par document, que le serveur peut confirmer sans le renvoyer.
    result_ids: HashMap<PathBuf, String>,
    /// Fichiers que le serveur veut suivre, par identifiant d'inscription.
    pub watchers: Vec<(String, Regex)>,
    /// Événements à remettre à l'éditeur, et si un fil s'en charge déjà.
    outbox: VecDeque<ClientEvent>,
    delivering: bool,
}

pub(super) struct Inner {
    language: &'static Language,
    root: PathBuf,
    host: Arc<dyn ClientHost>,
    docs: Documents,
    options: ClientOptions,
    conn: Connection,
    caps: OnceLock<Value>,
    state: Mutex<State>,
    /// Initialisé, documents ouverts chez le serveur. Ne change qu'en tenant `docs`.
    ready: AtomicBool,
    /// Arrêt voulu : la fin du processus n'est pas une panne.
    stopping: AtomicBool,
    pull_turn: AtomicU64,
    /// Prévenu quand un serveur initialisé s'arrête de lui-même.
    on_crash: OnceLock<Box<dyn Fn(LanguageClient) + Send + Sync>>,
}

/// Client d'un serveur de langage, à cloner librement. Ordre des verrous : gestionnaire, `docs`,
/// `state`.
#[derive(Clone)]
pub struct LanguageClient(pub(super) Arc<Inner>);

/// Document visé par une requête, tel qu'il était à son envoi.
pub(super) struct Target {
    pub path: PathBuf,
    pub uri: String,
    pub version: i32,
    pub text: Arc<Text>,
}

impl LanguageClient {
    pub fn new(
        language: &'static Language,
        root: impl Into<PathBuf>,
        host: Arc<dyn ClientHost>,
        docs: Documents,
        options: ClientOptions,
    ) -> Self {
        Self(Arc::new_cyclic(|inner| Inner {
            language,
            root: root.into(),
            host,
            docs,
            options,
            conn: Connection::new(Arc::new(Handler(inner.clone()))),
            caps: OnceLock::new(),
            state: Mutex::new(State {
                status: ClientStatus {
                    state: ClientState::Starting,
                    server: None,
                    managed: false,
                    reason: None,
                    progress: None,
                },
                progress: Vec::new(),
                diagnostics: BTreeMap::new(),
                result_ids: HashMap::new(),
                watchers: Vec::new(),
                outbox: VecDeque::new(),
                delivering: false,
            }),
            ready: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            pull_turn: AtomicU64::new(0),
            on_crash: OnceLock::new(),
        }))
    }

    pub(super) fn on_crash(&self, f: impl Fn(LanguageClient) + Send + Sync + 'static) {
        let _ = self.0.on_crash.set(Box::new(f));
    }

    pub(super) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn language(&self) -> &'static Language {
        self.0.language
    }

    pub fn root(&self) -> &Path {
        &self.0.root
    }

    pub(super) fn host(&self) -> &Arc<dyn ClientHost> {
        &self.0.host
    }

    pub fn status(&self) -> ClientStatus {
        self.state().status.clone()
    }

    /// Le serveur est initialisé et répond.
    pub fn is_ready(&self) -> bool {
        self.0.ready.load(Ordering::Acquire) && !self.0.conn.is_closed()
    }

    fn stopping(&self) -> bool {
        self.0.stopping.load(Ordering::Acquire)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap()
    }

    /// Capacité annoncée par le serveur (`hoverProvider`…) ; `null` si absente.
    pub(super) fn cap(&self, name: &str) -> &Value {
        self.0.caps.get().and_then(|c| c.get(name)).unwrap_or(&Value::Null)
    }

    /// Le serveur est prêt et annonce cette capacité (`hoverProvider`, `renameProvider`…).
    pub fn supports(&self, capability: &str) -> bool {
        self.is_ready() && is_set(self.cap(capability))
    }

    /// Unité des colonnes négociée avec le serveur.
    pub fn encoding(&self) -> Encoding {
        Encoding::negotiated(self.cap("positionEncoding").as_str())
    }

    // -----------------------------------------------------------------------
    // Événements
    // -----------------------------------------------------------------------

    /// Modifie l'état et remet à l'éditeur les événements qui en résultent, hors du verrou et dans
    /// l'ordre des modifications, quel que soit le fil de chacune.
    pub(super) fn update(&self, f: impl FnOnce(&mut State) -> Option<ClientEvent>) {
        let mut state = self.state();
        let event = f(&mut state);
        state.outbox.extend(event);
        if state.delivering {
            return;
        }
        state.delivering = true;
        while let Some(event) = state.outbox.pop_front() {
            drop(state);
            self.0.host.event(self.0.language.id, event);
            state = self.state();
        }
        state.delivering = false;
    }

    pub(super) fn emit(&self, event: ClientEvent) {
        self.update(|_| Some(event));
    }

    pub(super) fn log(&self, line: impl Into<String>) {
        self.emit(ClientEvent::Log(line.into()));
    }

    pub(super) fn set_status(&self, f: impl FnOnce(&mut ClientStatus)) {
        self.update(|s| {
            f(&mut s.status);
            Some(ClientEvent::Status(s.status.clone()))
        });
    }

    fn fail(&self, reason: StatusReason) {
        self.set_status(|s| {
            s.state = ClientState::Error;
            s.reason = Some(reason);
            s.progress = None;
        });
    }

    // -----------------------------------------------------------------------
    // Démarrage et arrêt
    // -----------------------------------------------------------------------

    /// Lance et initialise le serveur, puis lui ouvre les documents de son langage. Le résultat est
    /// dans l'état ([`LanguageClient::status`]).
    pub async fn start(&self, launcher: Arc<dyn Launcher>) {
        let inner = &self.0;
        self.set_status(|s| s.state = ClientState::Starting);
        let launched = launcher.launch(&inner.root, inner.language.id, inner.conn.sink()).await;
        let launched = match launched {
            Ok(l) => l,
            Err(e) if !self.stopping() => return self.fail(StatusReason::LaunchFailed(e.to_string())),
            Err(_) => return,
        };
        // Un arrêt demandé pendant le lancement a fermé la connexion : le serveur s'arrête ici.
        if let Err(e) = inner.conn.attach(launched.transport) {
            return self.fail(StatusReason::LaunchFailed(e.to_string()));
        }
        if self.stopping() {
            return;
        }
        self.set_status(|s| {
            s.server = Some(launched.server);
            s.managed = launched.managed;
        });

        let params = self.initialize_params(launched.initialization_options);
        let result = inner
            .conn
            .request("initialize", params, inner.options.initialize_timeout)
            .await;
        match result {
            Ok(mut r) => {
                let _ = inner.caps.set(r["capabilities"].take());
            }
            // Le serveur s'est arrêté : `exited` l'a déjà signalé.
            Err(RpcError::Closed) => return,
            Err(_) if self.stopping() => return,
            Err(e) => {
                inner.stopping.store(true, Ordering::Release);
                self.fail(StatusReason::InitFailed(e.to_string()));
                return inner.conn.stop(inner.options.stop_grace).await;
            }
        }
        inner.conn.notify("initialized", json!({}));

        {
            let docs = inner.docs.lock().unwrap();
            if self.stopping() || inner.conn.is_closed() {
                return;
            }
            inner.ready.store(true, Ordering::Release);
            for (path, doc) in docs.iter().filter(|(_, d)| self.serves(&d.language)) {
                self.send_open(path, doc);
            }
        }
        self.pull_soon(PULL_DELAY);
        self.set_status(|s| s.state = ClientState::Ready);
    }

    fn initialize_params(&self, options: Value) -> Value {
        let root = &self.0.root;
        let uri = path_to_uri(root);
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "IDEuh", "version": env!("CARGO_PKG_VERSION") },
            "locale": self.0.options.locale,
            "rootPath": root,
            "rootUri": uri,
            "workspaceFolders": self.workspace_folders(),
            "capabilities": client_capabilities(),
        });
        if !options.is_null() {
            params["initializationOptions"] = options;
        }
        params
    }

    pub(super) fn workspace_folders(&self) -> Value {
        let root = &self.0.root;
        let name = root.file_name().unwrap_or(root.as_os_str()).to_string_lossy();
        json!([{ "uri": path_to_uri(root), "name": name }])
    }

    /// Arrête le serveur. L'état change tout de suite ; le futur finit avec le processus arrêté.
    pub async fn stop(&self, reason: Option<StatusReason>) {
        self.0.stopping.store(true, Ordering::Release);
        self.teardown();
        self.set_status(|s| {
            s.state = ClientState::Stopped;
            s.reason = reason;
            s.progress = None;
        });
        self.0.conn.stop(self.0.options.stop_grace).await;
    }

    /// Oublie tout ce qui venait du serveur ; vrai s'il était prêt.
    fn teardown(&self) -> bool {
        let was_ready = {
            let _docs = self.0.docs.lock().unwrap();
            self.0.ready.swap(false, Ordering::AcqRel)
        };
        self.0.pull_turn.fetch_add(1, Ordering::AcqRel);
        self.update(|s| {
            s.progress.clear();
            s.result_ids.clear();
            s.watchers.clear();
            s.diagnostics.clear();
            Some(ClientEvent::DiagnosticsCleared)
        });
        was_ready
    }

    /// Le processus s'est terminé.
    pub(super) fn exited(&self, code: Option<i32>) {
        if self.stopping() {
            return;
        }
        let was_ready = self.teardown();
        self.fail(StatusReason::Exited(code));
        if was_ready && let Some(on_crash) = self.0.on_crash.get() {
            on_crash(self.clone());
        }
    }

    // -----------------------------------------------------------------------
    // Synchronisation des documents
    // -----------------------------------------------------------------------

    /// Ce serveur sert-il ce langage de l'éditeur ?
    pub fn serves(&self, editor_language: &str) -> bool {
        self.0.language.monaco.contains(&editor_language)
    }

    fn send_open(&self, path: &Path, doc: &Document) {
        self.0.conn.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": path_to_uri(path),
                "languageId": document_language_id(self.0.language.id, path),
                "version": doc.version,
                "text": doc.text.as_str(),
            } }),
        );
    }

    /// 0 : rien, 1 : texte entier, 2 : modifications seulement.
    fn sync_kind(&self) -> u64 {
        let sync = self.cap("textDocumentSync");
        sync.as_u64().or_else(|| sync["change"].as_u64()).unwrap_or(1)
    }

    /// Ajoute un document au registre et l'ouvre chez le serveur. Les deux d'un bloc : un serveur qui
    /// devient prêt au même moment ne l'ouvre pas une seconde fois.
    pub(super) fn open(&self, path: &Path, doc: Document) {
        let mut docs = self.0.docs.lock().unwrap();
        if self.is_ready() {
            self.send_open(path, &doc);
        }
        docs.insert(path.to_path_buf(), doc);
        drop(docs);
        self.pull_soon(PULL_DELAY);
    }

    /// Modifie un document du registre et l'annonce au serveur.
    pub(super) fn change(&self, path: &Path, changes: &[TextEdit]) {
        self.edit(path, |doc, incremental| {
            let wire = doc.apply(changes, self.encoding());
            incremental.then_some(wire)
        });
    }

    /// Remplace le texte d'un document (relu sur le disque, par exemple).
    pub(super) fn replace(&self, path: &Path, text: &str) {
        self.edit(path, |doc, _| {
            doc.set_text(text);
            None
        });
    }

    /// `edit` rend les modifications à envoyer, ou `None` pour envoyer le texte entier.
    fn edit(&self, path: &Path, edit: impl FnOnce(&mut Document, bool) -> Option<Vec<Value>>) {
        let mut docs = self.0.docs.lock().unwrap();
        let Some(doc) = docs.get_mut(path) else { return };
        let kind = self.sync_kind();
        let changes = edit(doc, kind == 2);
        if !self.is_ready() || kind == 0 {
            return;
        }
        let changes = changes.unwrap_or_else(|| vec![json!({ "text": doc.text.as_str() })]);
        // Envoyé en tenant le registre : les versions arrivent dans l'ordre.
        self.0.conn.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": path_to_uri(path), "version": doc.version },
                "contentChanges": changes,
            }),
        );
        drop(docs);
        self.pull_soon(PULL_DELAY);
    }

    /// Retire un document du registre et le ferme chez le serveur. Ses diagnostics restent connus :
    /// le fichier est fermé, pas corrigé.
    pub(super) fn close(&self, path: &Path) {
        let mut docs = self.0.docs.lock().unwrap();
        if docs.remove(path).is_some() && self.is_ready() {
            let uri = path_to_uri(path);
            self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri } }));
        }
        drop(docs);
        self.state().result_ids.remove(path);
    }

    /// Document enregistré depuis l'éditeur.
    pub fn did_save(&self, path: &Path) {
        let Some(target) = self.target(path) else { return };
        let save = &self.cap("textDocumentSync")["save"];
        if !is_set(save) {
            return;
        }
        let mut params = json!({ "textDocument": { "uri": target.uri } });
        if save["includeText"] == true {
            params["text"] = target.text.as_str().into();
        }
        self.0.conn.notify("textDocument/didSave", params);
        self.pull_soon(Duration::ZERO);
    }

    /// Fichiers modifiés hors de l'éditeur (assistant, Git…), et s'ils existent encore : le serveur
    /// est prévenu de ceux qu'il suit. Les documents ouverts lui arrivent déjà par l'éditeur.
    pub fn files_changed(&self, changes: &[(PathBuf, bool)]) {
        if !self.is_ready() {
            return;
        }
        let open: Vec<bool> = {
            let docs = self.0.docs.lock().unwrap();
            let own = |p: &PathBuf| docs.get(p).is_some_and(|d| self.serves(&d.language));
            changes.iter().map(|(p, _)| own(p)).collect()
        };
        let relevant: Vec<Value> = {
            use crate::platform::Slash;
            let state = self.state();
            changes
                .iter()
                .zip(open)
                .filter(|((p, _), open)| !open && state.watchers.iter().any(|(_, w)| w.is_match(&p.slash())))
                .map(|((p, exists), _)| json!({ "uri": path_to_uri(p), "type": if *exists { 2 } else { 3 } }))
                .collect()
        };
        if !relevant.is_empty() {
            self.0
                .conn
                .notify("workspace/didChangeWatchedFiles", json!({ "changes": relevant }));
        }
    }

    /// Document ouvert chez ce serveur, tel qu'il est maintenant.
    pub(super) fn target(&self, path: &Path) -> Option<Target> {
        let docs = self.0.docs.lock().unwrap();
        let doc = docs.get(path).filter(|d| self.is_ready() && self.serves(&d.language))?;
        Some(Target {
            path: path.to_path_buf(),
            uri: path_to_uri(path),
            version: doc.version,
            text: doc.text.clone(),
        })
    }

    /// Le document n'a pas changé depuis l'envoi de la requête.
    pub(super) fn is_unchanged(&self, target: &Target) -> bool {
        let docs = self.0.docs.lock().unwrap();
        docs.get(&target.path).is_some_and(|d| d.version == target.version)
    }

    /// Les documents ouverts sont encore ceux sur lesquels le serveur a calculé cette édition.
    /// À vérifier juste avant de l'appliquer.
    pub fn is_current(&self, edit: &WorkspaceEdit) -> bool {
        use super::types::FileEdit;
        let docs = self.0.docs.lock().unwrap();
        edit.steps.iter().all(|step| match step {
            FileEdit::Edit {
                path,
                version: Some(version),
                ..
            } => docs.get(path).is_none_or(|d| d.version == *version),
            _ => true,
        })
    }

    /// Textes des fichiers cités par une réponse : ceux des documents ouverts, et si le serveur ne
    /// compte pas en UTF-8, ceux des autres, lus sur le disque (bloquant).
    pub(super) fn texts_now(&self, sources: &Sources) -> Texts {
        let encoding = self.encoding();
        let mut by_path: HashMap<PathBuf, Arc<Text>> = {
            let docs = self.0.docs.lock().unwrap();
            sources
                .iter()
                .filter_map(|(path, source)| Some((path.clone(), docs.get(source)?.text.clone())))
                .collect()
        };
        if encoding != Encoding::Utf8 {
            for (path, source) in sources {
                if !by_path.contains_key(path)
                    && let Some(text) = self.0.host.read_text(source)
                {
                    by_path.insert(path.clone(), Arc::new(Text::new(text)));
                }
            }
        }
        Texts { encoding, by_path }
    }

    pub(super) async fn texts(&self, sources: Sources) -> Texts {
        let client = self.clone();
        let encoding = self.encoding();
        executor::spawn_blocking(move || client.texts_now(&sources))
            .await
            .unwrap_or_else(|_| Texts {
                encoding,
                by_path: HashMap::new(),
            })
    }

    // -----------------------------------------------------------------------
    // Diagnostics
    // -----------------------------------------------------------------------

    /// Diagnostics connus d'un fichier.
    pub fn diagnostics(&self, path: &Path) -> Vec<Diagnostic> {
        self.state().diagnostics.get(path).map(|d| d.all()).unwrap_or_default()
    }

    /// Fichiers qui ont des diagnostics (panneau « Problèmes »).
    pub fn problems(&self) -> BTreeMap<PathBuf, Vec<Diagnostic>> {
        let state = self.state();
        let all = state.diagnostics.iter().map(|(p, d)| (p.clone(), d.all()));
        all.filter(|(_, list)| !list.is_empty()).collect()
    }

    fn set_diagnostics(&self, path: &Path, channel: Channel, found: Vec<Diagnostic>) {
        self.update(|s| {
            let file = s.diagnostics.entry(path.to_path_buf()).or_default();
            match channel {
                Channel::Pushed => file.pushed = found,
                Channel::Pulled => file.pulled = found,
            }
            let list = file.all();
            if list.is_empty() {
                s.diagnostics.remove(path);
            }
            Some(ClientEvent::Diagnostics {
                path: path.to_path_buf(),
                list,
            })
        });
    }

    /// `textDocument/publishDiagnostics`. Bloquant : appelé sur le fil de lecture.
    pub(super) fn published(&self, params: &Value) {
        let Some(path) = params["uri"].as_str().and_then(uri_to_path) else {
            return;
        };
        let items = list(&params["diagnostics"]);
        let sources = if items.is_empty() {
            Sources::new()
        } else {
            vec![(path.clone(), path.clone())]
        };
        let texts = self.texts_now(&sources);
        let found = items.iter().filter_map(|d| texts.diagnostic(&path, d)).collect();
        self.set_diagnostics(&path, Channel::Pushed, found);
    }

    /// Diagnostics « pull » (LSP 3.17, ex. TypeScript 7) : le client les demande. Après une
    /// ouverture ou une frappe, on redemande ceux de tous les documents ouverts : une erreur peut
    /// dépendre d'un autre fichier (`interFileDependencies`).
    pub(super) fn pull_soon(&self, delay: Duration) {
        if !self.supports("diagnosticProvider") {
            return;
        }
        let turn = self.0.pull_turn.fetch_add(1, Ordering::AcqRel) + 1;
        let weak = Arc::downgrade(&self.0);
        executor::spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(client) = weak.upgrade().map(LanguageClient) else {
                return;
            };
            // Une demande plus récente la remplace.
            if client.0.pull_turn.load(Ordering::Acquire) != turn {
                return;
            }
            let paths: Vec<PathBuf> = {
                let docs = client.0.docs.lock().unwrap();
                let own = docs.iter().filter(|(_, d)| client.serves(&d.language));
                own.map(|(p, _)| p.clone()).collect()
            };
            for path in paths {
                let client = client.clone();
                executor::spawn(async move { client.pull(&path).await });
            }
        });
    }

    async fn pull(&self, path: &Path) {
        let Some(target) = self.target(path) else { return };
        let mut params = json!({ "textDocument": { "uri": target.uri } });
        if let Some(id) = string(&self.cap("diagnosticProvider")["identifier"]) {
            params["identifier"] = id.into();
        }
        let previous = self.state().result_ids.get(path).cloned();
        if let Some(id) = previous {
            params["previousResultId"] = id.into();
        }
        let Ok(report) = self.request("textDocument/diagnostic", params).await else {
            return;
        };
        // Fermé ou modifié entre-temps (une autre demande suit), ou serveur arrêté.
        if !self.is_unchanged(&target) || !self.is_ready() {
            return;
        }
        if let Some(id) = string(&report["resultId"]) {
            self.state().result_ids.insert(path.to_path_buf(), id);
        }
        if report["kind"] == "full" {
            let texts = Texts::single(self.encoding(), path, &target.text);
            let items = list(&report["items"]).iter();
            let found = items.filter_map(|d| texts.diagnostic(path, d)).collect();
            self.set_diagnostics(path, Channel::Pulled, found);
        }
    }

    /// Requête au serveur, avec le délai habituel ; un échec est noté dans son journal.
    pub(super) async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let result = self
            .0
            .conn
            .request(method, params, self.0.options.request_timeout)
            .await;
        if let Err(e) = &result
            && *e != RpcError::Cancelled
        {
            self.log(format!("{method} : {e}"));
        }
        result
    }

    pub(super) fn notify(&self, method: &str, params: Value) {
        self.0.conn.notify(method, params);
    }
}

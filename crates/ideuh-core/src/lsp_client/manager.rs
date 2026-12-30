//! Serveurs de langage d'un projet ouvert : choix du serveur d'après le langage, démarrage à la
//! demande, mise en veille, relance.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;
use std::time::{Duration, Instant};

use super::client::{ClientHost, ClientOptions, LanguageClient, Launcher, StatusReason};
use super::document::{Document, Documents};
use super::position::{Encoding, TextEdit};
use super::types::ProjectSymbol;
use crate::core::executor;
use crate::settings::{Analysis, AnalysisMode, LspLanguage};
use crate::toolchain::{LANGUAGES, Language};

/// Un serveur qui s'arrête de lui-même plus souvent que cela n'est plus relancé d'office.
const MAX_CRASHES: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(5 * 60);
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// Ce que le gestionnaire attend d'IDEuh, en plus du lancement.
pub trait Backend: Launcher {
    /// Réglages de l'analyse (mode, mise en veille).
    fn analysis(&self) -> Analysis;
    /// Réglages d'un langage : les changer relance son serveur.
    fn language_settings(&self, id: &str) -> LspLanguage;
    /// Langages dont le serveur peut démarrer : copie gérée installée, ou serveur du système choisi
    /// et trouvé. Bloquant (disque).
    fn available(&self) -> Vec<&'static str>;
}

/// Pourquoi un serveur démarre, pour son journal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartReason {
    #[error("interaction avec un fichier")]
    FileInteraction,
    #[error("mode automatique, fichier ouvert")]
    AutoOpen,
    #[error("ouverture de {0} par l'utilisateur")]
    UserOpen(String),
    #[error("« Démarrer l'analyse » (menu)")]
    Menu,
    #[error("redémarrage")]
    Restart,
    #[error("relance après un arrêt inattendu")]
    Crash,
    /// Autre raison, déjà rédigée.
    #[error("{0}")]
    Other(String),
}

struct Running {
    client: LanguageClient,
    last_activity: Instant,
}

struct State {
    clients: BTreeMap<&'static str, Running>,
    /// Serveurs en cours d'arrêt, et le démarrage demandé entre-temps : deux serveurs du même
    /// projet se disputeraient leur index (jdtls).
    stopping: HashMap<&'static str, Option<StartReason>>,
    available: HashSet<&'static str>,
    /// Installations refusées (« Pas maintenant »), pour la session.
    dismissed: HashSet<&'static str>,
    crashes: HashMap<&'static str, Vec<Instant>>,
    /// Réglages déjà appliqués.
    mode: AnalysisMode,
    settings: Vec<LspLanguage>,
    closed: bool,
}

struct Inner {
    root: PathBuf,
    backend: Arc<dyn Backend>,
    host: Arc<dyn ClientHost>,
    options: ClientOptions,
    docs: Documents,
    state: Mutex<State>,
}

/// Serveurs de langage d'un projet, à cloner librement. `open`, `change`, `close` et `activate` ne
/// bloquent pas : elles s'appellent depuis le fil de l'interface.
#[derive(Clone)]
pub struct LanguageServers(Arc<Inner>);

/// Langage du catalogue qui sert un langage de l'éditeur (`javascript` : TypeScript).
pub fn language_for(editor_language: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.monaco.contains(&editor_language))
}

fn all_settings(backend: &dyn Backend) -> Vec<LspLanguage> {
    LANGUAGES.iter().map(|l| backend.language_settings(l.id)).collect()
}

impl LanguageServers {
    /// Rien ne démarre avant [`LanguageServers::start`].
    pub fn new(
        root: impl Into<PathBuf>,
        backend: Arc<dyn Backend>,
        host: Arc<dyn ClientHost>,
        options: ClientOptions,
    ) -> Self {
        let state = State {
            clients: BTreeMap::new(),
            stopping: HashMap::new(),
            available: HashSet::new(),
            dismissed: HashSet::new(),
            crashes: HashMap::new(),
            mode: backend.analysis().mode,
            settings: all_settings(&*backend),
            closed: false,
        };
        let servers = Self(Arc::new(Inner {
            root: root.into(),
            backend,
            host,
            options,
            docs: Default::default(),
            state: Mutex::new(state),
        }));
        let weak = Arc::downgrade(&servers.0);
        executor::spawn(async move {
            loop {
                tokio::time::sleep(IDLE_CHECK).await;
                let Some(servers) = weak.upgrade().map(Self) else { break };
                servers.sleep_idle(Instant::now());
            }
        });
        servers
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap()
    }

    /// Cherche les serveurs disponibles, puis en mode automatique démarre ceux des documents ouverts.
    pub async fn start(&self) {
        self.refresh().await;
        if self.0.backend.analysis().mode == AnalysisMode::Auto {
            self.start_for_open_documents();
        }
    }

    /// Relit les serveurs disponibles (après une installation ou une désinstallation).
    pub async fn refresh(&self) {
        let backend = self.0.backend.clone();
        if let Ok(found) = executor::spawn_blocking(move || backend.available()).await {
            self.state().available = found.into_iter().collect();
        }
    }

    /// Arrête tous les serveurs ; plus aucun ne démarrera (projet fermé).
    pub async fn shutdown(&self) {
        let ids: Vec<_> = {
            let mut state = self.state();
            state.closed = true;
            state.clients.keys().copied().collect()
        };
        join_all(ids.into_iter().map(|id| self.stop(id, None)).collect()).await;
    }

    // -----------------------------------------------------------------------
    // Documents
    // -----------------------------------------------------------------------

    /// Un document s'ouvre dans l'éditeur. `by_user` : par un geste de l'utilisateur, ce qui démarre
    /// l'analyse « à la demande » ; sinon (session restaurée), seul le mode automatique le fait.
    pub fn open(&self, path: &Path, editor_language: &str, text: &str, by_user: bool) {
        {
            let state = self.state();
            let client = client_of(&state, editor_language);
            let known = self.0.docs.lock().unwrap().get(path).map(|d| d.text.as_str() == text);
            match (known, client) {
                (Some(true), _) => {}
                (Some(false), Some(client)) => client.replace(path, text),
                (None, Some(client)) => client.open(path, Document::new(editor_language, text)),
                (_, None) => {
                    let mut docs = self.0.docs.lock().unwrap();
                    docs.entry(path.to_path_buf())
                        .and_modify(|d| d.set_text(text))
                        .or_insert_with(|| Document::new(editor_language, text));
                }
            }
        }
        if by_user {
            let file = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            self.activate(editor_language, StartReason::UserOpen(file.into_owned()));
        } else if self.0.backend.analysis().mode == AnalysisMode::Auto
            && let Some(language) = language_for(editor_language)
        {
            self.start_language(language, StartReason::AutoOpen);
        }
    }

    /// Modifications d'un document, chacune exprimée sur le texte laissé par la précédente.
    pub fn change(&self, path: &Path, changes: &[TextEdit]) {
        self.edit(
            path,
            |client| client.change(path, changes),
            |doc| {
                doc.apply(changes, Encoding::Utf8);
            },
        );
    }

    /// Remplace tout le texte d'un document (relu sur le disque).
    pub fn replace(&self, path: &Path, text: &str) {
        self.edit(path, |client| client.replace(path, text), |doc| doc.set_text(text));
    }

    /// Le verrou du gestionnaire est tenu jusqu'au bout : aucun autre serveur ne peut reprendre le
    /// document entre le choix du client et la modification.
    fn edit(&self, path: &Path, served: impl FnOnce(&LanguageClient), alone: impl FnOnce(&mut Document)) {
        let mut state = self.state();
        let Some(language) = self.editor_language_of(path) else {
            return;
        };
        match running_of(&mut state, &language) {
            Some(running) => {
                running.last_activity = Instant::now();
                served(&running.client);
            }
            None => {
                if let Some(doc) = self.0.docs.lock().unwrap().get_mut(path) {
                    alone(doc);
                }
            }
        }
    }

    pub fn close(&self, path: &Path) {
        let state = self.state();
        let language = self.editor_language_of(path);
        match language.and_then(|l| client_of(&state, &l)) {
            Some(client) => client.close(path),
            None => {
                self.0.docs.lock().unwrap().remove(path);
            }
        }
    }

    /// Document enregistré depuis l'éditeur.
    pub fn did_save(&self, path: &Path) {
        if let Some(client) = self.client_for(path) {
            client.did_save(path);
        }
    }

    /// Fichiers modifiés hors de l'éditeur (surveillance du projet).
    pub async fn files_changed(&self, paths: Vec<PathBuf>) {
        let clients = self.clients();
        if clients.is_empty() || paths.is_empty() {
            return;
        }
        let check = move || {
            paths
                .into_iter()
                .map(|p| (p.exists(), p))
                .map(|(e, p)| (p, e))
                .collect()
        };
        let Ok(changes) = executor::spawn_blocking(check).await else {
            return;
        };
        let changes: Vec<(PathBuf, bool)> = changes;
        for client in clients {
            client.files_changed(&changes);
        }
    }

    fn editor_language_of(&self, path: &Path) -> Option<String> {
        self.0.docs.lock().unwrap().get(path).map(|d| d.language.clone())
    }

    // -----------------------------------------------------------------------
    // Clients
    // -----------------------------------------------------------------------

    /// Client prêt à répondre pour un document ouvert ; sinon, l'index du projet prend le relais.
    pub fn client_for(&self, path: &Path) -> Option<LanguageClient> {
        self.client_for_language(&self.editor_language_of(path)?)
    }

    /// Client prêt à répondre pour un langage de l'éditeur.
    pub fn client_for_language(&self, editor_language: &str) -> Option<LanguageClient> {
        client_of(&self.state(), editor_language)
            .filter(|c| c.is_ready())
            .cloned()
    }

    /// Clients prêts (renommage de fichiers : chacun peut avoir des imports à corriger).
    pub fn clients(&self) -> Vec<LanguageClient> {
        let state = self.state();
        let clients = state.clients.values().map(|r| &r.client);
        clients.filter(|c| c.is_ready()).cloned().collect()
    }

    /// Symboles de tout le projet, auprès de chaque serveur prêt, avec le langage de chacun. Un
    /// serveur en échec n'empêche pas les autres de répondre.
    pub async fn search_symbols(&self, query: &str) -> Vec<(&'static str, ProjectSymbol)> {
        let clients = self.clients();
        let searches = clients.iter().map(|client| async move {
            let found = client.workspace_symbols(query).await.unwrap_or_default();
            found.into_iter().map(|s| (client.language().id, s)).collect::<Vec<_>>()
        });
        join_all(searches.collect()).await.into_iter().flatten().collect()
    }

    /// Langage dont l'installation est à proposer pour un document (bandeau de l'éditeur).
    pub fn offer_for(&self, editor_language: &str) -> Option<&'static Language> {
        let language = self.missing_for(editor_language)?;
        (!self.state().dismissed.contains(language.id)).then_some(language)
    }

    /// Langage d'un document dont aucun serveur n'est disponible, même après « Pas maintenant » :
    /// rien ne l'analyse.
    pub fn missing_for(&self, editor_language: &str) -> Option<&'static Language> {
        let language = language_for(editor_language)?;
        let available = self.state().available.contains(language.id);
        (!available && self.0.backend.analysis().mode != AnalysisMode::Off).then_some(language)
    }

    /// Propose à nouveau un langage écarté par « Pas maintenant ». N'installe rien.
    pub fn restore_offer(&self, id: &str) {
        self.state().dismissed.remove(id);
    }

    /// « Pas maintenant » : ne plus proposer ce langage jusqu'à la fermeture du projet.
    pub fn dismiss_offer(&self, id: &str) {
        if let Some(l) = LANGUAGES.iter().find(|l| l.id == id) {
            self.state().dismissed.insert(l.id);
        }
    }

    // -----------------------------------------------------------------------
    // Démarrage, veille, relance
    // -----------------------------------------------------------------------

    /// L'utilisateur interagit avec un fichier (clic, frappe) : démarre l'analyse de son langage si
    /// besoin, et repousse sa mise en veille.
    pub fn activate(&self, editor_language: &str, reason: StartReason) {
        if let Some(language) = language_for(editor_language) {
            if let Some(running) = self.state().clients.get_mut(language.id) {
                running.last_activity = Instant::now();
                return;
            }
            self.start_language(language, reason);
        }
    }

    fn start_language(&self, language: &'static Language, reason: StartReason) {
        if self.0.backend.analysis().mode == AnalysisMode::Off {
            return;
        }
        let client = {
            let mut state = self.state();
            if state.closed || state.clients.contains_key(language.id) || !state.available.contains(language.id) {
                return;
            }
            if let Some(next) = state.stopping.get_mut(language.id) {
                *next = Some(reason);
                return;
            }
            let client = LanguageClient::new(
                language,
                &self.0.root,
                self.0.host.clone(),
                self.0.docs.clone(),
                self.0.options.clone(),
            );
            let weak = Arc::downgrade(&self.0);
            client.on_crash(move |client| {
                if let Some(servers) = weak.upgrade().map(Self) {
                    servers.crashed(client);
                }
            });
            let running = Running {
                client: client.clone(),
                last_activity: Instant::now(),
            };
            state.clients.insert(language.id, running);
            client
        };
        client.log(format!("Démarrage du serveur : {reason}"));
        let backend = self.0.backend.clone();
        executor::spawn(async move { client.start(backend).await });
    }

    fn start_for_open_documents(&self) {
        let open: HashSet<String> = {
            let docs = self.0.docs.lock().unwrap();
            docs.values().map(|d| d.language.clone()).collect()
        };
        for language in LANGUAGES.iter().filter(|l| l.monaco.iter().any(|m| open.contains(*m))) {
            self.start_language(language, StartReason::AutoOpen);
        }
    }

    fn has_open_document(&self, language: &Language) -> bool {
        let docs = self.0.docs.lock().unwrap();
        docs.values().any(|d| language.monaco.contains(&d.language.as_str()))
    }

    /// Arrête un serveur ; ses diagnostics disparaissent avec lui. L'arrêt va à son terme même si
    /// le futur est abandonné une fois commencé.
    pub async fn stop(&self, id: &str, reason: Option<StatusReason>) {
        let Some(language) = LANGUAGES.iter().find(|l| l.id == id) else {
            return;
        };
        let running = {
            let mut state = self.state();
            let Some(running) = state.clients.remove(language.id) else {
                return;
            };
            state.stopping.insert(language.id, None);
            running
        };
        let servers = self.clone();
        let work = executor::spawn(async move {
            running.client.stop(reason).await;
            let next = servers.state().stopping.remove(language.id).flatten();
            if let Some(reason) = next {
                servers.start_language(language, reason);
            }
        });
        let _ = work.await;
    }

    /// Met un serveur en veille jusqu'à la prochaine interaction.
    pub async fn sleep(&self, id: &str) {
        self.stop(id, Some(StatusReason::Sleeping)).await;
    }

    /// Relance un serveur (menu, réglage changé, installation terminée) si un document de son
    /// langage est ouvert.
    pub async fn restart(&self, id: &str) {
        self.stop(id, None).await;
        self.refresh().await;
        if let Some(language) = LANGUAGES.iter().find(|l| l.id == id) {
            self.state().crashes.remove(language.id);
            if self.has_open_document(language) {
                self.start_language(language, StartReason::Restart);
            }
        }
    }

    /// Un serveur prêt s'est arrêté de lui-même : relancé, sauf s'il recommence sans cesse. Il reste
    /// alors en erreur jusqu'à [`LanguageServers::restart`].
    fn crashed(&self, client: LanguageClient) {
        let language = client.language();
        {
            let mut state = self.state();
            // Déjà arrêté ou remplacé.
            if !state.clients.get(language.id).is_some_and(|r| r.client.is(&client)) {
                return;
            }
            let now = Instant::now();
            let crashes = state.crashes.entry(language.id).or_default();
            crashes.retain(|at| now.duration_since(*at) < CRASH_WINDOW);
            crashes.push(now);
            if crashes.len() > MAX_CRASHES || !self.has_open_document(language) {
                return;
            }
            state.clients.remove(language.id);
        }
        self.start_language(language, StartReason::Crash);
    }

    /// Met en veille les serveurs sans interaction depuis le délai réglé.
    fn sleep_idle(&self, now: Instant) {
        let minutes = self.0.backend.analysis().idle_stop_minutes;
        if minutes == 0 {
            return;
        }
        let limit = Duration::from_secs(u64::from(minutes) * 60);
        let idle: Vec<_> = {
            let state = self.state();
            let clients = state.clients.iter();
            clients
                .filter(|(_, r)| now.saturating_duration_since(r.last_activity) > limit)
                .map(|(id, _)| *id)
                .collect()
        };
        for id in idle {
            self.stop_later(id, StatusReason::Idle(minutes));
        }
    }

    fn stop_later(&self, id: &'static str, reason: StatusReason) {
        let servers = self.clone();
        executor::spawn(async move { servers.stop(id, Some(reason)).await });
    }

    /// Réglages modifiés : applique le mode d'analyse, et relance les langages dont le serveur a
    /// changé.
    pub fn settings_changed(&self) {
        let mode = self.0.backend.analysis().mode;
        let settings = all_settings(&*self.0.backend);
        let (old_mode, old_settings, running) = {
            let mut state = self.state();
            (
                std::mem::replace(&mut state.mode, mode),
                std::mem::replace(&mut state.settings, settings.clone()),
                state.clients.keys().copied().collect::<Vec<_>>(),
            )
        };
        if mode != old_mode {
            match mode {
                AnalysisMode::Off => running
                    .into_iter()
                    .for_each(|id| self.stop_later(id, StatusReason::Disabled)),
                AnalysisMode::Auto => self.start_for_open_documents(),
                AnalysisMode::OnDemand => {}
            }
        }
        for (i, language) in LANGUAGES.iter().enumerate() {
            if settings[i] != old_settings[i] {
                let servers = self.clone();
                executor::spawn(async move { servers.restart(language.id).await });
            }
        }
    }

    #[cfg(test)]
    pub(super) fn sleep_idle_at(&self, now: Instant) {
        self.sleep_idle(now);
    }
}

fn running_of<'a>(state: &'a mut State, editor_language: &str) -> Option<&'a mut Running> {
    state.clients.get_mut(language_for(editor_language)?.id)
}

fn client_of<'a>(state: &'a State, editor_language: &str) -> Option<&'a LanguageClient> {
    let running = state.clients.get(language_for(editor_language)?.id)?;
    Some(&running.client)
}

/// Mène plusieurs futurs à la fois, sur l'exécuteur de l'appelant.
async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut results: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        for (future, result) in futures.iter_mut().zip(&mut results) {
            if result.is_none()
                && let Poll::Ready(value) = future.as_mut().poll(cx)
            {
                *result = Some(value);
            }
        }
        if results.iter().any(Option::is_none) {
            return Poll::Pending;
        }
        Poll::Ready(results.iter_mut().filter_map(Option::take).collect())
    })
    .await
}

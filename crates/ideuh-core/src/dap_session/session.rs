//! La session de débogage, portée de `src/lib/debug/session.ts` : lancement d'une configuration
//! sous son adaptateur, points d'arrêt, arrêts (pile d'appels, variables), pas à pas, console.
//!
//! Deux compteurs écartent les réponses périmées : `run` change à chaque lancement ou arrêt,
//! `generation` à chaque arrêt ou reprise du programme. Aucun verrou n'est gardé pendant une
//! attente.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde_json::{Value, json};

use super::connection::{Connection, DapError, Incoming, Transport};
use super::launch::{self, Adapter, LaunchContext};
use crate::core::{StreamSink, executor};
use crate::dap::{DapEvent, DotnetOutput, NodeEnv};
use crate::error::{Error, Result};
use crate::lsp_client::jsonrpc::BoxFuture;
use crate::run::RunConfig;
use crate::toolchain::{DebuggerStatus, InstallEvent};

const MAX_CONSOLE: usize = 5000;
/// Délai laissé à l'adaptateur pour répondre à `disconnect`.
const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DebugStatus {
    #[default]
    Idle,
    Starting,
    Running,
    Stopped,
}

/// Étape du lancement, affichée pendant `Starting`.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Install,
    Download { component: String, percent: u32 },
    Extract { component: String },
    Build,
    Adapter,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    /// Absent pour une source introuvable sur le disque : cadre externe, non ouvrable.
    pub path: Option<String>,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scope {
    pub name: String,
    pub variables_reference: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub variables_reference: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleKind {
    Out,
    Err,
    Info,
    Input,
    Result,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConsoleText {
    /// Texte de l'adaptateur, du programme ou d'une erreur.
    Raw(String),
    Stopped {
        reason: String,
    },
    Exited {
        code: Option<i64>,
    },
    Ended,
    NoSession,
    /// L'adaptateur ne gère pas la condition : le point d'arrêt arrête toujours.
    ConditionIgnored {
        path: String,
        line: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleLine {
    pub kind: ConsoleKind,
    pub text: ConsoleText,
}

#[derive(Debug, Default, Clone)]
pub struct DebugState {
    pub status: DebugStatus,
    pub name: String,
    pub config_id: Option<String>,
    pub phase: Option<Phase>,
    pub thread_id: Option<i64>,
    pub threads: Vec<Thread>,
    pub frames: Vec<Frame>,
    pub frame_id: Option<i64>,
    pub scopes: Vec<Scope>,
    /// Enfants de chaque variable dépliée, par `variables_reference`.
    pub children: BTreeMap<i64, Vec<Variable>>,
    pub console: VecDeque<ConsoleLine>,
    /// Ligne où le programme est arrêté (cadre choisi).
    pub current: Option<(String, u32)>,
}

impl DebugState {
    fn clear_stop(&mut self) {
        self.frames.clear();
        self.frame_id = None;
        self.scopes.clear();
        self.children.clear();
        self.current = None;
    }
}

/// Un point d'arrêt d'un fichier (ligne à partir de 1).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Breakpoint {
    pub line: u32,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
}

impl Breakpoint {
    pub fn at(line: u32) -> Self {
        Self {
            line,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DebugEvent {
    /// Un lancement commence : montrer la vue de débogage.
    Starting,
    /// L'état a changé (hors console).
    Changed,
    Console(ConsoleLine),
    /// Ouvrir le fichier à la ligne du cadre choisi.
    Reveal {
        path: String,
        line: u32,
    },
    BreakpointsChanged {
        path: String,
    },
    /// Journal technique de l'adaptateur.
    Log(String),
}

/// Ce que la session attend de l'interface.
pub trait DebugHost: Send + Sync {
    /// Appelé depuis des fils quelconques ; ne doit pas bloquer.
    fn event(&self, event: DebugEvent);
    /// Accord pour télécharger un adaptateur manquant (`download` en octets).
    fn confirm_install(&self, name: &str, download: u64) -> BoxFuture<bool>;
}

/// Ce que la session attend du système : boîte à outils, compilation, adaptateurs.
pub trait Backend: Send + Sync {
    fn debugger_status(&self) -> Vec<DebuggerStatus>;
    fn install(&self, adapter: Adapter, events: StreamSink<InstallEvent>) -> BoxFuture<Result<()>>;
    /// Compile et rend l'exécutable.
    fn cargo_build(&self, root: &str, cwd: &str, args: Vec<String>) -> BoxFuture<Result<String>>;
    fn dotnet_build(&self, root: &str, cwd: &str, args: Vec<String>) -> BoxFuture<Result<Vec<DotnetOutput>>>;
    fn find_program(&self, root: &str, cwd: &str, name: &str) -> Result<String>;
    fn node_env(&self) -> Result<NodeEnv>;
    fn launch(
        &self,
        root: &str,
        adapter: Adapter,
        events: StreamSink<DapEvent>,
    ) -> BoxFuture<Result<Arc<dyn Transport>>>;
    /// Points d'arrêt mémorisés du projet : fichier -> lignes.
    fn breakpoints(&self, root: &str) -> BTreeMap<String, Vec<u32>>;
    /// Réécrit les points d'arrêt du projet après chaque changement (fichier -> lignes).
    fn save_breakpoints(&self, root: &str, lines: BTreeMap<String, Vec<u32>>);
}

struct Link {
    id: u64,
    conn: Connection,
    /// L'événement `initialized` est arrivé : les changements de points d'arrêt lui sont envoyés.
    configured: bool,
}

#[derive(Default)]
struct Data {
    state: DebugState,
    /// Connexions ouvertes : le parent, puis les enfants.
    links: Vec<Link>,
    next_link: u64,
    /// Celle qui porte le programme.
    target: Option<u64>,
    run: u64,
    /// Lancement dont l'adaptateur s'est arrêté de lui-même.
    died: Option<u64>,
    generation: u64,
    last: Option<RunConfig>,
    adapter: Option<Adapter>,
    breakpoints: BTreeMap<String, Vec<Breakpoint>>,
    /// Conditions déjà signalées comme non gérées pendant cette session.
    warned: BTreeSet<(String, u32)>,
}

impl Data {
    fn link(&self, id: u64) -> Option<&Link> {
        self.links.iter().find(|l| l.id == id)
    }

    fn target(&self) -> Option<Connection> {
        self.target.and_then(|id| self.link(id)).map(|l| l.conn.clone())
    }

    /// Le programme repart : la pile affichée n'a plus de sens.
    fn resume(&mut self) {
        self.generation += 1;
        self.state.status = DebugStatus::Running;
        self.state.clear_stop();
    }
}

struct Shared {
    root: String,
    locale: String,
    backend: Arc<dyn Backend>,
    host: Arc<dyn DebugHost>,
    data: Mutex<Data>,
    /// Un seul arrêt à la fois : le second attend la fin du premier.
    stopping: tokio::sync::Mutex<()>,
}

/// Pourquoi un lancement s'est interrompu.
enum Abort {
    /// Arrêté ou remplacé entre-temps, ou installation refusée : rien à signaler.
    Quiet,
    Failed(Error),
}

impl From<Error> for Abort {
    fn from(e: Error) -> Self {
        Self::Failed(e)
    }
}

impl From<DapError> for Abort {
    fn from(e: DapError) -> Self {
        Self::Failed(Error::msg(e.to_string()))
    }
}

/// Session de débogage d'un projet, à cloner librement.
#[derive(Clone)]
pub struct DebugSession(Arc<Shared>);

/// Messages d'une connexion, rattachés à son lancement.
struct Wire {
    session: Weak<Shared>,
    run: u64,
    id: u64,
}

impl Wire {
    fn session(&self) -> Option<DebugSession> {
        self.session.upgrade().map(DebugSession)
    }
}

impl Incoming for Wire {
    fn event(&self, event: &str, body: Value) {
        if let Some(session) = self.session() {
            session.on_event(self.run, self.id, event, body);
        }
    }

    fn request(&self, seq: i64, command: &str, arguments: Value) {
        let Some(session) = self.session() else { return };
        let (run, id, command) = (self.run, self.id, command.to_string());
        executor::spawn(async move { session.on_reverse(run, id, seq, &command, arguments).await });
    }

    fn log(&self, line: String) {
        if let Some(session) = self.session()
            && !line.trim().is_empty()
        {
            session.emit(DebugEvent::Log(line));
        }
    }

    fn exit(&self) {
        let Some(session) = self.session() else { return };
        let run = self.run;
        let root_exited = {
            let mut data = session.data();
            let exited = data.run == run && data.links.first().is_some_and(|l| l.id == self.id);
            if exited {
                data.died = Some(run);
            }
            exited
        };
        if root_exited {
            executor::spawn(async move { session.stop_run(Some(run)).await });
        }
    }
}

impl DebugSession {
    /// `locale` : langue annoncée à l'adaptateur.
    pub fn new(root: &str, locale: &str, backend: Arc<dyn Backend>, host: Arc<dyn DebugHost>) -> Self {
        let breakpoints = backend
            .breakpoints(root)
            .into_iter()
            .map(|(path, lines)| (path, lines.into_iter().map(Breakpoint::at).collect()))
            .collect();
        Self(Arc::new(Shared {
            root: root.to_string(),
            locale: locale.to_string(),
            backend,
            host,
            data: Mutex::new(Data {
                breakpoints,
                ..Data::default()
            }),
            stopping: Default::default(),
        }))
    }

    fn data(&self) -> MutexGuard<'_, Data> {
        self.0.data.lock().unwrap()
    }

    pub fn with_state<T>(&self, read: impl FnOnce(&DebugState) -> T) -> T {
        read(&self.data().state)
    }

    pub fn is_debugging(&self) -> bool {
        self.data().state.status != DebugStatus::Idle
    }

    fn emit(&self, event: DebugEvent) {
        self.0.host.event(event);
    }

    fn print(&self, kind: ConsoleKind, text: ConsoleText) {
        let line = ConsoleLine { kind, text };
        {
            let console = &mut self.data().state.console;
            console.push_back(line.clone());
            while console.len() > MAX_CONSOLE {
                console.pop_front();
            }
        }
        self.emit(DebugEvent::Console(line));
    }

    fn print_raw(&self, kind: ConsoleKind, text: impl ToString) {
        self.print(kind, ConsoleText::Raw(text.to_string()));
    }

    // -----------------------------------------------------------------------
    // Lancement
    // -----------------------------------------------------------------------

    /// Débogue une configuration d'exécution (la session précédente est arrêtée).
    pub async fn start(&self, config: RunConfig) -> Result<()> {
        let adapter =
            launch::adapter_for(&config).ok_or_else(|| Error::msg("cette configuration ne peut pas être déboguée"))?;
        self.stop().await;
        let run = {
            let mut data = self.data();
            data.run += 1;
            data.last = Some(config.clone());
            data.adapter = Some(adapter);
            data.warned.clear();
            data.state = DebugState {
                status: DebugStatus::Starting,
                name: config.name.clone(),
                config_id: Some(config.id.clone()),
                ..DebugState::default()
            };
            data.run
        };
        self.emit(DebugEvent::Starting);
        self.emit(DebugEvent::Changed);
        match self.launch(run, &config, adapter).await {
            Ok(()) => Ok(()),
            // Une erreur d'un lancement déjà abandonné n'intéresse plus personne, sauf si c'est
            // la mort de l'adaptateur qui l'a arrêté.
            Err(Abort::Failed(e)) if self.alive(run).is_ok() || self.data().died == Some(run) => {
                self.print_raw(ConsoleKind::Error, &e);
                self.stop_run(Some(run)).await;
                Err(e)
            }
            Err(_) => {
                self.stop_run(Some(run)).await;
                Ok(())
            }
        }
    }

    fn alive(&self, run: u64) -> std::result::Result<(), Abort> {
        if self.data().run == run {
            Ok(())
        } else {
            Err(Abort::Quiet)
        }
    }

    fn set_phase(&self, run: u64, phase: Phase) {
        {
            let mut data = self.data();
            if data.run != run {
                return;
            }
            data.state.phase = Some(phase);
        }
        self.emit(DebugEvent::Changed);
    }

    async fn launch(&self, run: u64, config: &RunConfig, adapter: Adapter) -> std::result::Result<(), Abort> {
        let (root, backend) = (&self.0.root, &self.0.backend);
        self.ensure_adapter(run, adapter).await?;
        let mut ctx = LaunchContext {
            cwd: if config.cwd.is_empty() {
                root.clone()
            } else {
                format!("{root}/{}", config.cwd)
            },
            ..LaunchContext::default()
        };
        match adapter {
            Adapter::CodeLldb => {
                let plan = launch::cargo_plan(&config.command)
                    .ok_or_else(|| Error::msg("commande cargo non prise en charge"))?;
                self.set_phase(run, Phase::Build);
                self.print_raw(ConsoleKind::Info, format!("$ cargo {}", plan.build.join(" ")));
                ctx.program = Some(backend.cargo_build(root, &config.cwd, plan.build).await?);
            }
            Adapter::NetCoreDbg => ctx.program = Some(self.dotnet_program(run, config).await?),
            Adapter::JsDebug => {
                let node = backend.node_env()?;
                ctx.node_bin = Some(node.node_bin);
                ctx.path = Some(node.path);
            }
        }
        self.alive(run)?;
        self.set_phase(run, Phase::Adapter);
        let (id, conn) = self.connection(run);
        let transport = backend.launch(root, adapter, conn.sink()).await?;
        self.adopt(run, id, conn.clone(), transport)?;
        let args = launch::launch_args(config, adapter, &ctx);
        self.initialize(run, id, conn, adapter.dap_id(), args, adapter != Adapter::JsDebug)
            .await
    }

    /// Installe l'adaptateur manquant, avec l'accord de l'utilisateur.
    async fn ensure_adapter(&self, run: u64, adapter: Adapter) -> std::result::Result<(), Abort> {
        let status = self.0.backend.debugger_status();
        let Some(status) = status.iter().find(|s| s.id == adapter.id()) else {
            return Err(Abort::Quiet);
        };
        if status.installed {
            return Ok(());
        }
        if !self.0.host.confirm_install(status.name, status.download).await {
            return Err(Abort::Quiet);
        }
        self.alive(run)?;
        self.set_phase(run, Phase::Install);
        let progress = Arc::new(Progress {
            session: Arc::downgrade(&self.0),
            run,
        });
        self.0.backend.install(adapter, progress).await?;
        self.alive(run)
    }

    /// .NET : compile (`dotnet build`), puis rend l'hôte (Godot) ou l'assemblage à lancer.
    async fn dotnet_program(&self, run: u64, config: &RunConfig) -> std::result::Result<String, Abort> {
        let (root, backend) = (&self.0.root, &self.0.backend);
        let plan =
            launch::dotnet_plan(&config.command).ok_or_else(|| Error::msg("commande .NET non prise en charge"))?;
        let mut outputs = Vec::new();
        if let Some(build) = plan.build {
            self.set_phase(run, Phase::Build);
            self.print_raw(ConsoleKind::Info, format!("$ dotnet {}", build.join(" ")));
            outputs = backend.dotnet_build(root, &config.cwd, build).await?;
        }
        if let Some(host) = plan.host {
            return Ok(backend.find_program(root, &config.cwd, &host)?);
        }
        let assembly = launch::pick_assembly(&outputs, plan.project.as_deref().unwrap_or_default());
        Ok(assembly
            .map(str::to_string)
            .ok_or_else(|| Error::msg("aucun assemblage produit par dotnet build"))?)
    }

    fn connection(&self, run: u64) -> (u64, Connection) {
        let id = {
            let mut data = self.data();
            data.next_link += 1;
            data.next_link
        };
        let wire = Wire {
            session: Arc::downgrade(&self.0),
            run,
            id,
        };
        (id, Connection::new(Arc::new(wire)))
    }

    /// Rattache l'adaptateur lancé à la session, ou l'arrête si elle n'en veut plus.
    fn adopt(
        &self,
        run: u64,
        id: u64,
        conn: Connection,
        transport: Arc<dyn Transport>,
    ) -> std::result::Result<(), Abort> {
        conn.attach(transport)?;
        let mut data = self.data();
        if data.run != run {
            drop(data);
            conn.stop();
            return Err(Abort::Quiet);
        }
        data.links.push(Link {
            id,
            conn,
            configured: false,
        });
        Ok(())
    }

    /// Initialise une connexion puis la lance ; `is_target` : elle porte le programme.
    async fn initialize(
        &self,
        run: u64,
        id: u64,
        conn: Connection,
        adapter_id: &str,
        args: Value,
        is_target: bool,
    ) -> std::result::Result<(), Abort> {
        if is_target {
            let mut data = self.data();
            if data.run != run {
                return Err(Abort::Quiet);
            }
            data.target = Some(id);
        }
        conn.request(
            "initialize",
            json!({
                "clientID": "ideuh",
                "clientName": "IDEuh",
                "adapterID": adapter_id,
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
                "supportsStartDebuggingRequest": true,
                "locale": self.0.locale,
            }),
        )
        .await?;
        // La configuration (points d'arrêt) suit l'événement `initialized` ; la réponse à
        // `launch` n'arrive qu'après `configurationDone`.
        let request = if args["request"] == "attach" {
            "attach"
        } else {
            "launch"
        };
        conn.request(request, args).await?;
        if is_target {
            let mut data = self.data();
            // Un arrêt arrivé avant la réponse reste affiché.
            if data.run != run || data.state.status != DebugStatus::Starting {
                return Ok(());
            }
            data.state.status = DebugStatus::Running;
            data.state.phase = None;
            drop(data);
            self.emit(DebugEvent::Changed);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Messages de l'adaptateur
    // -----------------------------------------------------------------------

    fn on_event(&self, run: u64, id: u64, event: &str, body: Value) {
        let (is_target, is_root) = {
            let data = self.data();
            if data.link(id).is_none() {
                return;
            }
            (data.target == Some(id), data.links.first().is_some_and(|l| l.id == id))
        };
        match event {
            "initialized" => {
                let session = self.clone();
                executor::spawn(async move { session.configure(id).await });
            }
            "output" => {
                let text = body["output"].as_str().unwrap_or_default();
                let text = text.strip_suffix('\n').unwrap_or(text);
                let kind = match body["category"].as_str() {
                    Some("telemetry") => return,
                    Some("stderr") => ConsoleKind::Err,
                    Some("console") => ConsoleKind::Info,
                    _ => ConsoleKind::Out,
                };
                if !text.is_empty() {
                    self.print_raw(kind, text);
                }
            }
            "stopped" if is_target => {
                let generation = {
                    let mut data = self.data();
                    if data.run != run {
                        return;
                    }
                    data.generation += 1;
                    data.state.status = DebugStatus::Stopped;
                    data.state.phase = None;
                    data.state.clear_stop();
                    if let Some(thread) = body["threadId"].as_i64() {
                        data.state.thread_id = Some(thread);
                    }
                    data.generation
                };
                self.emit(DebugEvent::Changed);
                let reason = body["reason"].as_str().unwrap_or_default().to_string();
                let (session, thread) = (self.clone(), body["threadId"].as_i64());
                executor::spawn(async move { session.load_stop(generation, thread, Some(reason)).await });
            }
            "continued" if is_target => {
                self.data().resume();
                self.emit(DebugEvent::Changed);
            }
            "exited" if is_target => self.print(
                ConsoleKind::Info,
                ConsoleText::Exited {
                    code: body["exitCode"].as_i64(),
                },
            ),
            "terminated" if is_target || is_root => {
                let session = self.clone();
                executor::spawn(async move { session.stop_run(Some(run)).await });
            }
            _ => {}
        }
    }

    async fn on_reverse(&self, run: u64, id: u64, seq: i64, command: &str, arguments: Value) {
        let Some(parent) = self.data().link(id).map(|l| l.conn.clone()) else {
            return;
        };
        if command != "startDebugging" {
            parent.respond(seq, command, Err(format!("requête non prise en charge : {command}")));
            return;
        }
        // js-debug : le programme vit dans une session enfant, sur une nouvelle connexion.
        let (child_id, child) = self.connection(run);
        let opened = async {
            let transport = parent.transport().ok_or(Abort::Quiet)?;
            let transport = transport.child(child.sink()).await?;
            self.adopt(run, child_id, child.clone(), transport)
        };
        match opened.await {
            Ok(()) => parent.respond(seq, command, Ok(json!({}))),
            Err(e) => {
                let message = match e {
                    Abort::Quiet => "session de débogage terminée".to_string(),
                    Abort::Failed(e) => e.to_string(),
                };
                parent.respond(seq, command, Err(message));
                return;
            }
        }
        let mut configuration = arguments["configuration"].clone();
        if configuration.is_object() && arguments["request"] == "attach" {
            configuration["request"] = "attach".into();
        }
        let started = self.initialize(run, child_id, child, Adapter::JsDebug.dap_id(), configuration, true);
        if let Err(Abort::Failed(e)) = started.await
            && self.alive(run).is_ok()
        {
            self.print_raw(ConsoleKind::Error, e);
        }
    }

    /// Après `initialized` et le départ de `launch` : points d'arrêt, exceptions, puis
    /// `configurationDone`.
    async fn configure(&self, id: u64) {
        let Some(conn) = self.data().link(id).map(|l| l.conn.clone()) else {
            return;
        };
        let capabilities = conn.capabilities().await;
        conn.launched().await;
        let paths: Vec<String> = {
            let mut data = self.data();
            let Some(link) = data.links.iter_mut().find(|l| l.id == id) else {
                return;
            };
            link.configured = true;
            data.breakpoints.keys().cloned().collect()
        };
        for path in paths {
            self.send_breakpoints(&conn, &capabilities, &path).await;
        }
        let _ = conn.request("setExceptionBreakpoints", json!({ "filters": [] })).await;
        let _ = conn.request("configurationDone", Value::Null).await;
    }

    // -----------------------------------------------------------------------
    // Arrêts, pile et variables
    // -----------------------------------------------------------------------

    fn current(&self, generation: u64) -> bool {
        self.data().generation == generation
    }

    /// Charge les fils et la pile d'un arrêt ; `reason` est absent pour un changement de fil.
    async fn load_stop(&self, generation: u64, thread: Option<i64>, reason: Option<String>) {
        let Some(target) = self.data().target() else { return };
        let threads = threads_of(&target).await;
        let thread = {
            let mut data = self.data();
            if data.generation != generation {
                return;
            }
            data.state.threads = threads;
            let thread = thread.or_else(|| data.state.threads.first().map(|t| t.id));
            data.state.thread_id = thread.or(data.state.thread_id);
            thread
        };
        self.emit(DebugEvent::Changed);
        let Some(thread) = thread else { return };
        let trace = target
            .request(
                "stackTrace",
                json!({ "threadId": thread, "startFrame": 0, "levels": 50 }),
            )
            .await
            .unwrap_or_default();
        // Sources absentes (bibliothèques compilées ailleurs) : cadres externes, non ouvrables.
        let frames: Vec<Frame> = list(&trace["stackFrames"])
            .map(|f| Frame {
                id: f["id"].as_i64().unwrap_or_default(),
                name: string(&f["name"]),
                path: f["source"]["path"]
                    .as_str()
                    .filter(|p| Path::new(p).is_file())
                    .map(str::to_string),
                line: number(&f["line"]),
                column: number(&f["column"]),
            })
            .collect();
        let first = frames.iter().find(|f| f.path.is_some()).or(frames.first()).cloned();
        {
            let mut data = self.data();
            if data.generation != generation {
                return;
            }
            data.state.frames = frames;
        }
        self.emit(DebugEvent::Changed);
        if let Some(reason) = reason {
            self.print(ConsoleKind::Info, ConsoleText::Stopped { reason });
        }
        if let Some(first) = first
            && self.current(generation)
        {
            self.select_frame(first.id).await;
        }
    }

    /// Choisit un cadre de la pile : son fichier s'ouvre à la ligne, ses variables s'affichent.
    pub async fn select_frame(&self, frame_id: i64) {
        let (target, generation, reveal) = {
            let mut data = self.data();
            let Some(target) = data.target() else { return };
            let Some(frame) = data.state.frames.iter().find(|f| f.id == frame_id).cloned() else {
                return;
            };
            data.state.frame_id = Some(frame_id);
            data.state.scopes.clear();
            data.state.children.clear();
            data.state.current = frame.path.map(|p| (p, frame.line));
            (target, data.generation, data.state.current.clone())
        };
        self.emit(DebugEvent::Changed);
        if let Some((path, line)) = reveal {
            self.emit(DebugEvent::Reveal { path, line });
        }
        let response = target
            .request("scopes", json!({ "frameId": frame_id }))
            .await
            .unwrap_or_default();
        let scopes: Vec<Scope> = list(&response["scopes"])
            .map(|s| Scope {
                name: string(&s["name"]),
                variables_reference: s["variablesReference"].as_i64().unwrap_or_default(),
            })
            .collect();
        let first = scopes.first().map(|s| s.variables_reference);
        {
            let mut data = self.data();
            if data.generation != generation || data.state.frame_id != Some(frame_id) {
                return;
            }
            data.state.scopes = scopes;
        }
        self.emit(DebugEvent::Changed);
        // Premier groupe (variables locales) déplié d'office.
        if let Some(reference) = first {
            self.expand(reference).await;
        }
    }

    /// Choisit un fil du programme arrêté.
    pub async fn select_thread(&self, thread: i64) {
        let generation = {
            let mut data = self.data();
            if data.state.status != DebugStatus::Stopped {
                return;
            }
            data.generation += 1;
            data.state.thread_id = Some(thread);
            data.state.clear_stop();
            data.generation
        };
        self.emit(DebugEvent::Changed);
        self.load_stop(generation, Some(thread), None).await;
    }

    /// Charge les enfants d'une variable ou d'un groupe.
    pub async fn expand(&self, reference: i64) {
        let (target, generation) = {
            let data = self.data();
            if reference == 0 || data.state.children.contains_key(&reference) {
                return;
            }
            let Some(target) = data.target() else { return };
            (target, data.generation)
        };
        let response = target
            .request("variables", json!({ "variablesReference": reference }))
            .await
            .unwrap_or_default();
        let variables = list(&response["variables"])
            .map(|v| Variable {
                name: string(&v["name"]),
                value: string(&v["value"]),
                type_name: v["type"].as_str().map(str::to_string),
                variables_reference: v["variablesReference"].as_i64().unwrap_or_default(),
            })
            .collect();
        {
            let mut data = self.data();
            if data.generation != generation {
                return;
            }
            data.state.children.insert(reference, variables);
        }
        self.emit(DebugEvent::Changed);
    }

    pub fn collapse(&self, reference: i64) {
        self.data().state.children.remove(&reference);
        self.emit(DebugEvent::Changed);
    }

    // -----------------------------------------------------------------------
    // Points d'arrêt
    // -----------------------------------------------------------------------

    pub fn breakpoints(&self) -> BTreeMap<String, Vec<Breakpoint>> {
        self.data().breakpoints.clone()
    }

    pub async fn toggle_breakpoint(&self, path: &str, line: u32) {
        let present = self
            .data()
            .breakpoints
            .get(path)
            .is_some_and(|l| l.iter().any(|b| b.line == line));
        if present {
            self.remove_breakpoint(path, line).await;
        } else {
            self.set_breakpoint(path, Breakpoint::at(line)).await;
        }
    }

    /// Ajoute un point d'arrêt, ou remplace celui de la même ligne (condition modifiée).
    pub async fn set_breakpoint(&self, path: &str, breakpoint: Breakpoint) {
        {
            let mut data = self.data();
            data.warned.remove(&(path.to_string(), breakpoint.line));
            let lines = data.breakpoints.entry(path.to_string()).or_default();
            lines.retain(|b| b.line != breakpoint.line);
            lines.push(breakpoint);
            lines.sort_by_key(|b| b.line);
        }
        self.breakpoints_changed(path).await;
    }

    pub async fn remove_breakpoint(&self, path: &str, line: u32) {
        {
            let mut data = self.data();
            let Some(lines) = data.breakpoints.get_mut(path) else {
                return;
            };
            lines.retain(|b| b.line != line);
            if lines.is_empty() {
                data.breakpoints.remove(path);
            }
        }
        self.breakpoints_changed(path).await;
    }

    pub async fn clear_breakpoints(&self) {
        let paths: Vec<String> = std::mem::take(&mut self.data().breakpoints).into_keys().collect();
        for path in paths {
            self.breakpoints_changed(&path).await;
        }
    }

    async fn breakpoints_changed(&self, path: &str) {
        let lines: BTreeMap<String, Vec<u32>> = self
            .data()
            .breakpoints
            .iter()
            .map(|(file, list)| (file.clone(), list.iter().map(|b| b.line).collect()))
            .collect();
        self.0.backend.save_breakpoints(&self.0.root, lines);
        self.emit(DebugEvent::BreakpointsChanged { path: path.to_string() });
        let connections: Vec<Connection> = {
            let data = self.data();
            let open = data.links.iter().filter(|l| l.configured && !l.conn.is_closed());
            open.map(|l| l.conn.clone()).collect()
        };
        for conn in connections {
            let capabilities = conn.capabilities().await;
            self.send_breakpoints(&conn, &capabilities, path).await;
        }
    }

    async fn send_breakpoints(&self, conn: &Connection, capabilities: &Value, path: &str) {
        let can = |name: &str| capabilities[name].as_bool() == Some(true);
        let mut ignored = Vec::new();
        // Lu et envoyé sous le même verrou : le dernier envoi porte la dernière liste.
        let request = {
            let mut data = self.data();
            let list = data.breakpoints.get(path).cloned().unwrap_or_default();
            let lines: Vec<u32> = list.iter().map(|b| b.line).collect();
            let breakpoints: Vec<Value> = list
                .iter()
                .map(|b| {
                    let mut out = json!({ "line": b.line });
                    let options = [
                        ("condition", &b.condition, "supportsConditionalBreakpoints"),
                        ("hitCondition", &b.hit_condition, "supportsHitConditionalBreakpoints"),
                        ("logMessage", &b.log_message, "supportsLogPoints"),
                    ];
                    for (key, value, capability) in options {
                        let Some(value) = value.as_deref().filter(|v| !v.trim().is_empty()) else {
                            continue;
                        };
                        if can(capability) {
                            out[key] = value.into();
                        } else if data.warned.insert((path.to_string(), b.line)) {
                            ignored.push(b.line);
                        }
                    }
                    out
                })
                .collect();
            conn.request(
                "setBreakpoints",
                json!({ "source": { "path": path }, "breakpoints": breakpoints, "lines": lines }),
            )
        };
        for line in ignored {
            self.print(
                ConsoleKind::Error,
                ConsoleText::ConditionIgnored {
                    path: path.to_string(),
                    line,
                },
            );
        }
        if let Err(e) = request.await
            && e != DapError::Closed
        {
            self.print_raw(ConsoleKind::Error, format!("{path} : {e}"));
        }
    }

    // -----------------------------------------------------------------------
    // Commandes
    // -----------------------------------------------------------------------

    pub async fn resume(&self) {
        self.command("continue", true).await;
    }

    pub async fn pause(&self) {
        self.command("pause", false).await;
    }

    pub async fn step_over(&self) {
        self.command("next", true).await;
    }

    pub async fn step_in(&self) {
        self.command("stepIn", true).await;
    }

    pub async fn step_out(&self) {
        self.command("stepOut", true).await;
    }

    async fn command(&self, name: &str, resumes: bool) {
        let (target, known) = {
            let data = self.data();
            let Some(target) = data.target() else { return };
            let state = &data.state;
            (target, state.thread_id.or_else(|| state.threads.first().map(|t| t.id)))
        };
        let thread = match known {
            Some(thread) => thread,
            None => threads_of(&target).await.first().map_or(0, |t| t.id),
        };
        let generation = self.data().generation;
        match target.request(name, json!({ "threadId": thread })).await {
            // Les adaptateurs n'envoient pas tous `continued` après une reprise demandée.
            Ok(_) if resumes => {
                {
                    let mut data = self.data();
                    if data.generation != generation {
                        return;
                    }
                    data.resume();
                }
                self.emit(DebugEvent::Changed);
            }
            Ok(_) => {}
            Err(e) => self.print_raw(ConsoleKind::Error, e),
        }
    }

    /// Évalue une expression dans le cadre choisi (console).
    pub async fn evaluate(&self, expression: &str) {
        if expression.trim().is_empty() {
            return;
        }
        self.print_raw(ConsoleKind::Input, expression);
        let (target, frame, adapter) = {
            let data = self.data();
            (data.target(), data.state.frame_id, data.adapter)
        };
        let Some(target) = target else {
            return self.print(ConsoleKind::Error, ConsoleText::NoSession);
        };
        // CodeLLDB lit la console comme des commandes LLDB : une expression s'évalue en « watch ».
        let context = if adapter == Some(Adapter::CodeLldb) {
            "watch"
        } else {
            "repl"
        };
        let mut args = json!({ "expression": expression, "context": context });
        if let Some(frame) = frame {
            args["frameId"] = frame.into();
        }
        match target.request("evaluate", args).await {
            Ok(response) => self.print_raw(ConsoleKind::Result, string(&response["result"])),
            Err(e) => self.print_raw(ConsoleKind::Error, e),
        }
    }

    // -----------------------------------------------------------------------
    // Arrêt
    // -----------------------------------------------------------------------

    /// Arrête le programme débogué et ferme les adaptateurs.
    pub async fn stop(&self) {
        self.stop_run(None).await;
    }

    /// `only` : ne rien faire si un autre lancement a pris la place.
    async fn stop_run(&self, only: Option<u64>) {
        let _stopping = self.0.stopping.lock().await;
        let connections: Vec<Connection> = {
            let mut data = self.data();
            if only.is_some_and(|run| run != data.run) || data.state.status == DebugStatus::Idle {
                return;
            }
            data.run += 1;
            data.links.iter().rev().map(|l| l.conn.clone()).collect()
        };
        for conn in &connections {
            if conn.is_closed() {
                continue;
            }
            let reply = conn.request("disconnect", json!({ "terminateDebuggee": true }));
            let _ = executor::spawn(async move { tokio::time::timeout(DISCONNECT_TIMEOUT, reply).await }).await;
        }
        for conn in &connections {
            conn.stop();
        }
        self.print(ConsoleKind::Info, ConsoleText::Ended);
        {
            let mut data = self.data();
            data.links.clear();
            data.target = None;
            data.generation += 1;
            let state = &mut data.state;
            state.status = DebugStatus::Idle;
            state.phase = None;
            state.threads.clear();
            state.thread_id = None;
            state.clear_stop();
        }
        self.emit(DebugEvent::Changed);
    }

    /// Relance la dernière configuration déboguée.
    pub async fn restart(&self) -> Result<()> {
        let config = self.data().last.clone();
        self.stop().await;
        match config {
            Some(config) => self.start(config).await,
            None => Ok(()),
        }
    }
}

/// Avancement d'une installation d'adaptateur, reporté dans l'étape du lancement.
struct Progress {
    session: Weak<Shared>,
    run: u64,
}

impl crate::core::Sink<InstallEvent> for Progress {
    fn send(&self, event: InstallEvent) -> std::result::Result<(), crate::core::Closed> {
        let session = DebugSession(self.session.upgrade().ok_or(crate::core::Closed)?);
        match event {
            InstallEvent::Download {
                component,
                received,
                total,
            } if total > 0 => {
                let percent = (received.saturating_mul(100) / total) as u32;
                session.set_phase(self.run, Phase::Download { component, percent });
            }
            InstallEvent::Extract { component } => session.set_phase(self.run, Phase::Extract { component }),
            _ => {}
        }
        Ok(())
    }
}

async fn threads_of(target: &Connection) -> Vec<Thread> {
    let response = target.request("threads", Value::Null).await.unwrap_or_default();
    list(&response["threads"])
        .map(|t| Thread {
            id: t["id"].as_i64().unwrap_or_default(),
            name: string(&t["name"]),
        })
        .collect()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn number(value: &Value) -> u32 {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or_default()
}

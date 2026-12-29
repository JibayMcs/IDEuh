//! Adaptateur DAP factice : il répond à chaque requête comme un adaptateur, note tout ce qu'il
//! reçoit, et le test lui fait émettre événements et requêtes inverses.

mod launch;
mod session;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::connection::Transport;
use super::launch::Adapter;
use super::session::{Backend, DebugEvent, DebugHost};
use crate::core::StreamSink;
use crate::dap::{DapEvent, DotnetOutput, NodeEnv};
use crate::error::{Error, Result};
use crate::lsp_client::jsonrpc::BoxFuture;
use crate::run::RunConfig;
use crate::toolchain::{DebuggerStatus, InstallEvent};

/// Attend qu'une condition devienne vraie, vingt secondes au plus (machine chargée).
#[track_caller]
fn wait(what: &str, condition: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < limit, "jamais arrivé : {what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn config(command: &str) -> RunConfig {
    RunConfig {
        id: "x".into(),
        name: "x".into(),
        command: command.into(),
        cwd: String::new(),
        env: BTreeMap::new(),
        kind: "saved".into(),
    }
}

/// Une connexion à l'adaptateur factice.
struct Fake {
    capabilities: Value,
    /// Corps de réponse par commande ; les autres répondent `{}`.
    replies: Mutex<HashMap<String, std::result::Result<Value, String>>>,
    received: Mutex<Vec<Value>>,
    events: Mutex<Option<StreamSink<DapEvent>>>,
    stopped: AtomicBool,
    seq: AtomicI64,
    /// Réponse à `launch` retenue jusqu'à `configurationDone`, comme un vrai adaptateur.
    launch: Mutex<Option<Value>>,
    children: Mutex<Vec<Arc<Fake>>>,
    /// Commande à la réception de laquelle l'adaptateur meurt.
    dies_on: Mutex<Option<&'static str>>,
}

impl Fake {
    fn new(capabilities: Value) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            replies: Default::default(),
            received: Default::default(),
            events: Default::default(),
            stopped: AtomicBool::new(false),
            seq: AtomicI64::new(1000),
            launch: Default::default(),
            children: Default::default(),
            dies_on: Default::default(),
        })
    }

    fn result(&self, command: &str, body: Value) {
        self.replies.lock().unwrap().insert(command.into(), Ok(body));
    }

    fn failure(&self, command: &str, message: &str) {
        self.replies.lock().unwrap().insert(command.into(), Err(message.into()));
    }

    fn emit(&self, event: DapEvent) {
        let events = self.events.lock().unwrap().clone();
        let _ = events.expect("adaptateur non lancé").send(event);
    }

    fn say(&self, mut message: Value) {
        message["seq"] = self.seq.fetch_add(1, Ordering::Relaxed).into();
        self.emit(DapEvent::Message(message.to_string()));
    }

    fn event(&self, event: &str, body: Value) {
        self.say(json!({ "type": "event", "event": event, "body": body }));
    }

    fn respond(&self, request: &Value, result: std::result::Result<Value, String>) {
        let mut message = json!({
            "type": "response",
            "request_seq": request["seq"],
            "command": request["command"],
            "success": result.is_ok(),
        });
        match result {
            Ok(body) => message["body"] = body,
            Err(e) => message["message"] = e.into(),
        }
        self.say(message);
    }

    fn all(&self) -> Vec<Value> {
        self.received.lock().unwrap().clone()
    }

    fn commands(&self) -> Vec<String> {
        let all = self.all().into_iter().filter(|m| m["type"] == "request");
        all.map(|m| m["command"].as_str().unwrap().to_string()).collect()
    }

    /// Arguments de chaque requête reçue pour cette commande.
    fn args(&self, command: &str) -> Vec<Value> {
        let all = self.all().into_iter().filter(|m| m["command"] == command);
        all.map(|m| m["arguments"].clone()).collect()
    }

    fn child(&self, index: usize) -> Arc<Fake> {
        wait("session enfant", || self.children.lock().unwrap().len() > index);
        self.children.lock().unwrap()[index].clone()
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// Un lancement : comme un vrai processus, arrêté il ne reçoit plus rien et n'arrête pas ses
/// successeurs, même détruit après leur lancement.
struct FakeTransport {
    fake: Arc<Fake>,
    events: StreamSink<DapEvent>,
    stopped: AtomicBool,
}

impl FakeTransport {
    fn open(fake: Arc<Fake>, events: StreamSink<DapEvent>) -> Arc<dyn Transport> {
        *fake.events.lock().unwrap() = Some(events.clone());
        fake.stopped.store(false, Ordering::Release);
        Arc::new(Self {
            fake,
            events,
            stopped: AtomicBool::new(false),
        })
    }
}

impl Transport for FakeTransport {
    fn send(&self, message: &str) -> Result<()> {
        let message: Value = serde_json::from_str(message).unwrap();
        let fake = &self.fake;
        if self.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        fake.received.lock().unwrap().push(message.clone());
        if message["type"] != "request" {
            return Ok(());
        }
        let command = message["command"].as_str().unwrap();
        if *fake.dies_on.lock().unwrap() == Some(command) {
            fake.emit(DapEvent::Exit { code: Some(1) });
            return Ok(());
        }
        let known = fake.replies.lock().unwrap().get(command).cloned();
        match command {
            "initialize" => {
                fake.respond(&message, Ok(fake.capabilities.clone()));
                fake.event("initialized", Value::Null);
            }
            "launch" | "attach" if known.is_none() => *fake.launch.lock().unwrap() = Some(message),
            "configurationDone" => {
                fake.respond(&message, Ok(json!({})));
                if let Some(launch) = fake.launch.lock().unwrap().take() {
                    fake.respond(&launch, Ok(json!({})));
                }
            }
            _ => fake.respond(&message, known.unwrap_or_else(|| Ok(json!({})))),
        }
        Ok(())
    }

    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            self.fake.stopped.store(true, Ordering::Release);
            let _ = self.events.send(DapEvent::Exit { code: None });
        }
    }

    fn child(&self, events: StreamSink<DapEvent>) -> BoxFuture<Result<Arc<dyn Transport>>> {
        let child = Fake::new(self.fake.capabilities.clone());
        self.fake.children.lock().unwrap().push(child.clone());
        ready(Ok(FakeTransport::open(child, events)))
    }
}

/// Système factice : note compilations et lancements.
struct System {
    adapter: Arc<Fake>,
    installed: AtomicBool,
    calls: Mutex<Vec<String>>,
    breakpoints: BTreeMap<String, Vec<u32>>,
    /// Chaque réécriture des points d'arrêt, dans l'ordre.
    saved: Mutex<Vec<BTreeMap<String, Vec<u32>>>>,
    build_error: Mutex<Option<String>>,
}

impl System {
    fn new(adapter: Arc<Fake>) -> Self {
        Self {
            adapter,
            installed: AtomicBool::new(true),
            calls: Default::default(),
            breakpoints: BTreeMap::new(),
            saved: Default::default(),
            build_error: Default::default(),
        }
    }

    fn call(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    Box::pin(async move { value })
}

impl Backend for System {
    fn debugger_status(&self) -> Vec<DebuggerStatus> {
        ["codelldb", "js-debug", "netcoredbg"]
            .into_iter()
            .map(|id| DebuggerStatus {
                id,
                name: id,
                installed: self.installed.load(Ordering::Acquire),
                download: 42,
            })
            .collect()
    }

    fn install(&self, adapter: Adapter, events: StreamSink<InstallEvent>) -> BoxFuture<Result<()>> {
        self.call(format!("install {}", adapter.id()));
        let _ = events.send(InstallEvent::Download {
            component: adapter.id().into(),
            received: 1,
            total: 2,
        });
        self.installed.store(true, Ordering::Release);
        ready(Ok(()))
    }

    fn cargo_build(&self, _root: &str, _cwd: &str, args: Vec<String>) -> BoxFuture<Result<String>> {
        self.call(format!("cargo {}", args.join(" ")));
        let error = self.build_error.lock().unwrap().clone();
        ready(match error {
            Some(e) => Err(Error::msg(e)),
            None => Ok("/p/target/debug/x".into()),
        })
    }

    fn dotnet_build(&self, _root: &str, _cwd: &str, args: Vec<String>) -> BoxFuture<Result<Vec<DotnetOutput>>> {
        self.call(format!("dotnet {}", args.join(" ")));
        ready(Ok(vec![DotnetOutput {
            project: "Outil".into(),
            path: "/p/Outil.dll".into(),
        }]))
    }

    fn find_program(&self, _root: &str, _cwd: &str, name: &str) -> Result<String> {
        Ok(format!("/h/.local/bin/{name}"))
    }

    fn node_env(&self) -> Result<NodeEnv> {
        Ok(NodeEnv {
            node_bin: "/n/bin".into(),
            path: "/n/bin:/usr/bin".into(),
        })
    }

    fn launch(
        &self,
        _root: &str,
        adapter: Adapter,
        events: StreamSink<DapEvent>,
    ) -> BoxFuture<Result<Arc<dyn Transport>>> {
        self.call(format!("launch {}", adapter.id()));
        ready(Ok(FakeTransport::open(self.adapter.clone(), events)))
    }

    fn breakpoints(&self, _root: &str) -> BTreeMap<String, Vec<u32>> {
        self.breakpoints.clone()
    }

    fn save_breakpoints(&self, _root: &str, lines: BTreeMap<String, Vec<u32>>) {
        self.saved.lock().unwrap().push(lines);
    }
}

/// Interface factice.
#[derive(Default)]
struct Ui {
    events: Mutex<Vec<DebugEvent>>,
    refuse: AtomicBool,
}

impl DebugHost for Ui {
    fn event(&self, event: DebugEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn confirm_install(&self, _name: &str, _download: u64) -> BoxFuture<bool> {
        ready(!self.refuse.load(Ordering::Acquire))
    }
}

//! La fermeture arrête le programme débogué par son adaptateur, factice ici, avant de tuer quoi que
//! ce soit.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Task, TestAppContext, VisualTestContext};
use ideuh_core::core::{Core, StreamSink, WorkspaceId, executor};
use ideuh_core::dap::{DapEvent, DotnetOutput, NodeEnv};
use ideuh_core::dap_session::{Adapter, Backend, DebugEvent, DebugHost, DebugSession, Transport};
use ideuh_core::error::{Error, Result};
use ideuh_core::lsp_client::jsonrpc::BoxFuture;
use ideuh_core::platform::Slash;
use ideuh_core::pty::{self, SpawnRequest};
use ideuh_core::run::RunConfig;
use ideuh_core::tabs;
use ideuh_core::toolchain::{DebuggerStatus, InstallEvent};
use serde_json::{Value, json};

use super::super::Project;
use super::{Bench, open, wait};
use crate::app::{self, CloseTarget};

/// Temps que l'adaptateur met à arrêter le programme.
const DYING: Duration = Duration::from_millis(200);

const KILLED: &str = "adaptateur tué";

/// Adaptateur, et système qui le lance. Note l'arrêt demandé, sa fin et sa propre mort, et si les
/// processus de l'onglet vivaient encore.
#[derive(Clone)]
struct Fake {
    core: Core,
    tab: WorkspaceId,
    log: Arc<Mutex<Vec<String>>>,
    /// Requête `launch`, à laquelle on répond après la configuration.
    launch: Arc<Mutex<Option<Value>>>,
    events: Option<StreamSink<DapEvent>>,
}

impl Fake {
    fn note(&self, what: &str) {
        let alive = !self.core.pty.busy(&self.tab).is_empty();
        let line = format!("{what}, onglet vivant : {alive}");
        self.log.lock().unwrap().push(line);
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn say(&self, message: Value) {
        if let Some(events) = &self.events {
            let _ = events.send(DapEvent::Message(message.to_string()));
        }
    }

    fn respond(&self, request: &Value) {
        self.say(json!({
            "seq": 1, "type": "response", "request_seq": request["seq"],
            "command": request["command"], "success": true, "body": {},
        }));
    }
}

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    Box::pin(async move { value })
}

fn unused<T: Send + 'static>() -> BoxFuture<Result<T>> {
    ready(Err(Error::msg("inutile ici")))
}

impl Transport for Fake {
    fn send(&self, message: &str) -> Result<()> {
        let request: Value = serde_json::from_str(message).unwrap();
        match request["command"].as_str() {
            Some("initialize") => {
                self.respond(&request);
                self.say(json!({ "seq": 1, "type": "event", "event": "initialized" }));
            }
            Some("launch") => *self.launch.lock().unwrap() = Some(request),
            Some("configurationDone") => {
                self.respond(&request);
                if let Some(launch) = self.launch.lock().unwrap().take() {
                    self.respond(&launch);
                }
            }
            Some("disconnect") => {
                assert_eq!(request["arguments"]["terminateDebuggee"], true);
                self.note("disconnect");
                let fake = self.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(DYING);
                    fake.note("programme arrêté");
                    fake.respond(&request);
                });
            }
            _ => self.respond(&request),
        }
        Ok(())
    }

    fn stop(&self) {
        // Sans effet la seconde fois : la connexion arrête aussi son adaptateur en disparaissant.
        if !self.log().iter().any(|line| line.starts_with(KILLED)) {
            self.note(KILLED);
        }
    }

    fn child(&self, _: StreamSink<DapEvent>) -> BoxFuture<Result<Arc<dyn Transport>>> {
        unused()
    }
}

impl Backend for Fake {
    fn debugger_status(&self) -> Vec<DebuggerStatus> {
        vec![DebuggerStatus {
            id: "codelldb",
            name: "CodeLLDB",
            installed: true,
            download: 0,
        }]
    }

    fn install(&self, _: Adapter, _: StreamSink<InstallEvent>) -> BoxFuture<Result<()>> {
        unused()
    }

    fn cargo_build(&self, _: &str, _: &str, _: Vec<String>) -> BoxFuture<Result<String>> {
        ready(Ok("/p/target/debug/x".into()))
    }

    fn dotnet_build(
        &self,
        _: &str,
        _: &str,
        _: Vec<String>,
    ) -> BoxFuture<Result<Vec<DotnetOutput>>> {
        unused()
    }

    fn find_program(&self, _: &str, _: &str, name: &str) -> Result<String> {
        Ok(name.into())
    }

    fn node_env(&self) -> Result<NodeEnv> {
        Err(Error::msg("inutile ici"))
    }

    fn launch(
        &self,
        _: &str,
        _: Adapter,
        events: StreamSink<DapEvent>,
    ) -> BoxFuture<Result<Arc<dyn Transport>>> {
        let adapter = Self {
            events: Some(events),
            ..self.clone()
        };
        ready(Ok(Arc::new(adapter)))
    }

    fn breakpoints(&self, _: &str) -> BTreeMap<String, Vec<u32>> {
        BTreeMap::new()
    }

    fn save_breakpoints(&self, _: &str, _: BTreeMap<String, Vec<u32>>) {}
}

impl DebugHost for Fake {
    fn event(&self, _: DebugEvent) {}

    fn confirm_install(&self, _: &str, _: u64) -> BoxFuture<bool> {
        ready(false)
    }
}

/// Met le projet en débogage sur l'adaptateur factice, avec un processus dans un terminal.
fn debugging(bench: &Bench, cx: &mut VisualTestContext) -> Fake {
    let tab = tabs::list(&bench.core).active;
    let sleep = SpawnRequest {
        program: Some("sleep".into()),
        args: vec!["60".into()],
        cwd: bench.root.slash(),
        cols: 80,
        rows: 24,
        env: Vec::new(),
        shell_command: None,
    };
    let (output, _) = std::sync::mpsc::channel();
    pty::spawn(&bench.core, sleep, Arc::new(output), &tab).unwrap();
    let fake = Fake {
        core: bench.core.clone(),
        tab: tab.clone(),
        log: Arc::default(),
        launch: Arc::default(),
        events: None,
    };
    let (backend, host) = (Arc::new(fake.clone()), Arc::new(fake.clone()));
    let session = DebugSession::new(&bench.root.slash(), "fr", backend, host);
    let config = RunConfig {
        id: "x".into(),
        name: "x".into(),
        command: "cargo run".into(),
        cwd: String::new(),
        env: BTreeMap::new(),
        kind: "saved".into(),
    };
    executor::block_on(session.start(config)).unwrap();
    assert!(session.is_debugging());
    let (core, root) = (bench.core.clone(), bench.root.slash());
    bench.debug.update(cx, |debug, _| {
        debug.project = Some(Project::new(core, tab, root, session, Task::ready(())));
    });
    fake
}

const STOPPED: [&str; 3] = [
    "disconnect, onglet vivant : true",
    "programme arrêté, onglet vivant : true",
    "adaptateur tué, onglet vivant : true",
];

#[gpui::test]
fn closing_the_tab_stops_the_program_before_its_adapter(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\n")], &[], cx);
    let fake = debugging(&bench, cx);
    let (core, tab) = (bench.core.clone(), fake.tab.clone());
    let closing = std::thread::spawn(move || tabs::close(&core, &tab));
    wait(cx, "onglet fermé", |_| closing.is_finished().then_some(()));
    closing.join().unwrap().unwrap();
    assert_eq!(fake.log(), STOPPED);
    assert!(bench.core.pty.busy(&fake.tab).is_empty());
}

#[gpui::test]
fn closing_the_application_waits_for_the_program(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\n")], &[], cx);
    let fake = debugging(&bench, cx);
    let state = cx.update(|_, cx| app::state(cx));
    let ask = |cx: &mut VisualTestContext| {
        cx.cx.update(|cx| {
            state.update(cx, |s, cx| s.request_close(CloseTarget::Application, cx));
        });
    };
    ask(cx);
    wait(cx, "fenêtre fermée", |cx| {
        if cx.windows().is_empty() {
            return Some(());
        }
        // Un graphe d'un autre test, dans le même processus, a fait refuser la fermeture.
        if state.read_with(cx, |s, _| s.closing().is_some()) {
            cx.cx
                .update(|cx| state.update(cx, |s, cx| s.cancel_close(cx)));
            ask(cx);
        }
        None
    });
    assert_eq!(fake.log(), STOPPED);
}

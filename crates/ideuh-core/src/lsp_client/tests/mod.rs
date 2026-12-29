//! Serveur LSP factice : il rejoue des réponses écrites à l'avance, note tout ce qu'il reçoit, et
//! tient sa propre copie des documents avec un calcul des colonnes indépendant de `position.rs`.

mod client;
mod manager;
mod rpc;
mod rust_analyzer;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::client::{ClientEvent, ClientHost, ClientOptions, Launched, Launcher};
use super::jsonrpc::{BoxFuture, Transport};
use super::types::WorkspaceEdit;
use crate::core::StreamSink;
use crate::error::Result;
use crate::lsp::LspEvent;

/// Attend qu'une condition devienne vraie, vingt secondes au plus (machine chargée).
#[track_caller]
fn wait(what: &str, condition: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < limit, "jamais arrivé : {what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// Chemin absolu sur la plateforme du test.
fn abs(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{path}"))
    } else {
        PathBuf::from(path)
    }
}

fn uri(path: &str) -> String {
    super::uri::path_to_uri(&abs(path))
}

fn options() -> ClientOptions {
    ClientOptions {
        stop_grace: Duration::from_millis(200),
        ..ClientOptions::default()
    }
}

#[derive(Clone)]
enum Reply {
    Result(Value),
    Error(i64, &'static str),
    /// Ne répond pas.
    Silence,
}

/// Serveur factice, partagé entre le test et le client.
struct Fake {
    capabilities: Value,
    replies: Mutex<HashMap<&'static str, Reply>>,
    received: Mutex<Vec<Value>>,
    documents: Mutex<HashMap<String, String>>,
    events: Mutex<Option<StreamSink<LspEvent>>>,
    stopped: AtomicBool,
}

impl Fake {
    fn new(capabilities: Value) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            replies: Default::default(),
            received: Default::default(),
            documents: Default::default(),
            events: Default::default(),
            stopped: AtomicBool::new(false),
        })
    }

    fn reply(&self, method: &'static str, reply: Reply) {
        self.replies.lock().unwrap().insert(method, reply);
    }

    fn result(&self, method: &'static str, result: Value) {
        self.reply(method, Reply::Result(result));
    }

    fn emit(&self, event: LspEvent) {
        let events = self.events.lock().unwrap().clone();
        let _ = events.expect("serveur non lancé").send(event);
    }

    fn say(&self, message: Value) {
        self.emit(LspEvent::Message(message.to_string()));
    }

    fn notify(&self, method: &str, params: Value) {
        self.say(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Requête du serveur : attend la réponse du client.
    fn ask(&self, id: &str, method: &str, params: Value) -> Value {
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let find = || self.all().into_iter().find(|m| m["id"] == id);
        wait(method, || find().is_some());
        find().unwrap()
    }

    fn crash(&self) {
        self.stopped.store(true, Ordering::Release);
        self.emit(LspEvent::Exit { code: Some(101) });
    }

    fn all(&self) -> Vec<Value> {
        self.received.lock().unwrap().clone()
    }

    /// Paramètres de chaque message reçu pour cette méthode.
    fn params(&self, method: &str) -> Vec<Value> {
        let all = self.all().into_iter().filter(|m| m["method"] == method);
        all.map(|m| m["params"].clone()).collect()
    }

    #[track_caller]
    fn wait_for(&self, method: &str, count: usize) -> Vec<Value> {
        wait(method, || self.params(method).len() >= count);
        self.params(method)
    }

    fn document(&self, path: &str) -> Option<String> {
        self.documents.lock().unwrap().get(&uri(path)).cloned()
    }

    fn track(&self, method: &str, params: &Value) {
        let mut documents = self.documents.lock().unwrap();
        let id = params["textDocument"]["uri"].as_str().unwrap_or_default().to_string();
        match method {
            "textDocument/didOpen" => {
                let text = params["textDocument"]["text"].as_str().unwrap().to_string();
                assert!(documents.insert(id, text).is_none(), "document ouvert deux fois");
            }
            "textDocument/didClose" => {
                documents.remove(&id).expect("document jamais ouvert");
            }
            "textDocument/didChange" => {
                let utf8 = self.capabilities["positionEncoding"] == "utf-8";
                let text = documents.get_mut(&id).expect("document jamais ouvert");
                for change in params["contentChanges"].as_array().unwrap() {
                    let new = change["text"].as_str().unwrap();
                    *text = match change.get("range") {
                        None => new.to_string(),
                        Some(range) if utf8 => splice(text.as_bytes().to_vec(), b'\n', new.bytes(), range, |b| {
                            String::from_utf8(b).unwrap()
                        }),
                        Some(range) => splice(
                            text.encode_utf16().collect(),
                            u16::from(b'\n'),
                            new.encode_utf16(),
                            range,
                            |u| String::from_utf16(&u).unwrap(),
                        ),
                    };
                }
            }
            _ => {}
        }
    }
}

/// Remplace une plage en comptant directement les unités du protocole (lignes en `\n`).
fn splice<U: Copy + PartialEq>(
    mut units: Vec<U>,
    newline: U,
    new: impl Iterator<Item = U>,
    range: &Value,
    decode: impl Fn(Vec<U>) -> String,
) -> String {
    let offset = |p: &Value| {
        let line = p["line"].as_u64().unwrap() as usize;
        let starts = std::iter::once(0).chain((0..units.len()).filter(|&i| units[i] == newline).map(|i| i + 1));
        starts.into_iter().nth(line).unwrap() + p["character"].as_u64().unwrap() as usize
    };
    let (start, end) = (offset(&range["start"]), offset(&range["end"]));
    units.splice(start..end, new);
    decode(units)
}

struct FakeTransport(Arc<Fake>);

impl Transport for FakeTransport {
    fn send(&self, message: &str) -> Result<()> {
        let message: Value = serde_json::from_str(message).unwrap();
        let fake = &self.0;
        let method = message["method"].as_str().unwrap_or_default().to_string();
        fake.track(&method, &message["params"]);
        let id = message.get("id").cloned();
        fake.received.lock().unwrap().push(message);
        let Some(id) = id.filter(|_| !method.is_empty()) else {
            return Ok(());
        };
        let known = fake.replies.lock().unwrap().get(method.as_str()).cloned();
        let reply = known.unwrap_or_else(|| match method.as_str() {
            "initialize" => Reply::Result(json!({ "capabilities": fake.capabilities })),
            _ => Reply::Result(Value::Null),
        });
        match reply {
            Reply::Result(result) => fake.say(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
            Reply::Error(code, text) => {
                fake.say(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } }));
            }
            Reply::Silence => {}
        }
        Ok(())
    }

    fn stop(&self) {
        if !self.0.stopped.swap(true, Ordering::AcqRel) {
            self.0.emit(LspEvent::Exit { code: None });
        }
    }
}

impl Launcher for Arc<Fake> {
    fn launch(&self, _root: &Path, language: &str, events: StreamSink<LspEvent>) -> BoxFuture<Result<Launched>> {
        *self.events.lock().unwrap() = Some(events);
        let launched = Launched {
            transport: Arc::new(FakeTransport(self.clone())),
            server: format!("factice-{language}"),
            managed: true,
            initialization_options: json!({ "essai": true }),
        };
        Box::pin(async move { Ok(launched) })
    }
}

/// Éditeur factice : note les événements et les éditions, qu'il accepte ou non.
#[derive(Default)]
struct Editor {
    events: Mutex<Vec<(String, ClientEvent)>>,
    edits: Mutex<Vec<(WorkspaceEdit, String, bool)>>,
    refuse: AtomicBool,
    files: Mutex<HashMap<PathBuf, String>>,
}

impl Editor {
    fn events(&self) -> Vec<ClientEvent> {
        self.events.lock().unwrap().iter().map(|(_, e)| e.clone()).collect()
    }

    fn logs(&self) -> String {
        let logs = self.events().into_iter().filter_map(|e| match e {
            ClientEvent::Log(line) => Some(line),
            _ => None,
        });
        logs.collect::<Vec<_>>().join("\n")
    }
}

impl ClientHost for Editor {
    fn event(&self, language: &str, event: ClientEvent) {
        self.events.lock().unwrap().push((language.into(), event));
    }

    fn apply_edit(&self, _language: &str, edit: WorkspaceEdit, title: String, preview: bool) -> BoxFuture<bool> {
        self.edits.lock().unwrap().push((edit, title, preview));
        let accepted = !self.refuse.load(Ordering::Acquire);
        Box::pin(async move { accepted })
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        self.files.lock().unwrap().get(path).cloned()
    }
}

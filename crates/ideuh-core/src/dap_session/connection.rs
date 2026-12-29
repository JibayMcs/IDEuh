//! Connexion à un adaptateur de débogage (protocole DAP) : requêtes numérotées et leurs
//! réponses, événements, requêtes inverses de l'adaptateur (`startDebugging`…). Le transport
//! (processus, socket) est celui de [`crate::dap`].
//!
//! Une requête part dès l'appel à [`Connection::request`], dans l'ordre des appels : les messages
//! passent par une file qu'un fil dédié écrit à l'adaptateur, sans jamais bloquer l'appelant.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use crate::core::{Closed, Sink, StreamSink};
use crate::dap::DapEvent;
use crate::error::Result as CoreResult;
use crate::lsp_client::jsonrpc::BoxFuture;

/// Échec d'une requête.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DapError {
    #[error("session de débogage terminée")]
    Closed,
    #[error("{0}")]
    Response(String),
}

/// Ce qui porte les messages : l'adaptateur lancé par `dap.rs`, ou un adaptateur factice.
pub trait Transport: Send + Sync {
    /// Envoie un message DAP complet. Peut bloquer.
    fn send(&self, message: &str) -> CoreResult<()>;
    /// Arrête l'adaptateur (ou la connexion enfant) ; sans effet s'il l'est déjà.
    fn stop(&self);
    /// Nouvelle connexion au même serveur, pour une session enfant (js-debug).
    fn child(&self, events: StreamSink<DapEvent>) -> BoxFuture<CoreResult<Arc<dyn Transport>>>;
}

/// Ce que l'adaptateur envoie de lui-même. Appelé dans l'ordre, sur le fil qui lit ses messages :
/// ne doit pas bloquer.
pub trait Incoming: Send + Sync {
    fn event(&self, event: &str, body: Value);
    /// Requête inverse : la réponse se donne par [`Connection::respond`].
    fn request(&self, seq: i64, command: &str, arguments: Value);
    fn log(&self, line: String);
    /// L'adaptateur s'est arrêté ; les requêtes en attente ont déjà échoué.
    fn exit(&self);
}

type Reply = Result<Value, DapError>;

struct Inner {
    next_seq: AtomicI64,
    pending: Mutex<HashMap<i64, oneshot::Sender<Reply>>>,
    closed: AtomicBool,
    outgoing: mpsc::Sender<String>,
    queue: Mutex<Option<mpsc::Receiver<String>>>,
    transport: OnceLock<Arc<dyn Transport>>,
    incoming: Arc<dyn Incoming>,
    /// Corps de la réponse à `initialize` : ce que l'adaptateur sait faire.
    capabilities: watch::Sender<Option<Value>>,
    /// Numéro de la requête `initialize`.
    initialize: AtomicI64,
    /// `launch` ou `attach` est dans la file d'envoi (ou la connexion est fermée).
    launched: watch::Sender<bool>,
}

/// Connexion à un adaptateur, à cloner librement. La dernière copie abandonnée l'arrête.
#[derive(Clone)]
pub struct Connection(Arc<Inner>);

struct Receiver(Weak<Inner>);

impl Sink<DapEvent> for Receiver {
    fn send(&self, event: DapEvent) -> Result<(), Closed> {
        Connection(self.0.upgrade().ok_or(Closed)?).handle(event);
        Ok(())
    }
}

impl Connection {
    /// Connexion sans adaptateur : ce qu'on y écrit attend [`Connection::attach`].
    pub fn new(incoming: Arc<dyn Incoming>) -> Self {
        let (outgoing, queue) = mpsc::channel();
        Self(Arc::new(Inner {
            next_seq: AtomicI64::new(1),
            pending: Default::default(),
            closed: AtomicBool::new(false),
            outgoing,
            queue: Mutex::new(Some(queue)),
            transport: OnceLock::new(),
            incoming,
            capabilities: watch::Sender::new(None),
            initialize: AtomicI64::new(0),
            launched: watch::Sender::new(false),
        }))
    }

    /// Destinataire des messages de l'adaptateur, à donner au lancement.
    pub fn sink(&self) -> StreamSink<DapEvent> {
        Arc::new(Receiver(Arc::downgrade(&self.0)))
    }

    pub fn attach(&self, transport: Arc<dyn Transport>) -> CoreResult<()> {
        let Some(queue) = self.0.queue.lock().unwrap().take() else {
            transport.stop();
            return Ok(());
        };
        let _ = self.0.transport.set(transport.clone());
        if self.is_closed() {
            transport.stop();
            return Ok(());
        }
        let incoming = self.0.incoming.clone();
        std::thread::Builder::new().name("dap-write".into()).spawn(move || {
            for message in queue {
                if let Err(e) = transport.send(&message) {
                    incoming.log(e.to_string());
                }
            }
        })?;
        Ok(())
    }

    pub fn transport(&self) -> Option<Arc<dyn Transport>> {
        self.0.transport.get().cloned()
    }

    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    fn write(&self, message: Value) {
        if !self.is_closed() {
            let _ = self.0.outgoing.send(message.to_string());
        }
    }

    /// Envoie une requête tout de suite ; le futur rendu attend le corps de la réponse.
    pub fn request(&self, command: &str, arguments: Value) -> impl Future<Output = Reply> + Send + use<> {
        let seq = self.0.next_seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.0.pending.lock().unwrap().insert(seq, tx);
        // Vérifié après l'inscription : `close` passe soit avant (vu ici), soit après.
        if self.is_closed() {
            self.0.pending.lock().unwrap().remove(&seq);
        } else {
            if command == "initialize" {
                self.0.initialize.store(seq, Ordering::Release);
            }
            let mut message = json!({ "seq": seq, "type": "request", "command": command });
            if !arguments.is_null() {
                message["arguments"] = arguments;
            }
            self.write(message);
            if matches!(command, "launch" | "attach") {
                self.0.launched.send_replace(true);
            }
        }
        async move { rx.await.unwrap_or(Err(DapError::Closed)) }
    }

    /// Répond à une requête inverse.
    pub fn respond(&self, request_seq: i64, command: &str, result: Result<Value, String>) {
        let mut message = json!({
            "seq": self.0.next_seq.fetch_add(1, Ordering::Relaxed),
            "type": "response",
            "request_seq": request_seq,
            "command": command,
            "success": result.is_ok(),
        });
        match result {
            Ok(body) => message["body"] = body,
            Err(e) => message["message"] = e.into(),
        }
        self.write(message);
    }

    /// Capacités annoncées par l'adaptateur, dès sa réponse à `initialize` (vides si la
    /// connexion se ferme avant).
    pub async fn capabilities(&self) -> Value {
        let mut rx = self.0.capabilities.subscribe();
        match rx.wait_for(Option::is_some).await {
            Ok(value) => value.clone().unwrap_or_default(),
            Err(_) => Value::Null,
        }
    }

    /// Attend le départ de `launch` ou `attach` (ou la fermeture) : la configuration doit les
    /// suivre, certains adaptateurs les retenant à jamais s'ils arrivent après elle.
    pub async fn launched(&self) {
        let _ = self.0.launched.subscribe().wait_for(|sent| *sent).await;
    }

    fn set_capabilities(&self, value: Value) {
        self.0.capabilities.send_if_modified(|current| {
            let first = current.is_none();
            if first {
                *current = Some(value);
            }
            first
        });
    }

    fn close(&self) {
        self.0.closed.store(true, Ordering::Release);
        let pending: Vec<_> = self.0.pending.lock().unwrap().drain().collect();
        for (_, tx) in pending {
            let _ = tx.send(Err(DapError::Closed));
        }
        self.set_capabilities(Value::Null);
        self.0.launched.send_replace(true);
    }

    /// Ferme la connexion et arrête l'adaptateur.
    pub fn stop(&self) {
        self.close();
        if let Some(transport) = self.transport() {
            transport.stop();
        }
    }

    fn handle(&self, event: DapEvent) {
        match event {
            DapEvent::Log(line) => self.0.incoming.log(line),
            DapEvent::Exit { .. } => {
                self.close();
                self.0.incoming.exit();
            }
            DapEvent::Message(text) => {
                if let Ok(message) = serde_json::from_str::<Value>(&text) {
                    self.dispatch(message);
                }
            }
        }
    }

    fn dispatch(&self, mut message: Value) {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match message["type"].as_str() {
            Some("response") => {
                let Some(seq) = message["request_seq"].as_i64() else {
                    return;
                };
                let Some(tx) = self.0.pending.lock().unwrap().remove(&seq) else {
                    return;
                };
                let body = message["body"].take();
                let reply = if message["success"].as_bool() == Some(true) {
                    if seq == self.0.initialize.load(Ordering::Acquire) {
                        self.set_capabilities(body.clone());
                    }
                    Ok(body)
                } else {
                    let detail = [&message["message"], &body["error"]["format"]]
                        .into_iter()
                        .find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string));
                    Err(DapError::Response(
                        detail.unwrap_or_else(|| format!("{} : échec", text(&message["command"]))),
                    ))
                };
                let _ = tx.send(reply);
            }
            Some("event") => {
                let body = message["body"].take();
                self.0.incoming.event(&text(&message["event"]), body);
            }
            Some("request") => {
                let arguments = message["arguments"].take();
                let seq = message["seq"].as_i64().unwrap_or_default();
                self.0.incoming.request(seq, &text(&message["command"]), arguments);
            }
            _ => {}
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(transport) = self.transport.get() {
            transport.stop();
        }
    }
}

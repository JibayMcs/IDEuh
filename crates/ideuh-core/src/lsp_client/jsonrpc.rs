//! JSON-RPC 2.0 avec un serveur de langage : requêtes avec réponse, délai et annulation,
//! notifications, et requêtes venant du serveur.
//!
//! Rien ici ne bloque l'appelant : les messages partent dans une file, qu'un fil dédié écrit au
//! serveur dans l'ordre (un serveur occupé peut cesser de lire son entrée). Les délais tournent sur
//! l'exécuteur du cœur : les requêtes s'attendent donc depuis n'importe quel exécuteur, celui de
//! gpui compris.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::core::{Closed, Sink, StreamSink, executor};
use crate::error::Result as CoreResult;
use crate::lsp::LspEvent;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Échec d'une requête.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RpcError {
    /// Requête annulée, ou réponse devenue obsolète d'après le serveur : rien à signaler.
    #[error("requête annulée")]
    Cancelled,
    #[error("pas de réponse après {} s", .after.as_secs())]
    Timeout { after: Duration },
    #[error("le serveur s'est arrêté")]
    Closed,
    /// Le document a été modifié pendant la requête : ses éditions tomberaient à côté.
    #[error("le document a changé entre-temps")]
    Stale,
    #[error("{message}")]
    Response { code: i64, message: String },
}

pub type Result<T> = std::result::Result<T, RpcError>;

impl RpcError {
    pub(crate) fn method_not_found(method: &str) -> Self {
        Self::Response {
            code: -32601,
            message: format!("méthode non gérée : {method}"),
        }
    }

    fn from_response(error: &Value) -> Self {
        let code = error["code"].as_i64().unwrap_or(-32603);
        match code {
            // RequestCancelled, ContentModified, ServerCancelled.
            -32802..=-32800 => Self::Cancelled,
            _ => Self::Response {
                code,
                message: error["message"].as_str().unwrap_or("erreur inconnue").to_string(),
            },
        }
    }
}

/// Ce qui porte les messages : le processus lancé par `lsp.rs`, ou un serveur factice.
pub trait Transport: Send + Sync {
    /// Envoie un message JSON-RPC complet. Peut bloquer.
    fn send(&self, message: &str) -> CoreResult<()>;
    /// Arrête le serveur et ses enfants ; sans effet s'il l'est déjà.
    fn stop(&self);
}

/// Réponse à une requête du serveur : tout de suite, ou après un travail (accord de
/// l'utilisateur…) mené sur l'exécuteur du cœur.
pub enum Answer {
    Now(Result<Value>),
    Later(BoxFuture<Result<Value>>),
}

impl Answer {
    pub fn null() -> Self {
        Self::Now(Ok(Value::Null))
    }
}

/// Ce que le serveur envoie de lui-même. Appelé dans l'ordre, sur le fil qui lit ses messages.
pub trait Incoming: Send + Sync {
    fn request(&self, method: &str, params: Value) -> Answer;
    fn notification(&self, method: &str, params: Value);
    fn log(&self, line: String);
    /// Le processus s'est terminé ; les requêtes en attente ont déjà échoué.
    fn exit(&self, code: Option<i32>);
}

enum Outgoing {
    Message(String),
    /// Prévient quand tout ce qui précède est écrit.
    Flush(oneshot::Sender<()>),
}

struct Inner {
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, oneshot::Sender<Result<Value>>>>,
    closed: AtomicBool,
    outgoing: mpsc::Sender<Outgoing>,
    /// Pris par le fil d'écriture au branchement du transport.
    queue: Mutex<Option<mpsc::Receiver<Outgoing>>>,
    transport: OnceLock<Arc<dyn Transport>>,
    incoming: Arc<dyn Incoming>,
}

/// Connexion à un serveur, à cloner librement. La dernière copie abandonnée arrête le serveur.
#[derive(Clone)]
pub struct Connection(Arc<Inner>);

/// Réception des messages du transport.
struct Receiver(Weak<Inner>);

impl Sink<LspEvent> for Receiver {
    fn send(&self, event: LspEvent) -> std::result::Result<(), Closed> {
        Connection(self.0.upgrade().ok_or(Closed)?).handle(event);
        Ok(())
    }
}

impl Connection {
    /// Connexion sans serveur : ce qu'on y écrit attend [`Connection::attach`].
    pub fn new(incoming: Arc<dyn Incoming>) -> Self {
        let (outgoing, queue) = mpsc::channel();
        Self(Arc::new(Inner {
            next_id: AtomicI64::new(1),
            pending: Default::default(),
            closed: AtomicBool::new(false),
            outgoing,
            queue: Mutex::new(Some(queue)),
            transport: OnceLock::new(),
            incoming,
        }))
    }

    /// Destinataire des messages du serveur, à donner au lancement.
    pub fn sink(&self) -> StreamSink<LspEvent> {
        Arc::new(Receiver(Arc::downgrade(&self.0)))
    }

    /// Branche le serveur lancé et lui envoie ce qui attendait. Une connexion déjà fermée (arrêt
    /// demandé pendant le lancement) l'arrête.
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
        std::thread::Builder::new().name("lsp-write".into()).spawn(move || {
            for item in queue {
                match item {
                    Outgoing::Message(message) => {
                        if let Err(e) = transport.send(&message) {
                            incoming.log(e.to_string());
                        }
                    }
                    Outgoing::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })?;
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    fn write(&self, message: Value) {
        if !self.is_closed() {
            let _ = self.0.outgoing.send(Outgoing::Message(message.to_string()));
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.write(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Envoie une requête et attend sa réponse, au plus `timeout`. Abandonner l'attente (futur
    /// détruit) annule la requête : le serveur en est prévenu, comme au dépassement du délai.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.0.pending.lock().unwrap().insert(id, tx);
        // Vérifié après l'inscription : `close` passe soit avant (vu ici), soit après (il répond).
        if self.is_closed() {
            self.0.pending.lock().unwrap().remove(&id);
            return Err(RpcError::Closed);
        }
        let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        self.write(message);

        let conn = Arc::downgrade(&self.0);
        let _guard = RequestGuard {
            conn: self,
            id,
            timer: executor::spawn(async move {
                tokio::time::sleep(timeout).await;
                if let Some(inner) = conn.upgrade() {
                    Connection(inner).abandon(id, RpcError::Timeout { after: timeout });
                }
            }),
        };
        rx.await.unwrap_or(Err(RpcError::Closed))
    }

    /// Oublie une requête encore en attente et demande au serveur d'y renoncer.
    fn abandon(&self, id: i64, reason: RpcError) {
        let pending = self.0.pending.lock().unwrap().remove(&id);
        if let Some(tx) = pending {
            let _ = tx.send(Err(reason));
            self.notify("$/cancelRequest", json!({ "id": id }));
        }
    }

    /// Plus rien n'est envoyé, et les requêtes en attente échouent.
    fn close(&self) {
        self.0.closed.store(true, Ordering::Release);
        let pending: Vec<_> = self.0.pending.lock().unwrap().drain().collect();
        for (_, tx) in pending {
            let _ = tx.send(Err(RpcError::Closed));
        }
    }

    fn handle(&self, event: LspEvent) {
        match event {
            LspEvent::Log(line) => self.0.incoming.log(line),
            LspEvent::Exit { code } => {
                self.close();
                self.0.incoming.exit(code);
            }
            LspEvent::Message(text) => match serde_json::from_str::<Value>(&text) {
                Ok(message) => self.dispatch(message),
                Err(_) => {
                    let start: String = text.chars().take(200).collect();
                    self.0.incoming.log(format!("message illisible : {start}"));
                }
            },
        }
    }

    fn dispatch(&self, mut message: Value) {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str).map(str::to_string);
        let params = message.get_mut("params").map(Value::take).unwrap_or_default();
        match (id, method) {
            (Some(id), None) => {
                let pending = id.as_i64().and_then(|id| self.0.pending.lock().unwrap().remove(&id));
                // Absente : déjà annulée ou trop tardive.
                if let Some(tx) = pending {
                    let _ = tx.send(match message.get("error") {
                        Some(error) if !error.is_null() => Err(RpcError::from_response(error)),
                        _ => Ok(message.get_mut("result").map(Value::take).unwrap_or_default()),
                    });
                }
            }
            (Some(id), Some(method)) => match self.0.incoming.request(&method, params) {
                Answer::Now(result) => self.answer(id, result),
                Answer::Later(work) => {
                    let conn = self.clone();
                    executor::spawn(async move { conn.answer(id, work.await) });
                }
            },
            (None, Some(method)) => self.0.incoming.notification(&method, params),
            (None, None) => {}
        }
    }

    fn answer(&self, id: Value, result: Result<Value>) {
        self.write(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => {
                let code = match e {
                    RpcError::Response { code, .. } => code,
                    RpcError::Cancelled => -32800,
                    _ => -32603,
                };
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": e.to_string() } })
            }
        });
    }

    /// Arrêt propre (`shutdown` puis `exit`, `grace` au plus), puis arrêt forcé du processus et de
    /// ses enfants.
    pub async fn stop(&self, grace: Duration) {
        if !self.is_closed() && self.0.transport.get().is_some() {
            let _ = self.request("shutdown", Value::Null, grace).await;
            self.write(json!({ "jsonrpc": "2.0", "method": "exit" }));
            let (tx, rx) = oneshot::channel();
            let _ = self.0.outgoing.send(Outgoing::Flush(tx));
            // Un serveur qui ne lit plus son entrée ne doit pas empêcher de l'arrêter.
            let _ = executor::spawn(tokio_timeout(grace, rx)).await;
        }
        self.close();
        if let Some(transport) = self.0.transport.get().cloned() {
            let _ = executor::spawn_blocking(move || transport.stop()).await;
        }
    }
}

/// `tokio::time::timeout`, créé une fois sur l'exécuteur (il lui faut son horloge).
async fn tokio_timeout(delay: Duration, rx: oneshot::Receiver<()>) {
    let _ = tokio::time::timeout(delay, rx).await;
}

/// Annule la requête si son attente est abandonnée, et arrête son minuteur.
struct RequestGuard<'a> {
    conn: &'a Connection,
    id: i64,
    timer: executor::Task<()>,
}

impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        self.timer.abort();
        self.conn.abandon(self.id, RpcError::Cancelled);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(transport) = self.transport.get() {
            transport.stop();
        }
    }
}

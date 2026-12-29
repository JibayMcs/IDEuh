//! JSON-RPC seul : réponses, erreurs, annulation, délais, arrêt.

use std::sync::{Condvar, Mutex};

use super::super::jsonrpc::{Answer, Connection, Incoming, RpcError};
use super::*;
use crate::core::executor::{block_on, spawn};

const LONG: Duration = Duration::from_secs(5);

/// Client qui ne connaît qu'une requête, `double`, et note le reste.
#[derive(Default)]
struct Notes(Mutex<Vec<String>>);

impl Incoming for Notes {
    fn request(&self, method: &str, params: Value) -> Answer {
        match method {
            "double" => Answer::Later(Box::pin(async move { Ok(json!(params.as_i64().unwrap() * 2)) })),
            _ => Answer::Now(Err(RpcError::method_not_found(method))),
        }
    }
    fn notification(&self, method: &str, params: Value) {
        self.0.lock().unwrap().push(format!("{method} {params}"));
    }
    fn log(&self, line: String) {
        self.0.lock().unwrap().push(line);
    }
    fn exit(&self, code: Option<i32>) {
        self.0.lock().unwrap().push(format!("exit {code:?}"));
    }
}

fn connect() -> (Connection, Arc<Fake>, Arc<Notes>) {
    let (fake, notes) = (Fake::new(json!({})), Arc::new(Notes::default()));
    let conn = Connection::new(notes.clone());
    *fake.events.lock().unwrap() = Some(conn.sink());
    conn.attach(Arc::new(FakeTransport(fake.clone()))).unwrap();
    (conn, fake, notes)
}

#[test]
fn requests_get_their_own_answer() {
    let (conn, fake, _) = connect();
    fake.result("a", json!("réponse 🦀"));
    fake.reply("b", Reply::Error(-32602, "mauvais paramètres"));
    fake.reply("c", Reply::Error(-32801, "contenu modifié"));
    assert_eq!(block_on(conn.request("a", json!([1]), LONG)), Ok(json!("réponse 🦀")));
    let refused = block_on(conn.request("b", Value::Null, LONG)).unwrap_err();
    assert_eq!(refused.to_string(), "mauvais paramètres");
    assert_eq!(block_on(conn.request("c", Value::Null, LONG)), Err(RpcError::Cancelled));
    // Sans paramètres : le champ est absent, pas nul.
    assert!(fake.all()[1].get("params").is_none());
}

#[test]
fn answers_may_come_out_of_order() {
    let (conn, fake, _) = connect();
    fake.reply("lent", Reply::Silence);
    let slow = spawn({
        let conn = conn.clone();
        async move { conn.request("lent", Value::Null, LONG).await }
    });
    fake.wait_for("lent", 1);
    assert_eq!(block_on(conn.request("vite", Value::Null, LONG)), Ok(Value::Null));
    let id = fake.all()[0]["id"].clone();
    fake.say(json!({ "jsonrpc": "2.0", "id": id, "result": 7 }));
    assert_eq!(block_on(slow).unwrap(), Ok(json!(7)));
}

#[test]
fn a_dropped_request_is_cancelled() {
    let (conn, fake, _) = connect();
    fake.reply("lent", Reply::Silence);
    let task = spawn({
        let conn = conn.clone();
        async move { conn.request("lent", Value::Null, LONG).await }
    });
    fake.wait_for("lent", 1);
    task.abort();
    let id = fake.all()[0]["id"].clone();
    assert_eq!(fake.wait_for("$/cancelRequest", 1), [json!({ "id": id })]);
    // Une réponse terminée n'annule rien.
    block_on(conn.request("vite", Value::Null, LONG)).unwrap();
    block_on(conn.request("vite", Value::Null, LONG)).unwrap();
    assert_eq!(fake.params("$/cancelRequest").len(), 1);
}

#[test]
fn a_silent_server_times_out() {
    let (conn, fake, _) = connect();
    fake.reply("lent", Reply::Silence);
    let after = Duration::from_millis(30);
    let result = block_on(conn.request("lent", Value::Null, after));
    assert_eq!(result, Err(RpcError::Timeout { after }));
    fake.wait_for("$/cancelRequest", 1);
}

#[test]
fn the_end_of_the_process_fails_pending_requests() {
    let (conn, fake, notes) = connect();
    fake.reply("lent", Reply::Silence);
    let task = spawn({
        let conn = conn.clone();
        async move { conn.request("lent", Value::Null, LONG).await }
    });
    fake.wait_for("lent", 1);
    fake.crash();
    assert_eq!(block_on(task).unwrap(), Err(RpcError::Closed));
    assert_eq!(block_on(conn.request("a", Value::Null, LONG)), Err(RpcError::Closed));
    assert_eq!(*notes.0.lock().unwrap(), ["exit Some(101)"]);
}

#[test]
fn the_server_can_ask_and_notify() {
    let (_conn, fake, notes) = connect();
    assert_eq!(fake.ask("s1", "double", json!(21))["result"], 42);
    assert_eq!(fake.ask("s2", "inconnue", Value::Null)["error"]["code"], -32601);
    fake.notify("bonjour", json!(1));
    fake.emit(LspEvent::Log("trace".into()));
    fake.emit(LspEvent::Message("{pas du json".into()));
    assert_eq!(
        *notes.0.lock().unwrap(),
        ["bonjour 1", "trace", "message illisible : {pas du json"]
    );
}

#[test]
fn stop_is_clean_then_forced() {
    let (conn, fake, _) = connect();
    block_on(conn.stop(LONG));
    let methods: Vec<_> = fake.all().iter().map(|m| m["method"].clone()).collect();
    assert_eq!(methods, ["shutdown", "exit"]);
    assert!(fake.stopped.load(Ordering::Acquire));
    assert!(conn.is_closed());
}

/// Serveur qui ne lit plus son entrée : l'écriture bloque jusqu'à son arrêt.
#[derive(Default)]
struct Stuck(Mutex<bool>, Condvar);

impl Transport for Stuck {
    fn send(&self, _message: &str) -> Result<()> {
        let _guard = self.1.wait_while(self.0.lock().unwrap(), |stopped| !*stopped).unwrap();
        Ok(())
    }
    fn stop(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
}

#[test]
fn a_stuck_server_can_be_stopped() {
    let conn = Connection::new(Arc::new(Notes::default()));
    let stuck = Arc::new(Stuck::default());
    conn.attach(stuck.clone()).unwrap();
    // Écrire ne bloque pas l'appelant.
    conn.notify("a", Value::Null);
    block_on(conn.stop(Duration::from_millis(30)));
    assert!(*stuck.0.lock().unwrap());
}

#[test]
fn a_connection_closed_during_launch_stops_the_server() {
    let conn = Connection::new(Arc::new(Notes::default()));
    block_on(conn.stop(LONG));
    let stuck = Arc::new(Stuck::default());
    conn.attach(stuck.clone()).unwrap();
    assert!(*stuck.0.lock().unwrap());
}

#[test]
fn an_abandoned_connection_stops_the_server() {
    let (conn, fake, _) = connect();
    drop(conn);
    wait("arrêt", || fake.stopped.load(Ordering::Acquire));
}

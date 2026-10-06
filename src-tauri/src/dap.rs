//! Débogueur : sessions DAP (Debug Adapter Protocol) avec les adaptateurs de la boîte à
//! outils. Le backend ne fait que transporter les messages (encadrés par `Content-Length`,
//! comme LSP) ; le protocole est mené par l'interface (src/lib/debug/).
//!
//! - CodeLLDB (Rust, C, C++) : processus dialoguant sur stdin / stdout.
//! - js-debug (JavaScript / TypeScript) : serveur TCP local ; chaque session enfant
//!   (`startDebugging`) ouvre une nouvelle connexion au même serveur.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::error::{Error, Result, blocking};
use crate::framed::read_message;
use crate::guard;
use crate::toolchain;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "data")]
pub enum DapEvent {
    /// Message DAP complet reçu de l'adaptateur.
    Message(String),
    /// Ligne écrite par l'adaptateur sur sa sortie d'erreur (journal).
    Log(String),
    Exit {
        code: Option<i32>,
    },
}

struct Session {
    writer: Box<dyn Write + Send>,
    /// Groupe de processus de l'adaptateur (absent pour une connexion enfant).
    pgid: Option<i32>,
    /// Port du serveur js-debug, pour les connexions enfants.
    port: Option<u16>,
    /// Connexion TCP, fermée à l'arrêt.
    stream: Option<TcpStream>,
}

#[derive(Default)]
pub struct DapManager {
    next_id: AtomicU32,
    sessions: Mutex<HashMap<u32, Arc<Mutex<Session>>>>,
}

fn kill_group(pgid: i32) {
    if pgid > 0 {
        // SAFETY : envoi de signal au groupe créé au lancement de l'adaptateur.
        unsafe { libc::kill(-pgid, libc::SIGTERM) };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
        });
    }
}

impl DapManager {
    pub fn kill_all(&self) {
        for (_, s) in self.sessions.lock().unwrap().drain() {
            if let Some(pgid) = s.lock().unwrap().pgid {
                kill_group(pgid);
            }
        }
    }

    fn insert(&self, session: Session) -> u32 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sessions.lock().unwrap().insert(id, Arc::new(Mutex::new(session)));
        id
    }

    fn get(&self, id: u32) -> Result<Arc<Mutex<Session>>> {
        self.sessions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::msg(format!("session de débogage {id} terminée")))
    }
}

/// Relaie les messages lus vers l'interface, puis signale la fin.
fn pump(
    id: u32,
    app: AppHandle,
    reader: impl Read + Send + 'static,
    on_event: Channel<DapEvent>,
    child: Option<std::process::Child>,
) -> Result<()> {
    std::thread::Builder::new().name(format!("dap-{id}")).spawn(move || {
        let mut reader = BufReader::new(reader);
        while let Some(message) = read_message(&mut reader) {
            if on_event.send(DapEvent::Message(message)).is_err() {
                break;
            }
        }
        let code = child.and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
        app.state::<DapManager>().sessions.lock().unwrap().remove(&id);
        let _ = on_event.send(DapEvent::Exit { code });
    })?;
    Ok(())
}

fn forward_logs(reader: impl Read + Send + 'static, on_event: Channel<DapEvent>) -> Result<()> {
    std::thread::Builder::new().name("dap-log".into()).spawn(move || {
        for line in BufReader::new(reader).lines().map_while(std::result::Result::ok) {
            let _ = on_event.send(DapEvent::Log(line));
        }
    })?;
    Ok(())
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port())
}

fn connect(port: u16, timeout: Duration) -> Result<TcpStream> {
    let start = Instant::now();
    loop {
        match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            Ok(s) => return Ok(s),
            Err(_) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(Error::msg(format!("adaptateur de débogage injoignable : {e}"))),
        }
    }
}

/// Lance l'adaptateur d'un débogueur et ouvre une session.
#[tauri::command]
pub fn dap_start(
    root: String,
    adapter: String,
    on_event: Channel<DapEvent>,
    app: AppHandle,
    state: State<'_, DapManager>,
) -> Result<u32> {
    let root = guard::check(&app, &root)?;
    match adapter.as_str() {
        "codelldb" => {
            let program = toolchain::installed_path("codelldb", "adapter/codelldb")?;
            let liblldb = toolchain::installed_path("codelldb", "lldb/lib/liblldb.so")?;
            let mut child = Command::new(program)
                .arg("--liblldb")
                .arg(liblldb)
                .current_dir(&root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()
                .map_err(|e| Error::msg(format!("lancement de CodeLLDB impossible : {e}")))?;
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            forward_logs(child.stderr.take().unwrap(), on_event.clone())?;
            let id = state.insert(Session {
                writer: Box::new(stdin),
                pgid: Some(child.id() as i32),
                port: None,
                stream: None,
            });
            pump(id, app, stdout, on_event, Some(child))?;
            Ok(id)
        }
        "js-debug" => {
            let node = toolchain::installed_path("node", "bin/node")?;
            let server = toolchain::installed_path("js-debug", "src/dapDebugServer.js")?;
            let port = free_port()?;
            let mut child = Command::new(node)
                .arg(server)
                .arg(port.to_string())
                .arg("127.0.0.1")
                .current_dir(&root)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()
                .map_err(|e| Error::msg(format!("lancement de js-debug impossible : {e}")))?;
            forward_logs(child.stdout.take().unwrap(), on_event.clone())?;
            forward_logs(child.stderr.take().unwrap(), on_event.clone())?;
            let pgid = child.id() as i32;
            let stream = match connect(port, Duration::from_secs(10)) {
                Ok(s) => s,
                Err(e) => {
                    kill_group(pgid);
                    return Err(e);
                }
            };
            let id = state.insert(Session {
                writer: Box::new(stream.try_clone()?),
                pgid: Some(pgid),
                port: Some(port),
                stream: Some(stream.try_clone()?),
            });
            pump(id, app, stream, on_event, Some(child))?;
            Ok(id)
        }
        other => Err(Error::msg(format!("débogueur inconnu : {other}"))),
    }
}

/// Session enfant (js-debug `startDebugging`) : nouvelle connexion au serveur du parent.
#[tauri::command]
pub fn dap_connect(
    parent: u32,
    on_event: Channel<DapEvent>,
    app: AppHandle,
    state: State<'_, DapManager>,
) -> Result<u32> {
    let port = state
        .get(parent)?
        .lock()
        .unwrap()
        .port
        .ok_or_else(|| Error::msg("cet adaptateur n'accepte pas de session enfant"))?;
    let stream = connect(port, Duration::from_secs(5))?;
    let id = state.insert(Session {
        writer: Box::new(stream.try_clone()?),
        pgid: None,
        port: Some(port),
        stream: Some(stream.try_clone()?),
    });
    pump(id, app, stream, on_event, None)?;
    Ok(id)
}

#[tauri::command]
pub fn dap_send(id: u32, message: String, state: State<'_, DapManager>) -> Result<()> {
    let session = state.get(id)?;
    let mut s = session.lock().unwrap();
    write!(s.writer, "Content-Length: {}\r\n\r\n", message.len())?;
    s.writer.write_all(message.as_bytes())?;
    s.writer.flush()?;
    Ok(())
}

#[tauri::command]
pub fn dap_stop(id: u32, state: State<'_, DapManager>) -> Result<()> {
    if let Some(s) = state.sessions.lock().unwrap().remove(&id) {
        let s = s.lock().unwrap();
        if let Some(stream) = &s.stream {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(pgid) = s.pgid {
            kill_group(pgid);
        }
    }
    Ok(())
}

/// Node géré par IDEuh, pour les programmes JavaScript débogués : son dossier `bin`, et
/// le PATH à leur donner (ce dossier d'abord).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEnv {
    pub node_bin: String,
    pub path: String,
}

#[tauri::command]
pub fn debug_node_env() -> Result<NodeEnv> {
    let bin = toolchain::installed_path("node", "bin")?;
    let path = toolchain::server_path_env(std::slice::from_ref(&bin));
    Ok(NodeEnv {
        node_bin: bin.to_string_lossy().into_owned(),
        path: path.to_string_lossy().into_owned(),
    })
}

// ---------------------------------------------------------------------------
// Programmes Rust à déboguer
// ---------------------------------------------------------------------------

/// Exécutables produits par `cargo <args> --message-format=json` (ex. `build --bin x`,
/// `test --no-run`), dans l'ordre de production.
fn cargo_executables(output: &str) -> Vec<PathBuf> {
    output
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .filter_map(|v| v["executable"].as_str().map(PathBuf::from))
        .collect()
}

/// Compile pour le débogage et renvoie l'exécutable (le dernier produit).
#[tauri::command]
pub async fn debug_cargo_build(root: String, cwd: String, args: Vec<String>, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    let cwd = guard::check(&app, root.join(&cwd))?;
    if args.first().is_some_and(|a| a.starts_with('-')) {
        return Err(Error::msg("commande cargo invalide"));
    }
    blocking(move || {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(&cwd)
            .args(&args)
            .arg("--message-format=json-render-diagnostics");
        let out = crate::process::Run::new("cargo", Duration::from_secs(1800)).finish(cmd)?;
        if !out.success {
            let tail: Vec<&str> = out.stderr.trim().lines().rev().take(15).collect();
            return Err(Error::msg(format!(
                "compilation en échec :\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )));
        }
        cargo_executables(&out.stdout)
            .pop()
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| Error::msg("aucun exécutable produit par cargo"))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cargo_executables() {
        let out = r#"{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":null}
{"reason":"build-script-executed"}
{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/p/target/debug/outil"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(cargo_executables(out), [PathBuf::from("/p/target/debug/outil")]);
    }
}

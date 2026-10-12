use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::error::{Error, Result};
use crate::guard;
use crate::settings::SettingsState;

/// Fenêtre de regroupement de la sortie d'un PTY (latence ajoutée à l'écho, imperceptible).
const PTY_BATCH: std::time::Duration = std::time::Duration::from_millis(6);
/// Au-delà, le lot part sans attendre la fin de la fenêtre (gros débit : `cat`, compilation).
const PTY_BATCH_MAX: usize = 256 * 1024;

/// Message poussé vers le frontend pour un PTY donné.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "event", content = "data")]
pub enum PtyEvent {
    Output(String),
    Exit { code: Option<u32> },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRequest {
    /// Programme à lancer ; `None` = shell de l'utilisateur.
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    /// Variables d'environnement en plus (ex. cache de compilation d'une tâche).
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Ligne de commande lancée par le shell de l'utilisateur en mode interactif (son PATH,
    /// nvm… compris) : configurations d'exécution.
    #[serde(default)]
    pub shell_command: Option<String>,
}

struct PtySession {
    master: Box<dyn MasterPty + Send>,
    /// Vers le thread d'écriture de la session : l'ordre des frappes est conservé et un
    /// processus qui ne lit plus son entrée ne bloque jamais le thread principal.
    input: std::sync::mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
}

/// Nom du programme d'un processus (`/proc/<pid>/comm`).
pub(crate) fn proc_name(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Processus enfants directs.
pub(crate) fn proc_children(pid: u32) -> Vec<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}

const SHELLS: [&str; 6] = ["bash", "zsh", "fish", "sh", "dash", "nu"];

#[derive(Default)]
pub struct PtyManager {
    next_id: AtomicU32,
    // Un verrou par session : une écriture bloquante sur un PTY ne gèle pas les autres.
    sessions: Mutex<HashMap<u32, Arc<Mutex<PtySession>>>>,
    owners: Mutex<HashMap<u32, String>>,
}

impl PtyManager {
    /// Onglet qui a lancé ce processus (fermé ou rechargé : le processus s'arrête).
    pub fn own(&self, id: u32, label: &str) {
        self.owners.lock().unwrap().insert(id, label.to_string());
    }

    /// Ce qui tourne dans les terminaux d'un onglet : commande lancée dans un shell, ou
    /// programme du terminal lui-même (session Claude…).
    pub fn busy(&self, label: &str) -> Vec<String> {
        let ids: Vec<u32> = self
            .owners
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, l)| *l == label)
            .map(|(id, _)| *id)
            .collect();
        let sessions = self.sessions.lock().unwrap();
        let mut out = Vec::new();
        for id in ids {
            let Some(pid) = sessions.get(&id).and_then(|s| s.lock().ok()?.pid) else {
                continue;
            };
            let Some(name) = proc_name(pid) else { continue };
            if SHELLS.contains(&name.as_str()) {
                out.extend(proc_children(pid).into_iter().filter_map(proc_name));
            } else {
                out.push(name);
            }
        }
        out
    }

    /// Arrête les processus lancés par un onglet.
    pub fn kill_owned(&self, label: &str) {
        let ids: Vec<u32> = {
            let mut owners = self.owners.lock().unwrap();
            let ids: Vec<u32> = owners.iter().filter(|(_, l)| *l == label).map(|(id, _)| *id).collect();
            for id in &ids {
                owners.remove(id);
            }
            ids
        };
        for id in ids {
            self.kill_one(id);
        }
    }

    fn kill_one(&self, id: u32) {
        if let Some(s) = self.sessions.lock().unwrap().remove(&id) {
            let _ = s.lock().unwrap().killer.kill();
        }
    }

    pub fn kill_all(&self) {
        let mut sessions = self.sessions.lock().unwrap();
        for (_, s) in sessions.drain() {
            let _ = s.lock().unwrap().killer.kill();
        }
    }

    fn with_session<T>(&self, id: u32, f: impl FnOnce(&mut PtySession) -> Result<T>) -> Result<T> {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::msg(format!("PTY {id} introuvable")))?;
        f(&mut session.lock().unwrap())
    }
}

fn default_shell(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.trim().to_string();
    }
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())
}

#[tauri::command]
pub fn pty_spawn(
    req: SpawnRequest,
    on_event: Channel<PtyEvent>,
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, PtyManager>,
    settings: State<'_, SettingsState>,
) -> Result<u32> {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: req.rows.max(1),
            cols: req.cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| Error::msg(e.to_string()))?;

    let shell = settings.get().terminal.shell;
    let mut cmd = match &req.shell_command {
        Some(line) => {
            let mut cmd = CommandBuilder::new(default_shell(&shell));
            cmd.args(["-ic", line]);
            cmd
        }
        None => {
            let mut cmd = CommandBuilder::new(req.program.clone().unwrap_or_else(|| default_shell(&shell)));
            cmd.args(&req.args);
            cmd
        }
    };
    cmd.cwd(guard::check(&app, &req.cwd)?);
    for (var, value) in crate::process::child_env_fixes() {
        match value {
            Some(v) => cmd.env(var, v),
            None => cmd.env_remove(var),
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "ideuh");
    for (key, value) in &req.env {
        cmd.env(key, value);
    }
    if let Some(socket) = app.try_state::<crate::hooks::HookSocket>() {
        cmd.env(crate::hooks::SOCKET_ENV, &socket.0);
    }

    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| Error::msg(format!("lancement impossible : {e}")))?;
    // Le slave doit être fermé côté parent, sinon on ne reçoit jamais EOF à la fin du process.
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|e| Error::msg(e.to_string()))?;
    let mut writer = pair.master.take_writer().map_err(|e| Error::msg(e.to_string()))?;
    let (input, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new().name("pty-in".into()).spawn(move || {
        for data in input_rx {
            if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    })?;
    let killer = child.clone_killer();
    let pid = child.process_id();

    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    state.sessions.lock().unwrap().insert(
        id,
        Arc::new(Mutex::new(PtySession {
            master: pair.master,
            input,
            killer,
            pid,
        })),
    );

    // Lecture et envoi séparés : chaque message vers la page est un script que WebKit doit
    // compiler, et l'interface de Claude Code redessine son état par petits morceaux, en
    // continu. Les lectures arrivées pendant `PTY_BATCH` partent en un seul message.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new().name(format!("pty-{id}")).spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    })?;
    std::thread::Builder::new()
        .name(format!("pty-{id}-out"))
        .spawn(move || {
            let mut decoder = Utf8Stream::default();
            let mut open = true;
            while open {
                let Ok(first) = rx.recv() else { break };
                let mut bytes = first;
                let deadline = std::time::Instant::now() + PTY_BATCH;
                while bytes.len() < PTY_BATCH_MAX {
                    match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                        Ok(more) => bytes.extend_from_slice(&more),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            open = false;
                            break;
                        }
                    }
                }
                let text = decoder.push(&bytes);
                if !text.is_empty() && on_event.send(PtyEvent::Output(text)).is_err() {
                    break;
                }
            }
            let code = child.wait().ok().map(|s| s.exit_code());
            app.state::<PtyManager>().sessions.lock().unwrap().remove(&id);
            let _ = on_event.send(PtyEvent::Exit { code });
        })?;
    state.own(id, webview.label());
    Ok(id)
}

#[tauri::command]
pub fn pty_write(id: u32, data: String, state: State<'_, PtyManager>) -> Result<()> {
    // Diagnostic : `IDEUH_TRACE_PTY=1` affiche tout ce que le frontend envoie aux process.
    if std::env::var_os("IDEUH_TRACE_PTY").is_some() {
        eprintln!("[pty {id}] <- {data:?}");
    }
    state.with_session(id, |s| {
        s.input
            .send(data.into_bytes())
            .map_err(|_| Error::msg(format!("PTY {id} fermé")))
    })
}

#[tauri::command]
pub fn pty_resize(id: u32, cols: u16, rows: u16, state: State<'_, PtyManager>) -> Result<()> {
    state.with_session(id, |s| {
        s.master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| Error::msg(e.to_string()))
    })
}

#[tauri::command]
pub fn pty_kill(id: u32, state: State<'_, PtyManager>) -> Result<()> {
    let session = state.sessions.lock().unwrap().remove(&id);
    if let Some(s) = session {
        let _ = s.lock().unwrap().killer.kill();
    }
    Ok(())
}

/// Décodeur UTF-8 en flux : une lecture peut couper un caractère multi-octets en deux,
/// on garde la fin incomplète pour la lecture suivante.
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::with_capacity(self.pending.len());
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap());
                    match e.error_len() {
                        // Séquence invalide : on la remplace et on continue.
                        Some(len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &rest[valid + len..];
                        }
                        // Séquence tronquée en fin de buffer : on attend la suite.
                        None => {
                            rest = &rest[valid..];
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Utf8Stream;

    #[test]
    fn keeps_split_multibyte_chars() {
        let mut d = Utf8Stream::default();
        let bytes = "é€".as_bytes();
        assert_eq!(d.push(&bytes[..1]), "");
        assert_eq!(d.push(&bytes[1..3]), "é");
        assert_eq!(d.push(&bytes[3..]), "€");
    }

    #[test]
    fn replaces_invalid_bytes() {
        let mut d = Utf8Stream::default();
        assert_eq!(d.push(&[b'a', 0xff, b'b']), "a\u{fffd}b");
    }
}

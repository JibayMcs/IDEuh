//! Terminaux de la version Tauri : la page reçoit du texte, regroupé. Chaque message est un
//! script que WebKit doit compiler, et l'interface de Claude Code redessine son état par petits
//! morceaux, en continu.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::adapter::sink;
use ideuh_core::core::{Closed, Core, Sink, WorkspaceId};
use ideuh_core::error::Result;
use ideuh_core::pty::{self, PtyEvent, SpawnRequest};

/// Fenêtre de regroupement de la sortie d'un PTY (latence ajoutée à l'écho, imperceptible).
const PTY_BATCH: Duration = Duration::from_millis(6);
/// Au-delà, le lot part sans attendre la fin de la fenêtre (gros débit : `cat`, compilation).
const PTY_BATCH_MAX: usize = 256 * 1024;

/// Message poussé vers le frontend pour un PTY donné.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "event", content = "data")]
pub enum PtyMessage {
    Output(String),
    Exit { code: Option<u32> },
}

#[tauri::command]
pub fn pty_spawn(
    req: SpawnRequest,
    on_event: Channel<PtyMessage>,
    webview: tauri::Webview,
    core: State<'_, Core>,
) -> Result<u32> {
    let (tx, rx) = mpsc::channel();
    let page = sink(on_event);
    let id = pty::spawn(&core, req, Arc::new(tx), &WorkspaceId::new(webview.label()))?;
    std::thread::Builder::new()
        .name(format!("pty-{id}-out"))
        .spawn(move || forward(rx, &*page))?;
    Ok(id)
}

#[tauri::command]
pub fn pty_write(id: u32, data: String, core: State<'_, Core>) -> Result<()> {
    core.pty.write(id, data)
}

#[tauri::command]
pub fn pty_resize(id: u32, cols: u16, rows: u16, core: State<'_, Core>) -> Result<()> {
    core.pty.resize(id, cols, rows)
}

#[tauri::command]
pub fn pty_kill(id: u32, core: State<'_, Core>) -> Result<()> {
    core.pty.kill(id);
    Ok(())
}

/// Relaie le flux d'un PTY : les lectures arrivées pendant `PTY_BATCH` partent en un seul
/// message, décodé en UTF-8. S'arrête quand la page n'est plus là.
fn forward(rx: Receiver<PtyEvent>, page: &dyn Sink<PtyMessage>) {
    let send = || -> std::result::Result<(), Closed> {
        let mut decoder = Utf8Stream::default();
        let mut next = rx.recv().ok();
        while let Some(event) = next.take() {
            let mut bytes = match event {
                PtyEvent::Output(bytes) => bytes,
                PtyEvent::Exit { code } => return page.send(PtyMessage::Exit { code }),
            };
            let deadline = Instant::now() + PTY_BATCH;
            while bytes.len() < PTY_BATCH_MAX {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(PtyEvent::Output(more)) => bytes.extend_from_slice(&more),
                    // La fin part après ce lot.
                    Ok(exit) => {
                        next = Some(exit);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
                }
            }
            let text = decoder.push(&bytes);
            if !text.is_empty() {
                page.send(PtyMessage::Output(text))?;
            }
            if next.is_none() {
                next = rx.recv().ok();
            }
        }
        Ok(())
    };
    let _ = send();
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
    use super::*;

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

    #[test]
    fn batches_output_and_ends_with_the_exit_code() {
        let (tx, rx) = mpsc::channel();
        let (page, messages) = mpsc::channel();
        for bytes in [&b"a\xc3"[..], b"\xa9b"] {
            tx.send(PtyEvent::Output(bytes.to_vec())).unwrap();
        }
        tx.send(PtyEvent::Exit { code: Some(3) }).unwrap();
        forward(rx, &page);
        let got: Vec<_> = messages.try_iter().collect();
        assert_eq!(
            got,
            [PtyMessage::Output("aéb".into()), PtyMessage::Exit { code: Some(3) }]
        );
    }
}

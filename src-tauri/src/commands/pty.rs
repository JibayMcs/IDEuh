//! Terminaux de la version Tauri : enveloppes des commandes. Le regroupement de la sortie et le
//! décodage UTF-8 sont dans le cœur (`ideuh_core::pty::forward`).

use std::sync::Arc;
use std::sync::mpsc;

use tauri::State;
use tauri::ipc::Channel;

use crate::adapter::sink;
use ideuh_core::core::{Core, WorkspaceId};
use ideuh_core::error::Result;
use ideuh_core::pty::{self, PtyEvent, PtyMessage, SpawnRequest};

#[tauri::command]
pub fn pty_spawn(
    req: SpawnRequest,
    on_event: Channel<PtyMessage>,
    webview: tauri::Webview,
    core: State<'_, Core>,
) -> Result<u32> {
    let (tx, rx) = mpsc::channel::<PtyEvent>();
    let page = sink(on_event);
    let id = pty::spawn(&core, req, Arc::new(tx), &WorkspaceId::new(webview.label()))?;
    let relay = std::thread::Builder::new()
        .name(format!("pty-{id}-out"))
        .spawn(move || pty::forward(rx, &*page));
    if let Err(e) = relay {
        // L'interface ne recevra pas l'identifiant : le terminal ne doit pas lui survivre.
        core.pty.kill(id);
        return Err(e.into());
    }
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

//! Serveurs de langage (`lsp.rs`).

use std::sync::Arc;

use tauri::State;
use tauri::ipc::Channel;

use crate::core::{Core, WorkspaceId};
use crate::error::Result;
use crate::lsp::{self, LspEvent, LspStarted};

#[tauri::command]
pub async fn lsp_start(
    root: String,
    language: String,
    on_event: Channel<LspEvent>,
    webview: tauri::Webview,
    core: State<'_, Core>,
) -> Result<LspStarted> {
    let owner = WorkspaceId::new(webview.label());
    lsp::start(&core, &root, &language, Arc::new(on_event), &owner).await
}

#[tauri::command]
pub fn lsp_send(id: u32, message: String, core: State<'_, Core>) -> Result<()> {
    lsp::send(&core, id, &message)
}

#[tauri::command]
pub fn lsp_stop(id: u32, core: State<'_, Core>) -> Result<()> {
    lsp::stop(&core, id);
    Ok(())
}

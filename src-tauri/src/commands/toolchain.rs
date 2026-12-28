//! Boîte à outils : serveurs de langage et débogueurs installés (`toolchain.rs`).

use std::sync::Arc;

use tauri::State;
use tauri::ipc::Channel;

use crate::core::Core;
use crate::error::Result;
use crate::platform::Slash;
use crate::toolchain::{self, DebuggerStatus, InstallEvent, LanguageStatus};

#[tauri::command]
pub fn debugger_status() -> Vec<DebuggerStatus> {
    toolchain::debugger_status()
}

#[tauri::command]
pub async fn debugger_install(id: String, on_event: Channel<InstallEvent>, core: State<'_, Core>) -> Result<()> {
    toolchain::debugger_install(&core, &id, Arc::new(on_event)).await
}

#[tauri::command]
pub fn toolchain_status(core: State<'_, Core>) -> Result<Vec<LanguageStatus>> {
    Ok(toolchain::toolchain_status(&core))
}

#[tauri::command]
pub fn toolchain_location() -> Result<String> {
    Ok(toolchain::toolchain_dir()?.slash())
}

#[tauri::command]
pub async fn toolchain_install(language: String, on_event: Channel<InstallEvent>, core: State<'_, Core>) -> Result<()> {
    toolchain::toolchain_install(&core, &language, Arc::new(on_event)).await
}

#[tauri::command]
pub fn toolchain_uninstall(language: String) -> Result<()> {
    toolchain::toolchain_uninstall(&language)
}

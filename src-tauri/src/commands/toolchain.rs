//! Boîte à outils : serveurs de langage et débogueurs installés (`toolchain.rs`).

use tauri::State;
use tauri::ipc::Channel;

use crate::adapter::sink;
use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::platform::Slash;
use ideuh_core::toolchain::{self, DebuggerStatus, InstallEvent, LanguageStatus};

#[tauri::command]
pub fn debugger_status() -> Vec<DebuggerStatus> {
    toolchain::debugger_status()
}

#[tauri::command]
pub async fn debugger_install(id: String, on_event: Channel<InstallEvent>, core: State<'_, Core>) -> Result<()> {
    toolchain::debugger_install(&core, &id, sink(on_event)).await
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
    toolchain::toolchain_install(&core, &language, sink(on_event)).await
}

#[tauri::command]
pub fn toolchain_uninstall(language: String) -> Result<()> {
    toolchain::toolchain_uninstall(&language)
}

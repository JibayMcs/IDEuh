//! Débogueur (`dap.rs`).

use tauri::State;
use tauri::ipc::Channel;

use crate::adapter::sink;
use ideuh_core::core::{Core, WorkspaceId};
use ideuh_core::dap::{self, DapEvent, DotnetOutput, NodeEnv};
use ideuh_core::error::Result;

#[tauri::command]
pub fn dap_start(
    root: String,
    adapter: String,
    on_event: Channel<DapEvent>,
    webview: tauri::Webview,
    core: State<'_, Core>,
) -> Result<u32> {
    let owner = WorkspaceId::new(webview.label());
    dap::start(&core, &root, &adapter, sink(on_event), &owner)
}

#[tauri::command]
pub fn dap_connect(
    parent: u32,
    on_event: Channel<DapEvent>,
    webview: tauri::Webview,
    core: State<'_, Core>,
) -> Result<u32> {
    let owner = WorkspaceId::new(webview.label());
    dap::connect_child(&core, parent, sink(on_event), &owner)
}

#[tauri::command]
pub fn dap_send(id: u32, message: String, core: State<'_, Core>) -> Result<()> {
    dap::send(&core, id, &message)
}

#[tauri::command]
pub fn dap_stop(id: u32, core: State<'_, Core>) -> Result<()> {
    dap::stop(&core, id);
    Ok(())
}

#[tauri::command]
pub fn debug_node_env() -> Result<NodeEnv> {
    dap::debug_node_env()
}

#[tauri::command]
pub async fn debug_cargo_build(root: String, cwd: String, args: Vec<String>, core: State<'_, Core>) -> Result<String> {
    dap::debug_cargo_build(&core, &root, &cwd, args).await
}

#[tauri::command]
pub async fn debug_dotnet_build(
    root: String,
    cwd: String,
    args: Vec<String>,
    core: State<'_, Core>,
) -> Result<Vec<DotnetOutput>> {
    dap::debug_dotnet_build(&core, &root, &cwd, args).await
}

#[tauri::command]
pub fn debug_find_program(root: String, cwd: String, name: String, core: State<'_, Core>) -> Result<String> {
    dap::debug_find_program(&core, &root, &cwd, &name)
}

#[tauri::command]
pub fn debug_paths_exist(paths: Vec<String>) -> Vec<bool> {
    dap::debug_paths_exist(paths)
}

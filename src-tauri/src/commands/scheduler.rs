//! Exécution des graphes (`scheduler`) et décisions sur leurs nœuds (`scheduler::interact`).

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::orchestrator::takeover;
use ideuh_core::scheduler::{self, ChatEntry, FixRequest, LogEntry, NodeAction, interact};

#[tauri::command]
pub async fn graph_node_stop(root: String, id: i64, node: String, core: State<'_, Core>) -> Result<bool> {
    scheduler::graph_node_stop(&core, &root, id, node).await
}

#[tauri::command]
pub async fn graph_node_pause_after(
    root: String,
    id: i64,
    node: String,
    enabled: bool,
    core: State<'_, Core>,
) -> Result<()> {
    scheduler::pause_point::graph_node_pause_after(&core, &root, id, node, enabled).await
}

#[tauri::command]
pub async fn graph_node_takeover(root: String, id: i64, node: String, core: State<'_, Core>) -> Result<String> {
    takeover::graph_node_takeover(&core, &root, id, node).await
}

#[tauri::command]
pub async fn graph_node_live(root: String, id: i64, node: String, core: State<'_, Core>) -> Result<String> {
    scheduler::graph_node_live(&core, &root, id, node).await
}

#[tauri::command]
pub async fn graph_node_chat(
    root: String,
    id: i64,
    node: String,
    since: Option<usize>,
    core: State<'_, Core>,
) -> Result<Vec<ChatEntry>> {
    scheduler::graph_node_chat(&core, &root, id, node, since).await
}

#[tauri::command]
pub async fn graph_node_log(root: String, id: i64, node: String, core: State<'_, Core>) -> Result<Vec<LogEntry>> {
    scheduler::graph_node_log(&core, &root, id, node).await
}

#[tauri::command]
pub async fn graph_run(root: String, id: i64, core: State<'_, Core>) -> Result<()> {
    scheduler::graph_run(&core, &root, id).await
}

#[tauri::command]
pub async fn graph_pause(root: String, id: i64, core: State<'_, Core>) -> Result<()> {
    scheduler::graph_pause(&core, &root, id).await
}

#[tauri::command]
pub async fn graph_cancel(root: String, id: i64, cleanup: Option<bool>, core: State<'_, Core>) -> Result<()> {
    scheduler::graph_cancel(&core, &root, id, cleanup).await
}

#[tauri::command]
pub async fn graph_node_action(
    root: String,
    id: i64,
    node: String,
    action: NodeAction,
    core: State<'_, Core>,
) -> Result<()> {
    scheduler::graph_node_action(&core, &root, id, node, action).await
}

#[tauri::command]
pub async fn graph_node_fix(
    root: String,
    id: i64,
    node: String,
    request: FixRequest,
    core: State<'_, Core>,
) -> Result<Option<String>> {
    interact::graph_node_fix(&core, &root, id, node, request).await
}

#[tauri::command]
pub async fn graph_node_instruct(
    root: String,
    id: i64,
    node: String,
    text: String,
    core: State<'_, Core>,
) -> Result<()> {
    interact::graph_node_instruct(&core, &root, id, node, text).await
}

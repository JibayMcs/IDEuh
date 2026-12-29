//! Graphes de l'orchestrateur : planification (`planner`) et enregistrement (`store`).

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::orchestrator::planner::{self, PlanRequest};
use ideuh_core::orchestrator::store;
use ideuh_core::orchestrator::{GraphConfig, GraphSummary, NodeEdit, Planned};

#[tauri::command]
pub async fn graph_plan(root: String, request: PlanRequest, core: State<'_, Core>) -> Result<Planned> {
    planner::graph_plan(&core, &root, request).await
}

#[tauri::command]
pub async fn graph_replan(root: String, id: i64, feedback: String, core: State<'_, Core>) -> Result<Planned> {
    planner::graph_replan(&core, &root, id, feedback).await
}

#[tauri::command]
pub fn graph_plan_cancel(root: String, core: State<'_, Core>) -> Result<()> {
    planner::graph_plan_cancel(&core, &root)
}

#[tauri::command]
pub async fn graph_list(root: String, core: State<'_, Core>) -> Result<Vec<GraphSummary>> {
    store::graph_list(&core, &root).await
}

#[tauri::command]
pub async fn graph_get(root: String, id: i64, core: State<'_, Core>) -> Result<Planned> {
    store::graph_get(&core, &root, id).await
}

#[tauri::command]
pub async fn graph_set_config(root: String, id: i64, config: GraphConfig, core: State<'_, Core>) -> Result<()> {
    store::graph_set_config(&core, &root, id, config).await
}

#[tauri::command]
pub async fn graph_delete(root: String, id: i64, cleanup: Option<bool>, core: State<'_, Core>) -> Result<()> {
    store::graph_delete(&core, &root, id, cleanup).await
}

#[tauri::command]
pub async fn graph_save(
    root: String,
    id: i64,
    nodes: Vec<NodeEdit>,
    base: Option<Vec<NodeEdit>>,
    unless_running: Option<bool>,
    core: State<'_, Core>,
) -> Result<Option<Planned>> {
    store::graph_save(&core, &root, id, nodes, base, unless_running.unwrap_or(false)).await
}

#[tauri::command]
pub async fn graph_positions(
    root: String,
    id: i64,
    positions: Vec<(String, Option<f64>, Option<f64>)>,
    core: State<'_, Core>,
) -> Result<()> {
    store::graph_positions(&core, &root, id, positions).await
}

#[tauri::command]
pub async fn graph_rename(
    root: String,
    id: i64,
    title: String,
    objective: String,
    core: State<'_, Core>,
) -> Result<()> {
    store::graph_rename(&core, &root, id, title, objective).await
}

#[tauri::command]
pub async fn graph_create(root: String, title: String, objective: String, core: State<'_, Core>) -> Result<Planned> {
    store::graph_create(&core, &root, title, objective).await
}

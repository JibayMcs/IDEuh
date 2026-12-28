use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::orchestrator::Planned;
use ideuh_core::templates::{self, Scope, TemplateInfo};

#[tauri::command]
pub async fn template_list(root: String, core: State<'_, Core>) -> Result<Vec<TemplateInfo>> {
    templates::template_list(&core, &root).await
}

#[tauri::command]
pub async fn template_save(
    root: String,
    graph: i64,
    name: String,
    description: String,
    scope: Scope,
    core: State<'_, Core>,
) -> Result<String> {
    templates::template_save(&core, &root, graph, name, description, scope).await
}

#[tauri::command]
pub async fn template_delete(root: String, id: String, scope: Scope, core: State<'_, Core>) -> Result<()> {
    templates::template_delete(&core, &root, id, scope).await
}

#[tauri::command]
pub async fn graph_from_template(
    root: String,
    id: String,
    scope: Scope,
    objective: String,
    core: State<'_, Core>,
) -> Result<Planned> {
    templates::graph_from_template(&core, &root, id, scope, objective).await
}

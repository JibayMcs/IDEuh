use tauri::State;

use ideuh_core::core::{Core, WorkspaceId};
use ideuh_core::error::Result;
use ideuh_core::project::{self, ProjectInfo};

#[tauri::command]
pub async fn project_open(path: String, webview: tauri::Webview, core: State<'_, Core>) -> Result<ProjectInfo> {
    project::project_open(&core, &path, WorkspaceId::new(webview.label())).await
}

#[tauri::command]
pub fn recent_projects(core: State<'_, Core>) -> Result<Vec<String>> {
    project::recent_projects(&core)
}

#[tauri::command]
pub fn startup_project() -> Option<String> {
    project::startup_project()
}

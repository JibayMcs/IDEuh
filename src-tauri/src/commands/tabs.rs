use std::path::PathBuf;

use tauri::State;

use ideuh_core::core::{Core, WorkspaceId};
use ideuh_core::error::Result;
use ideuh_core::tabs::{self, TabsInfo};

#[tauri::command]
pub fn tabs_list(core: State<'_, Core>) -> TabsInfo {
    tabs::list(&core)
}

/// Nouvel onglet : sur un projet (déjà ouvert : son onglet est activé), ou vide (accueil).
#[tauri::command]
pub fn tab_new(path: Option<String>, core: State<'_, Core>) -> Result<WorkspaceId> {
    tabs::open_folder(&core, path.map(PathBuf::from).as_deref())
}

#[tauri::command]
pub fn tab_activate(label: WorkspaceId, core: State<'_, Core>) -> Result<()> {
    tabs::activate(&core, &label)
}

#[tauri::command]
pub fn tab_busy(label: WorkspaceId, core: State<'_, Core>) -> Vec<String> {
    tabs::busy(&core, &label)
}

#[tauri::command]
pub fn tab_close(label: WorkspaceId, core: State<'_, Core>) -> Result<()> {
    tabs::close(&core, &label)
}

#[tauri::command]
pub fn project_icon(path: String, core: State<'_, Core>) -> Option<String> {
    tabs::project_icon(&core, &path)
}

#[tauri::command]
pub fn tab_web_open(id: String, url: String, title: Option<String>, core: State<'_, Core>) -> Result<()> {
    tabs::web_open(&core, id, &url, title)
}

#[tauri::command]
pub fn tab_web_close(id: String, keep: bool, core: State<'_, Core>) -> Result<()> {
    tabs::web_close(&core, &id, keep)
}

#[tauri::command]
pub fn tab_web_reorder(ids: Vec<String>, core: State<'_, Core>) {
    tabs::web_reorder(&core, &ids);
}

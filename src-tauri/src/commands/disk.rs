//! Poids des projets sur le disque.

use std::sync::Arc;

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::disk::{self, DiskOverview, ProjectDisk};
use ideuh_core::error::Result;

#[tauri::command]
pub async fn disk_overview(refresh: Option<bool>, core: State<'_, Core>) -> Result<DiskOverview> {
    disk::disk_overview(&core, refresh.unwrap_or(false)).await
}

#[tauri::command]
pub async fn disk_project(root: String, refresh: Option<bool>, core: State<'_, Core>) -> Result<Arc<ProjectDisk>> {
    disk::disk_project(&core, &root, refresh.unwrap_or(false)).await
}

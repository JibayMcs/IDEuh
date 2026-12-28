use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::settings::{self, Settings, SettingsPayload};

#[tauri::command]
pub fn settings_get(core: State<'_, Core>) -> Result<SettingsPayload> {
    settings::settings_get(&core)
}

#[tauri::command]
pub async fn monospace_fonts() -> Vec<String> {
    settings::monospace_fonts().await
}

#[tauri::command]
pub fn settings_save(settings: Settings, core: State<'_, Core>) -> Result<()> {
    settings::settings_save(&core, settings)
}

#[tauri::command]
pub fn layout_load() -> Result<Option<serde_json::Value>> {
    settings::layout_load()
}

#[tauri::command]
pub fn layout_save(layout: serde_json::Value) -> Result<()> {
    settings::layout_save(layout)
}

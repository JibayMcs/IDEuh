//! Extensions (`plugins.rs`).

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::platform::Slash;
use ideuh_core::plugins::{self, PluginInfo};

#[tauri::command]
pub fn plugins_list(core: State<'_, Core>) -> Result<Vec<PluginInfo>> {
    Ok(plugins::list(
        &plugins::plugins_dir()?,
        &core.settings.get().plugins.disabled,
    ))
}

#[tauri::command]
pub fn plugin_code(id: String) -> Result<String> {
    plugins::code(&plugins::plugins_dir()?, &id)
}

#[tauri::command]
pub fn plugins_location() -> Result<String> {
    Ok(plugins::plugins_dir()?.slash())
}

#[tauri::command]
pub fn plugin_create_sample() -> Result<String> {
    plugins::create_sample()
}

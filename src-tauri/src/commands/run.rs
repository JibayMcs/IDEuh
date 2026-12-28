use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::run::{self, RunConfig, RunConfigs};

#[tauri::command]
pub async fn run_configs(root: String, core: State<'_, Core>) -> Result<RunConfigs> {
    run::run_configs(&core, &root).await
}

#[tauri::command]
pub async fn run_configs_save(root: String, configs: Vec<RunConfig>, core: State<'_, Core>) -> Result<()> {
    run::run_configs_save(&core, &root, configs).await
}

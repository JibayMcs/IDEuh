use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::sysmon::{self, SystemStats};

#[tauri::command]
pub async fn system_stats(root: Option<String>, core: State<'_, Core>) -> Result<SystemStats> {
    sysmon::system_stats(&core, root).await
}

#[tauri::command]
pub fn perf_dump(label: String, json: String) -> Result<()> {
    sysmon::perf_dump(label, json)
}

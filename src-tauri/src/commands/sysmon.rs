use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::sysmon::{self, SystemStats};

#[tauri::command]
pub async fn system_stats(root: Option<String>, core: State<'_, Core>) -> Result<SystemStats> {
    sysmon::system_stats(&core, root).await
}

#[tauri::command]
pub fn perf_dump(label: String, json: String) -> Result<()> {
    sysmon::perf_dump(label, json)
}

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::turns::{self, GraphStats};

#[tauri::command]
pub async fn graph_stats_get(root: String, id: i64, core: State<'_, Core>) -> Result<GraphStats> {
    turns::stats_of(&core, &root, id).await
}

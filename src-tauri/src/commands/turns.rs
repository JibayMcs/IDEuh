use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::turns::{self, GraphStats};

#[tauri::command]
pub async fn graph_stats_get(root: String, id: i64, core: State<'_, Core>) -> Result<GraphStats> {
    turns::stats_of(&core, &root, id).await
}

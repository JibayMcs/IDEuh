use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::media::{self, MediaItem};

#[tauri::command]
pub async fn graph_media_scan(root: String, id: i64, core: State<'_, Core>) -> Result<usize> {
    media::graph_media_scan(&core, &root, id).await
}

#[tauri::command]
pub async fn graph_media(root: String, id: i64, core: State<'_, Core>) -> Result<Vec<MediaItem>> {
    media::graph_media(&core, &root, id).await
}

#[tauri::command]
pub async fn graph_media_seen(root: String, id: i64, node: Option<String>, core: State<'_, Core>) -> Result<()> {
    media::graph_media_seen(&core, &root, id, node).await
}

#[tauri::command]
pub async fn graph_media_delete(
    root: String,
    id: i64,
    node: Option<String>,
    ids: Vec<i64>,
    core: State<'_, Core>,
) -> Result<usize> {
    media::graph_media_delete(&core, &root, id, node, ids).await
}

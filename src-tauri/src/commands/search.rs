use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::search::{self, ReplaceFile, ReplaceOutcome, SearchQuery, SearchResult};

#[tauri::command]
pub async fn search_text(root: String, query: SearchQuery, core: State<'_, Core>) -> Result<SearchResult> {
    search::search_text(&core, &root, query).await
}

#[tauri::command]
pub async fn replace_text(
    root: String,
    query: SearchQuery,
    files: Vec<ReplaceFile>,
    core: State<'_, Core>,
) -> Result<ReplaceOutcome> {
    search::replace_text(&core, &root, query, files).await
}

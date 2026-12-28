use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::index::{self, IndexStatus, Symbol, SymbolHit};

#[tauri::command]
pub fn index_status(root: String, core: State<'_, Core>) -> Result<IndexStatus> {
    index::index_status(&core, &root)
}

#[tauri::command]
pub async fn index_search(
    root: String,
    query: String,
    limit: Option<usize>,
    core: State<'_, Core>,
) -> Result<Vec<SymbolHit>> {
    index::index_search(&core, &root, query, limit).await
}

#[tauri::command]
pub async fn index_definitions(
    root: String,
    name: String,
    language: Option<String>,
    core: State<'_, Core>,
) -> Result<Vec<SymbolHit>> {
    index::index_definitions(&core, &root, name, language).await
}

#[tauri::command]
pub async fn index_outline(path: String, text: String) -> Result<Vec<Symbol>> {
    index::index_outline(path, text).await
}

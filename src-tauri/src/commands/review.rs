use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::fs::FileContent;
use ideuh_core::review::{self, TouchedFile};

#[tauri::command]
pub async fn conversation_files(root: String, id: String, core: State<'_, Core>) -> Result<Vec<TouchedFile>> {
    review::conversation_files(&core, &root, &id).await
}

#[tauri::command]
pub async fn conversation_baseline(
    root: String,
    id: String,
    path: String,
    core: State<'_, Core>,
) -> Result<Option<FileContent>> {
    review::conversation_baseline(&core, &root, &id, &path).await
}

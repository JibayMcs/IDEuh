use tauri::State;

use ideuh_core::clipboard::{self, ClipboardData};
use ideuh_core::core::Core;
use ideuh_core::error::{Result, blocking};

#[tauri::command]
pub async fn clipboard_read() -> Result<ClipboardData> {
    blocking(clipboard::read).await
}

#[tauri::command]
pub async fn clipboard_copy_files(paths: Vec<String>) -> Result<()> {
    clipboard::copy_files(paths, false).await
}

#[tauri::command]
pub async fn clipboard_copy_image(path: String, core: State<'_, Core>) -> Result<()> {
    clipboard::copy_image(&core, &path).await
}

#[tauri::command]
pub async fn clipboard_paste_into(dir: String, core: State<'_, Core>) -> Result<Vec<String>> {
    clipboard::paste_into(&core, &dir).await
}

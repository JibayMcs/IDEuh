use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::fs::{self, DirEntry, FileContent};

#[tauri::command]
pub async fn read_dir(path: String, core: State<'_, Core>) -> Result<Vec<DirEntry>> {
    fs::read_dir(&core, &path).await
}

#[tauri::command]
pub async fn read_file(path: String, core: State<'_, Core>) -> Result<FileContent> {
    fs::read_file(&core, &path).await
}

#[tauri::command]
pub async fn write_file(path: String, content: String, core: State<'_, Core>) -> Result<()> {
    fs::write_file(&core, &path, &content).await
}

#[tauri::command]
pub async fn write_file_bytes(path: String, base64: String, core: State<'_, Core>) -> Result<()> {
    fs::write_file_bytes(&core, &path, &base64).await
}

#[tauri::command]
pub async fn export_png(
    title: String,
    file_name: String,
    base64: String,
    core: State<'_, Core>,
) -> Result<Option<String>> {
    fs::export_png(&core, title, file_name, base64).await
}

#[tauri::command]
pub fn fs_create(dir: String, name: String, is_dir: bool, core: State<'_, Core>) -> Result<String> {
    fs::fs_create(&core, &dir, &name, is_dir)
}

#[tauri::command]
pub fn fs_rename(path: String, new_name: String, core: State<'_, Core>) -> Result<String> {
    fs::fs_rename(&core, &path, &new_name)
}

#[tauri::command]
pub fn fs_move(from: String, to: String, core: State<'_, Core>) -> Result<String> {
    fs::fs_move(&core, &from, &to)
}

#[tauri::command]
pub fn reveal_path(path: String, core: State<'_, Core>) -> Result<()> {
    fs::reveal_path(&core, &path)
}

#[tauri::command]
pub fn open_url(url: String) -> Result<()> {
    fs::open_in_browser(&url)
}

#[tauri::command]
pub async fn fs_trash(path: String, core: State<'_, Core>) -> Result<()> {
    fs::fs_trash(&core, &path).await
}

#[tauri::command]
pub async fn list_files(root: String, core: State<'_, Core>) -> Result<Vec<String>> {
    fs::list_files(&core, &root).await
}

#[tauri::command]
pub fn paths_exist(paths: Vec<String>, core: State<'_, Core>) -> Vec<bool> {
    fs::paths_exist(&core, &paths)
}

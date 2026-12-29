use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::git::CommitFile;
use ideuh_core::integration::{self, MergeOutcome, RunInfo};
use ideuh_core::tasks;

#[tauri::command]
pub async fn task_enqueue(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    integration::task_enqueue(&core, &root, id).await
}

#[tauri::command]
pub async fn run_resume(root: String, core: State<'_, Core>) -> Result<()> {
    integration::run_resume(&core, &root).await
}

#[tauri::command]
pub fn run_cancel(root: String, core: State<'_, Core>) -> Result<()> {
    integration::run_cancel(&core, &root)
}

#[tauri::command]
pub async fn task_dequeue(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    integration::task_dequeue(&core, &root, id).await
}

#[tauri::command]
pub async fn run_status(root: String, repo: Option<String>, core: State<'_, Core>) -> Result<Option<RunInfo>> {
    integration::run_status(&core, &root, repo).await
}

#[tauri::command]
pub async fn run_list(root: String, core: State<'_, Core>) -> Result<Vec<RunInfo>> {
    integration::run_list(&core, &root).await
}

#[tauri::command]
pub async fn run_files(root: String, repo: Option<String>, core: State<'_, Core>) -> Result<Vec<CommitFile>> {
    integration::run_files(&core, &root, repo).await
}

#[tauri::command]
pub async fn run_merge_blocker(root: String, repo: Option<String>, core: State<'_, Core>) -> Result<Option<String>> {
    integration::run_merge_blocker(&core, &root, repo).await
}

#[tauri::command]
pub async fn run_merge(
    root: String,
    repo: Option<String>,
    cleanup: bool,
    stash: Option<bool>,
    core: State<'_, Core>,
) -> Result<MergeOutcome> {
    integration::run_merge(&core, &root, repo, cleanup, stash).await
}

#[tauri::command]
pub async fn run_mark_merged(root: String, repo: Option<String>, core: State<'_, Core>) -> Result<()> {
    integration::run_mark_merged(&core, &root, repo).await
}

#[tauri::command]
pub async fn run_abandon(root: String, repo: Option<String>, core: State<'_, Core>) -> Result<()> {
    integration::run_abandon(&core, &root, repo).await
}

#[tauri::command]
pub async fn task_ask_integration(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    tasks::task_ask_integration(&core, &root, id).await
}

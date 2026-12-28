//! Tâches : liste, cycle de vie, session et vérifications.

use std::path::Path;

use tauri::State;

use ideuh_core::codex_sessions;
use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::gates::GatesConfig;
use ideuh_core::git::CommitFile;
use ideuh_core::tasks::{
    self, Created, NewTask, TaskInfo, TaskLaunch, VerificationDetails, VerifyOptions, VerifyOutcome,
};

#[tauri::command]
pub async fn task_list(root: String, core: State<'_, Core>) -> Result<Vec<TaskInfo>> {
    tasks::task_list(&core, &root).await
}

#[tauri::command]
pub async fn task_files(root: String, id: String, core: State<'_, Core>) -> Result<Vec<CommitFile>> {
    tasks::task_files(&core, &root, id).await
}

#[tauri::command]
pub async fn task_create(root: String, task: NewTask, core: State<'_, Core>) -> Result<Created> {
    tasks::task_create(&core, &root, task).await
}

#[tauri::command]
pub async fn task_merge(root: String, id: String, core: State<'_, Core>) -> Result<String> {
    tasks::task_merge(&core, &root, id).await
}

#[tauri::command]
pub async fn task_remove(root: String, id: String, force: bool, core: State<'_, Core>) -> Result<()> {
    tasks::task_remove(&core, &root, id, force).await
}

#[tauri::command]
pub async fn task_launch(root: String, id: String, core: State<'_, Core>) -> Result<TaskLaunch> {
    let (spec, codex) = tasks::task_launch(&core, &root, id).await?;
    if let Some(session) = codex {
        let (id, known) = (session.session_id.clone(), session.known.clone());
        codex_sessions::follow(&core, &id, Path::new(&spec.cwd), known, move |codex_id| {
            session.bind(codex_id)
        });
    }
    Ok(spec)
}

#[tauri::command]
pub async fn task_verify(
    root: String,
    id: String,
    options: VerifyOptions,
    core: State<'_, Core>,
) -> Result<VerifyOutcome> {
    tasks::task_verify(&core, &root, id, options).await
}

#[tauri::command]
pub fn task_verify_cancel(id: String) {
    tasks::task_verify_cancel(id)
}

#[tauri::command]
pub async fn task_verification(root: String, id: String, core: State<'_, Core>) -> Result<Option<VerificationDetails>> {
    tasks::task_verification(&core, &root, id).await
}

#[tauri::command]
pub async fn task_repair_message(root: String, id: String, core: State<'_, Core>) -> Result<String> {
    tasks::task_repair_message(&core, &root, id).await
}

#[tauri::command]
pub async fn task_retry(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    tasks::task_retry(&core, &root, id).await
}

#[tauri::command]
pub async fn gates_config(root: String, core: State<'_, Core>) -> Result<GatesConfig> {
    tasks::gates_config(&core, &root).await
}

#[tauri::command]
pub async fn gates_edit(root: String, core: State<'_, Core>) -> Result<String> {
    tasks::gates_edit(&core, &root).await
}

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::reviewer::{self, ReviewDetails, ReviewOptions};
use ideuh_core::tasks;

#[tauri::command]
pub async fn task_review(root: String, id: String, options: ReviewOptions, core: State<'_, Core>) -> Result<()> {
    tasks::task_review(&core, &root, id, options).await
}

#[tauri::command]
pub fn task_review_cancel(id: String) {
    reviewer::task_review_cancel(id)
}

#[tauri::command]
pub async fn task_review_details(root: String, id: String, core: State<'_, Core>) -> Result<Option<ReviewDetails>> {
    reviewer::task_review_details(&core, &root, id).await
}

#[tauri::command]
pub async fn task_send_review(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    tasks::task_send_review(&core, &root, id).await
}

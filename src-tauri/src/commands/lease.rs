use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::lease::{self, Holder};

#[tauri::command]
pub async fn project_lease(root: String, core: State<'_, Core>) -> Result<Option<Holder>> {
    lease::project_lease(&core, &root).await
}

#[tauri::command]
pub async fn project_lease_warning(root: String, core: State<'_, Core>) -> Result<Option<String>> {
    lease::project_lease_warning(&core, &root).await
}

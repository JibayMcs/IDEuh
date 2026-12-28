use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::lease::{self, Holder};

#[tauri::command]
pub async fn project_lease(root: String, core: State<'_, Core>) -> Result<Option<Holder>> {
    lease::project_lease(&core, &root).await
}

#[tauri::command]
pub async fn project_lease_warning(root: String, core: State<'_, Core>) -> Result<Option<String>> {
    lease::project_lease_warning(&core, &root).await
}

use std::collections::BTreeMap;

use tauri::State;

use crate::core::Core;
use crate::error::Result;
use crate::local_store;

#[tauri::command]
pub async fn local_store_save(entries: BTreeMap<String, String>, core: State<'_, Core>) -> Result<()> {
    local_store::save(&core, entries).await
}

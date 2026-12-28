use std::collections::BTreeMap;

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::local_store;

#[tauri::command]
pub async fn local_store_save(entries: BTreeMap<String, String>, core: State<'_, Core>) -> Result<()> {
    local_store::save(&core, entries).await
}

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::mcp;

#[tauri::command]
pub async fn mcp_install(core: State<'_, Core>) -> Result<String> {
    mcp::mcp_install(&core).await
}

#[tauri::command]
pub fn mcp_reply(id: u64, ok: bool, message: String) {
    mcp::mcp_reply(id, ok, message)
}

use tauri::State;

use ideuh_core::claude_cli::{self, CustomCommand, McpServer};
use ideuh_core::core::Core;
use ideuh_core::error::Result;

#[tauri::command]
pub async fn mcp_list(root: String, core: State<'_, Core>) -> Result<Vec<McpServer>> {
    claude_cli::mcp_list(&core, &root).await
}

#[tauri::command]
pub async fn claude_custom_commands(root: String, core: State<'_, Core>) -> Result<Vec<CustomCommand>> {
    claude_cli::project_commands(&core, &root).await
}

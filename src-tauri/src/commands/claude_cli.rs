use tauri::State;

use ideuh_core::claude_cli::{self, CustomCommand, McpServer, Usage};
use ideuh_core::core::Core;
use ideuh_core::error::Result;

#[tauri::command]
pub async fn mcp_list(root: String, core: State<'_, Core>) -> Result<Vec<McpServer>> {
    claude_cli::mcp_list(&core, &root).await
}

#[tauri::command]
pub async fn claude_usage(core: State<'_, Core>) -> Result<Usage> {
    claude_cli::usage(&core).await
}

#[tauri::command]
pub async fn claude_custom_commands(root: String, core: State<'_, Core>) -> Result<Vec<CustomCommand>> {
    claude_cli::project_commands(&core, &root).await
}

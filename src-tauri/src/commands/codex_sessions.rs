use ideuh_core::claude_cli::Usage;
use ideuh_core::codex_sessions;
use ideuh_core::error::{Result, blocking};

#[tauri::command]
pub async fn codex_usage() -> Result<Usage> {
    blocking(codex_sessions::usage).await
}

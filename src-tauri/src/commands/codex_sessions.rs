use crate::claude_cli::Usage;
use crate::codex_sessions;
use crate::error::{Result, blocking};

#[tauri::command]
pub async fn codex_usage() -> Result<Usage> {
    blocking(codex_sessions::usage).await
}

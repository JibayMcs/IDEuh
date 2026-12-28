use tauri::State;

use ideuh_core::assistants::{self, AssistantId, AssistantInfo};
use ideuh_core::claude_cli::Usage;
use ideuh_core::core::Core;
use ideuh_core::error::Result;

#[tauri::command]
pub fn assistants_list(core: State<'_, Core>) -> Vec<AssistantInfo> {
    assistants::list(&core)
}

#[tauri::command]
pub async fn assistant_usage(id: AssistantId, core: State<'_, Core>) -> Result<Usage> {
    assistants::usage(&core, id).await
}

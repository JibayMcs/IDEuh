use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::handoff::{self, ClaudePluginInfo, HandoffPaths};

#[tauri::command]
pub async fn claude_plugin_info(root: String, core: State<'_, Core>) -> Result<ClaudePluginInfo> {
    handoff::plugin_info(&core, &root).await
}

#[tauri::command]
pub fn claude_plugin_reveal(root: String, core: State<'_, Core>) -> Result<()> {
    handoff::plugin_reveal(&core, &root)
}

#[tauri::command]
pub async fn handoff_paths_save(root: String, paths: HandoffPaths, core: State<'_, Core>) -> Result<HandoffPaths> {
    handoff::paths_save(&core, &root, paths).await
}

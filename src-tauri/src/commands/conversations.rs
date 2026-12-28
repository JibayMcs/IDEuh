use tauri::State;

use ideuh_core::assistants::AssistantId;
use ideuh_core::conversations::{self, Conversation, LaunchSpec, TailMessage};
use ideuh_core::core::Core;
use ideuh_core::error::Result;

#[tauri::command]
pub async fn conversations_list(root: String, core: State<'_, Core>) -> Result<Vec<Conversation>> {
    conversations::conversations(&core, &root).await
}

#[tauri::command]
pub async fn conversation_tail(root: String, id: String, core: State<'_, Core>) -> Result<Vec<TailMessage>> {
    conversations::tail(&core, &root, id).await
}

#[tauri::command]
pub async fn conversation_create(
    root: String,
    title: Option<String>,
    engine: Option<AssistantId>,
    core: State<'_, Core>,
) -> Result<String> {
    conversations::create(&core, &root, title, engine).await
}

#[tauri::command]
pub async fn conversation_launch(root: String, id: String, core: State<'_, Core>) -> Result<LaunchSpec> {
    conversations::launch(&core, &root, id).await
}

#[tauri::command]
pub async fn conversation_rename(root: String, id: String, title: String, core: State<'_, Core>) -> Result<()> {
    conversations::rename(&core, &root, id, title).await
}

#[tauri::command]
pub async fn conversation_hide(root: String, id: String, core: State<'_, Core>) -> Result<()> {
    conversations::hide(&core, &root, id).await
}

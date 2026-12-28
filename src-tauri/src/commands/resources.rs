use ideuh_core::resources::{self, OrphanHold};

#[tauri::command]
pub fn orphan_holds() -> Vec<OrphanHold> {
    resources::orphan_holds()
}

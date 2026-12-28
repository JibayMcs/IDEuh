use tauri::State;

use crate::alerts::{self, AlertKind};
use crate::core::Core;

/// Alerte demandée par l'interface (sessions Claude, tâches).
#[tauri::command]
pub fn desktop_alert(kind: AlertKind, title: String, body: String, core: State<'_, Core>) {
    alerts::alert(&core, kind, &title, &body);
}

//! Alertes de bureau : graphe terminé, erreur, action attendue de l'utilisateur (nœud à
//! valider, tentatives épuisées, Claude qui attend une réponse…). Selon les réglages
//! (`[notifications]`), seulement quand IDEuh n'a pas le focus.

use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::settings::SettingsState;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AlertKind {
    /// Travail terminé (graphe intégré, tour de Claude fini).
    Done,
    /// Échec (vérifications, agent, commande).
    Error,
    /// Une action ou une décision de l'utilisateur est attendue.
    Action,
}

/// L'alerte doit-elle partir, d'après les réglages et le focus de la fenêtre ?
pub fn wanted(settings: &crate::settings::Notifications, kind: AlertKind, focused: bool) -> bool {
    let enabled = match kind {
        AlertKind::Done => settings.on_done,
        AlertKind::Error => settings.on_error,
        AlertKind::Action => settings.on_action,
    };
    settings.desktop && enabled && !(settings.only_unfocused && focused)
}

pub fn alert(app: &AppHandle, kind: AlertKind, title: &str, body: &str) {
    let settings = app.state::<SettingsState>().get().notifications;
    let focused = app
        .get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    if !wanted(&settings, kind, focused) {
        return;
    }
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        eprintln!("[ideuh] alerte de bureau : {e}");
    }
    // La fenêtre est aussi signalée dans la barre des tâches.
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

/// Alerte demandée par l'interface (sessions Claude, tâches).
#[tauri::command]
pub fn desktop_alert(kind: AlertKind, title: String, body: String, app: AppHandle) {
    alert(&app, kind, &title, &body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_settings_and_focus() {
        let mut s = crate::settings::Notifications::default();
        assert!(wanted(&s, AlertKind::Action, false));
        // Fenêtre au premier plan : l'utilisateur voit déjà.
        assert!(!wanted(&s, AlertKind::Action, true));
        s.only_unfocused = false;
        assert!(wanted(&s, AlertKind::Done, true));
        s.on_done = false;
        assert!(!wanted(&s, AlertKind::Done, false));
        s.desktop = false;
        assert!(!wanted(&s, AlertKind::Error, false));
    }
}

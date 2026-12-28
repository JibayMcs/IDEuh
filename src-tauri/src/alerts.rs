//! Alertes de bureau : graphe terminé, erreur, action attendue de l'utilisateur (nœud à
//! valider, tentatives épuisées, Claude qui attend une réponse…). Selon les réglages
//! (`[notifications]`), seulement quand IDEuh n'a pas le focus.

use serde::Deserialize;

use crate::core::AsCore;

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

pub fn alert(app: &impl AsCore, kind: AlertKind, title: &str, body: &str) {
    let core = app.core();
    if !wanted(&core.settings.get().notifications, kind, core.host.is_focused()) {
        return;
    }
    if let Err(e) = core.host.notify(title, body) {
        eprintln!("[ideuh] alerte de bureau : {e}");
    }
    // La fenêtre est aussi signalée dans la barre des tâches.
    core.host.request_attention();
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
    #[test]
    fn an_alert_notifies_and_asks_for_attention() {
        let base = std::env::temp_dir().join("ideuh-alerts");
        let (core, host) = crate::core::testing::core_in(&base);
        alert(&core, AlertKind::Action, "IDEuh", "à valider");
        assert_eq!(host.take_calls(), ["notify IDEuh : à valider", "attention"]);
    }
}

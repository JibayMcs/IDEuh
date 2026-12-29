//! Alertes propres à l'application native. Celles d'un agent qui attend une réponse, d'un tour ou
//! d'un graphe terminé et d'une vérification en échec partent du cœur (`ideuh_core::alerts`) et
//! arrivent par le `Host`. Restent ici le quota proche et le son.

use std::collections::HashSet;
use std::process::{Command, Stdio};

use ideuh_core::alerts::{self, AlertKind};
use ideuh_core::assistants::AssistantId;
use ideuh_core::claude_cli::{Usage, UsageLimit};
use ideuh_core::core::Core;
use ideuh_core::quota::{self, Level};

use crate::i18n::{lang, t_with};

/// Limites de quota déjà signalées : une alerte par limite, réarmée quand elle redescend.
#[derive(Default)]
pub struct QuotaWatch {
    alerted: HashSet<(AssistantId, String)>,
}

impl QuotaWatch {
    /// Signale les limites de `usage` devenues proches. Une alerte que les réglages ou le focus
    /// retiennent reste à faire à la mesure suivante.
    pub fn check(&mut self, core: &Core, id: AssistantId, name: &str, usage: &Usage) {
        let settings = core.settings.get().notifications;
        let wanted = alerts::wanted(&settings, AlertKind::Action, core.host.is_focused());
        for limit in self.due(id, usage, wanted) {
            let title = t_with("native.alerts.quota_title", &[("name", name)]);
            let label = quota::limit_label(&limit.label, lang());
            let percent = limit.percent.to_string();
            let values = [("limit", label.as_str()), ("percent", &percent)];
            let body = t_with("native.alerts.quota_body", &values);
            alerts::alert(core, AlertKind::Action, &title, &body);
        }
    }

    /// Limites à signaler maintenant ; retenues comme signalées si `wanted`.
    fn due<'a>(&mut self, id: AssistantId, usage: &'a Usage, wanted: bool) -> Vec<&'a UsageLimit> {
        let mut due = Vec::new();
        for limit in &usage.limits {
            let key = (id, limit.label.clone());
            if quota::level(limit.percent) != Level::High {
                self.alerted.remove(&key);
            } else if wanted && self.alerted.insert(key) {
                due.push(limit);
            }
        }
        due
    }
}

/// Joue le son d'alerte du système, sans attendre. Sans effet si aucun lecteur n'est installé.
pub fn play_sound() {
    // Un test ne fait pas de bruit.
    if cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        for (program, args) in players() {
            let mut command = Command::new(program);
            command.args(*args).stdin(Stdio::null());
            command.stdout(Stdio::null()).stderr(Stdio::null());
            ideuh_core::process::child_env(&mut command);
            ideuh_core::platform::no_window(&mut command);
            if command.status().is_ok_and(|status| status.success()) {
                return;
            }
        }
    });
}

/// Commandes capables de jouer un son, essayées dans l'ordre.
fn players() -> &'static [(&'static str, &'static [&'static str])] {
    if cfg!(windows) {
        &[(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[System.Media.SystemSounds]::Asterisk.Play(); Start-Sleep -Milliseconds 700",
            ],
        )]
    } else if cfg!(target_os = "macos") {
        &[("afplay", &["/System/Library/Sounds/Ping.aiff"])]
    } else {
        &[
            ("canberra-gtk-play", &["-i", "message-new-instant"]),
            (
                "paplay",
                &["/usr/share/sounds/freedesktop/stereo/message-new-instant.oga"],
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(percent: u32) -> Usage {
        let limit = UsageLimit {
            label: "Current session".into(),
            percent,
            resets: None,
        };
        Usage {
            limits: vec![limit],
            ..Default::default()
        }
    }

    #[test]
    fn a_quota_is_signalled_once_until_it_drops() {
        let mut watch = QuotaWatch::default();
        let mut due = |percent, wanted| {
            watch
                .due(AssistantId::CLAUDE, &usage(percent), wanted)
                .len()
        };
        assert_eq!(due(60, true), 0);
        // Retenue (fenêtre au premier plan) : à refaire.
        assert_eq!(due(90, false), 0);
        assert_eq!(due(90, true), 1);
        assert_eq!(due(95, true), 0);
        assert_eq!(due(10, true), 0);
        assert_eq!(due(85, true), 1);
    }
}

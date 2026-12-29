//! Affichage de la passation dans le panneau des conversations : état annoncé par le cœur
//! (`handoff:changed`), raison d'un blocage, message d'échec et bandeau d'attente. La passation
//! elle-même est menée par `ideuh_core::handoff`.

use std::collections::HashMap;

use gpui::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, SharedString, Styled, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Sizable, h_flex};
use ideuh_core::handoff::{Blocker, FailureReason, HandoffFailure, HandoffStatus};

use super::i18n::{t, t_with};

/// Dernier état annoncé de chaque session.
#[derive(Default)]
pub struct HandoffBoard {
    statuses: HashMap<String, HandoffStatus>,
}

impl HandoffBoard {
    pub fn update(&mut self, status: HandoffStatus) {
        self.statuses.insert(status.session_id.clone(), status);
    }

    pub fn running(&self, id: &str) -> bool {
        self.statuses.get(id).is_some_and(|status| status.running)
    }

    /// Pourquoi la passation de `id` est impossible maintenant ; `None` : elle peut démarrer. Une
    /// session dont rien n'est annoncé n'est pas prête.
    pub fn blocked(&self, id: &str) -> Option<SharedString> {
        let blocker = match self.statuses.get(id) {
            Some(status) => status.blocker?,
            None => Blocker::NotReady,
        };
        Some(t(blocker_key(blocker)))
    }
}

fn blocker_key(blocker: Blocker) -> &'static str {
    match blocker {
        Blocker::TaskSession => "claude.handoff.blocked.taskSession",
        Blocker::NotClaude => "claude.handoff.blocked.notClaude",
        Blocker::NotReady => "claude.handoff.blocked.notReady",
        Blocker::NoPlugin => "claude.handoff.blocked.noPlugin",
        Blocker::Busy => "claude.handoff.blocked.busy",
        Blocker::InProgress => "claude.handoff.blocked.inProgress",
    }
}

/// Texte de l'échec d'une passation.
pub fn failure_message(failure: &HandoffFailure) -> SharedString {
    let key = match failure.reason {
        FailureReason::Timeout => "claude.handoff.timeout",
        FailureReason::Unrecognized => "claude.handoff.unrecognized",
        FailureReason::Lost => "claude.handoff.lost",
        FailureReason::ResumeNotReady => "claude.handoff.resumeNotReady",
        FailureReason::Error => return failure.message.clone().unwrap_or_default().into(),
    };
    t_with(key, &[("min", &failure.minutes.to_string())])
}

/// Bandeau d'une passation en cours, avec son annulation.
pub fn banner(
    id: &str,
    title: SharedString,
    cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    h_flex()
        .gap_2()
        .px_2()
        .py_1()
        .bg(cx.theme().list_active)
        .child(Spinner::new().xsmall())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(t("claude.handoff.running"))
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(title),
                ),
        )
        .child(
            Button::new(SharedString::from(format!("annuler-passation-{id}")))
                .xsmall()
                .ghost()
                .label(t("claude.handoff.cancel"))
                .on_click(cancel),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blockers_are_explained() {
        let mut board = HandoffBoard::default();
        assert_eq!(
            board.blocked("s"),
            Some(t("claude.handoff.blocked.notReady"))
        );
        let mut status = HandoffStatus {
            session_id: "s".into(),
            blocker: Some(Blocker::Busy),
            running: false,
        };
        board.update(status.clone());
        assert_eq!(board.blocked("s"), Some(t("claude.handoff.blocked.busy")));
        status.blocker = None;
        board.update(status);
        assert_eq!(board.blocked("s"), None);
        // Chaque raison a son texte.
        for blocker in [
            Blocker::TaskSession,
            Blocker::NotClaude,
            Blocker::NotReady,
            Blocker::NoPlugin,
            Blocker::Busy,
            Blocker::InProgress,
        ] {
            let key = blocker_key(blocker);
            assert_ne!(t(key), key);
        }
    }

    #[test]
    fn failures_are_told() {
        let mut failure = HandoffFailure {
            reason: FailureReason::Timeout,
            minutes: 7,
            message: None,
        };
        assert!(failure_message(&failure).contains('7'));
        failure.reason = FailureReason::Error;
        failure.message = Some("disque plein".into());
        assert_eq!(failure_message(&failure), "disque plein");
    }
}

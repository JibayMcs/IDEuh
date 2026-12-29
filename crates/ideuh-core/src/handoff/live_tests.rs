//! Déroulement d'une passation dans le cœur : fin, annulation, commande non reconnue, délai figé
//! au départ, plugin absent, attente de la session de reprise.

use std::sync::Arc;

use super::*;
use crate::core::CoreEvent;
use crate::core::testing::{Recorder, core_in};

const ID: &str = "11111111-1111-4111-8111-111111111111";

struct Fixture {
    core: Core,
    ui: Arc<Recorder>,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn hook(core: &Core, event: &str) {
    on_hook(
        core,
        &HookEvent {
            session_id: ID.into(),
            event: event.into(),
            message: None,
            notification_type: None,
        },
    );
}

/// Conversation Claude lancée, au repos, avec le plugin. Son terminal (1) n'existe pas : rien
/// n'est réellement tapé.
fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("ideuh-handoff-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (core, ui) = core_in(&dir);
    launched(&core, &dir, ID, AssistantId::CLAUDE, true);
    opened(&core, ID, 1, false);
    hook(&core, "SessionStart");
    Fixture { core, ui, dir }
}

fn status(core: &Core) -> (Option<Blocker>, bool) {
    let status = update(core, ID, false, |s| s.status(ID));
    (status.blocker, status.running)
}

fn failures(ui: &Recorder) -> Vec<HandoffFailure> {
    ui.take_events()
        .into_iter()
        .filter_map(|e| match e {
            CoreEvent::Project {
                event: ProjectEvent::HandoffFailed(f),
                ..
            } => Some(f),
            _ => None,
        })
        .collect()
}

#[test]
fn running_then_done() {
    let f = fixture();
    assert_eq!(status(&f.core), (None, false));
    assert!(begin(&f.core, ID).is_some());
    assert_eq!(status(&f.core), (Some(Blocker::InProgress), true));
    assert!(begin(&f.core, ID).is_none());
    hook(&f.core, "UserPromptSubmit");
    assert!(status(&f.core).1);
    f.ui.take_events();
    hook(&f.core, "Stop");
    assert_eq!(status(&f.core), (None, false));
    assert!(failures(&f.ui).is_empty());
}

#[test]
fn cancel_stops_waiting_without_failure() {
    let f = fixture();
    let seq = begin(&f.core, ID).unwrap();
    hook(&f.core, "UserPromptSubmit");
    f.ui.take_events();
    cancel(&f.core, ID);
    assert!(!status(&f.core).1);
    assert!(!tick(&f.core, ID, seq, f.core.handoffs.now() + 60_000));
    hook(&f.core, "Stop");
    assert!(failures(&f.ui).is_empty());
}

#[test]
fn no_turn_in_time_is_reported() {
    let f = fixture();
    let before = f.core.handoffs.now();
    let seq = begin(&f.core, ID).unwrap();
    assert!(tick(&f.core, ID, seq, before + 44_999));
    f.ui.take_events();
    assert!(!tick(&f.core, ID, seq, f.core.handoffs.now() + 45_000));
    assert_eq!(failures(&f.ui)[0].reason, FailureReason::Unrecognized);
}

#[test]
fn delay_is_fixed_at_start() {
    let f = fixture();
    let set = |min| {
        let mut settings = f.core.settings.get();
        settings.claude.handoff_timeout_min = min;
        f.core.settings.replace(settings);
    };
    set(2);
    let before = f.core.handoffs.now();
    let seq = begin(&f.core, ID).unwrap();
    hook(&f.core, "UserPromptSubmit");
    set(1);
    assert!(tick(&f.core, ID, seq, before + 90_000));
    f.ui.take_events();
    assert!(!tick(&f.core, ID, seq, f.core.handoffs.now() + 120_000));
    let failure = &failures(&f.ui)[0];
    assert_eq!((failure.reason, failure.minutes), (FailureReason::Timeout, 2));
}

#[test]
fn closed_terminal_loses_the_handoff() {
    let f = fixture();
    begin(&f.core, ID).unwrap();
    f.ui.take_events();
    closed(&f.core, ID, 2);
    assert!(status(&f.core).1);
    closed(&f.core, ID, 1);
    assert_eq!(status(&f.core), (Some(Blocker::NotReady), false));
    assert_eq!(failures(&f.ui)[0].reason, FailureReason::Lost);
}

#[test]
fn without_plugin_nothing_starts() {
    let f = fixture();
    launched(&f.core, &f.dir, ID, AssistantId::CLAUDE, false);
    opened(&f.core, ID, 1, false);
    hook(&f.core, "SessionStart");
    assert_eq!(status(&f.core), (Some(Blocker::NoPlugin), false));
    assert!(begin(&f.core, ID).is_none());
}

#[test]
fn idle_reminder_is_not_a_permission_request() {
    let f = fixture();
    on_hook(
        &f.core,
        &HookEvent {
            session_id: ID.into(),
            event: "Notification".into(),
            message: Some("Claude is waiting for your input".into()),
            notification_type: None,
        },
    );
    assert_eq!(status(&f.core), (None, false));
}

#[test]
fn resume_waits_for_the_session() {
    let f = fixture();
    assert!(wait_ready(&f.core, ID, Duration::ZERO));
    closed(&f.core, ID, 1);
    assert!(!wait_ready(&f.core, ID, Duration::from_millis(1)));
    let core = f.core.clone();
    let session = std::thread::spawn(move || {
        opened(&core, ID, 3, false);
        hook(&core, "SessionStart");
    });
    assert!(wait_ready(&f.core, ID, Duration::from_secs(5)));
    session.join().unwrap();
}

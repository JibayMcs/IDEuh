//! Machine à états de la passation (bouton « Passation » du panneau Claude) : la commande de
//! passation est envoyée, on attend que Claude ait fini son tour, puis une nouvelle
//! conversation reçoit la commande de reprise. Logique pure : les horodatages sont fournis.

use serde::Serialize;

pub const HANDOFF_COMMAND: &str = "/ideuh:handoff";
pub const RESUME_COMMAND: &str = "/ideuh:reprise";

/// Délai (ms) pour qu'un tour démarre après l'envoi ; au-delà, la commande n'est pas reconnue.
/// 45 s : le premier tour d'une session peut démarrer tard (plugin, terminal qui s'ouvre), 20 s
/// donnaient de faux « commande non reconnue ».
pub const HANDOFF_START_MS: u64 = 45_000;

/// Activité d'une session, d'après ses hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Working,
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Commande envoyée, Claude n'a pas encore commencé son tour.
    Sent,
    /// Claude travaille sur la passation.
    Working,
    /// Passation terminée : la nouvelle conversation peut s'ouvrir.
    Done,
    Cancelled,
    Timeout,
    /// Aucun tour n'a démarré après l'envoi : la session ne reconnaît pas la commande.
    Unrecognized,
    /// La session s'est arrêtée avant la fin.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffState {
    pub phase: Phase,
    /// Horodatage (ms) de l'envoi de la commande.
    pub started_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Nouvel état d'activité de la session (`None` : session terminée).
    Activity(Option<Activity>),
    /// Heure courante (ms).
    Tick(u64),
    Cancel,
}

impl HandoffState {
    pub fn start(now: u64) -> Self {
        Self {
            phase: Phase::Sent,
            started_at: now,
        }
    }

    /// En cours : on attend encore (ni terminée, ni annulée, ni en échec). Annuler une passation
    /// en cours interrompt aussi le tour de Claude.
    pub fn pending(self) -> bool {
        matches!(self.phase, Phase::Sent | Phase::Working)
    }

    /// Transition. La fin est le retour au repos après avoir vu le travail : l'activité est encore
    /// au repos juste après l'envoi, ce n'est pas la fin. L'attente (demande de permission) garde
    /// la passation ouverte. Sans tour démarré dans les [`HANDOFF_START_MS`] suivant l'envoi, la
    /// commande n'a pas été reconnue.
    pub fn step(self, event: Event, timeout_ms: u64) -> Self {
        if !self.pending() {
            return self;
        }
        let to = |phase| Self { phase, ..self };
        match event {
            Event::Cancel => to(Phase::Cancelled),
            Event::Tick(now) => {
                let elapsed = now.saturating_sub(self.started_at);
                if elapsed >= timeout_ms {
                    to(Phase::Timeout)
                } else if self.phase == Phase::Sent && elapsed >= HANDOFF_START_MS {
                    to(Phase::Unrecognized)
                } else {
                    self
                }
            }
            Event::Activity(None) => to(Phase::Lost),
            Event::Activity(Some(Activity::Working)) => to(Phase::Working),
            Event::Activity(Some(Activity::Idle)) if self.phase == Phase::Working => to(Phase::Done),
            Event::Activity(Some(_)) => self,
        }
    }
}

/// Raison pour laquelle la passation est impossible maintenant (clé de traduction côté interface).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Blocker {
    TaskSession,
    NotClaude,
    NotReady,
    NoPlugin,
    Busy,
    InProgress,
}

/// Ce qui décide si une passation peut démarrer.
#[derive(Debug, Clone, Copy)]
pub struct Conditions {
    /// Session d'une tâche parallèle : le plugin n'y est pas passé, la passation n'a pas de sens.
    pub task: bool,
    /// Conversation d'un autre assistant que Claude.
    pub other_engine: bool,
    pub in_progress: bool,
    /// Plugin d'IDEuh chargé au lancement (`Some(false)` : relancer la session).
    pub plugin: Option<bool>,
    /// `None` : session pas prête (pas lancée, ou ses hooks ne sont pas encore arrivés).
    pub activity: Option<Activity>,
}

pub fn blocker(c: Conditions) -> Option<Blocker> {
    if c.task {
        Some(Blocker::TaskSession)
    } else if c.other_engine {
        Some(Blocker::NotClaude)
    } else if c.in_progress {
        Some(Blocker::InProgress)
    } else if c.activity.is_none() {
        Some(Blocker::NotReady)
    } else if c.plugin == Some(false) {
        Some(Blocker::NoPlugin)
    } else if c.activity != Some(Activity::Idle) {
        Some(Blocker::Busy)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;
    const IDLE: Event = Event::Activity(Some(Activity::Idle));
    const WORKING: Event = Event::Activity(Some(Activity::Working));
    const WAITING: Event = Event::Activity(Some(Activity::Waiting));

    fn run_with(events: &[Event], timeout: u64) -> HandoffState {
        events.iter().fold(HandoffState::start(0), |s, e| s.step(*e, timeout))
    }

    fn run(events: &[Event]) -> Phase {
        run_with(events, 15 * MIN).phase
    }

    #[test]
    fn starts_pending() {
        let s = HandoffState::start(5);
        assert_eq!((s.phase, s.started_at, s.pending()), (Phase::Sent, 5, true));
    }

    #[test]
    fn idle_right_after_sending_is_not_the_end() {
        assert_eq!(run(&[IDLE]), Phase::Sent);
    }

    #[test]
    fn no_turn_in_time_means_unrecognized() {
        assert_eq!(HANDOFF_START_MS, 45_000);
        assert_eq!(run(&[Event::Tick(HANDOFF_START_MS - 1)]), Phase::Sent);
        assert_eq!(run(&[Event::Tick(HANDOFF_START_MS)]), Phase::Unrecognized);
    }

    #[test]
    fn a_late_turn_is_recognized() {
        let late = [Event::Tick(30_000), WORKING, Event::Tick(50_000)];
        assert_eq!(run(&late), Phase::Working);
        assert_eq!(run(&[WORKING, Event::Tick(5 * MIN)]), Phase::Working);
    }

    #[test]
    fn working_then_idle_is_done() {
        assert_eq!(run(&[WORKING]), Phase::Working);
        assert_eq!(run(&[WORKING, IDLE]), Phase::Done);
    }

    #[test]
    fn waiting_keeps_it_open() {
        assert_eq!(run(&[WORKING, WAITING]), Phase::Working);
        assert_eq!(run(&[WORKING, WAITING, WORKING, IDLE]), Phase::Done);
    }

    #[test]
    fn maximum_delay() {
        assert_eq!(run(&[WORKING, Event::Tick(15 * MIN - 1)]), Phase::Working);
        assert_eq!(run(&[WORKING, Event::Tick(15 * MIN)]), Phase::Timeout);
        assert_eq!(
            run_with(&[WORKING, Event::Tick(2 * MIN)], 2 * MIN).phase,
            Phase::Timeout
        );
    }

    #[test]
    fn cancel_lost_and_final_states() {
        assert_eq!(run(&[Event::Cancel]), Phase::Cancelled);
        assert_eq!(run(&[Event::Activity(None)]), Phase::Lost);
        assert_eq!(run(&[Event::Cancel, WORKING, IDLE]), Phase::Cancelled);
        assert_eq!(run(&[WORKING, IDLE, Event::Cancel]), Phase::Done);
        assert!(!run_with(&[Event::Cancel], MIN).pending());
    }

    #[test]
    fn blockers() {
        let ok = Conditions {
            task: false,
            other_engine: false,
            in_progress: false,
            plugin: Some(true),
            activity: Some(Activity::Idle),
        };
        assert_eq!(blocker(ok), None);
        assert_eq!(
            blocker(Conditions {
                plugin: Some(false),
                ..ok
            }),
            Some(Blocker::NoPlugin)
        );
        assert_eq!(
            blocker(Conditions {
                other_engine: true,
                ..ok
            }),
            Some(Blocker::NotClaude)
        );
        // Session de tâche : motif dédié, même sans plugin ni passation.
        let task = Conditions {
            task: true,
            plugin: Some(false),
            in_progress: true,
            ..ok
        };
        assert_eq!(blocker(task), Some(Blocker::TaskSession));
        assert_eq!(blocker(Conditions { activity: None, ..ok }), Some(Blocker::NotReady));
        let busy = Conditions {
            activity: Some(Activity::Working),
            ..ok
        };
        assert_eq!(blocker(busy), Some(Blocker::Busy));
        assert_eq!(
            blocker(Conditions {
                in_progress: true,
                ..ok
            }),
            Some(Blocker::InProgress)
        );
    }
}

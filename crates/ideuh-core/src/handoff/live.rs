//! Passations en cours : état de chaque session de terminal (hooks, plugin, assistant), envoi
//! des commandes, attente, expiration et ouverture de la conversation de reprise. L'interface
//! n'affiche que ce que ce module annonce (`handoff:changed`, `handoff:resume`,
//! `handoff:failed`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::machine::{
    Activity, Blocker, Conditions, Event, HANDOFF_COMMAND, HandoffState, Phase, RESUME_COMMAND, blocker,
};
use crate::assistants::AssistantId;
use crate::core::{Core, ProjectEvent, executor};
use crate::error::{Result, blocking};
use crate::guard;
use crate::hooks::HookEvent;
use crate::settings::{HANDOFF_TIMEOUT_MAX, HANDOFF_TIMEOUT_MIN};

/// Variable d'environnement d'une session de conversation : rattache le terminal à sa session.
pub const CONVERSATION_VAR: &str = "IDEUH_CONVERSATION";

/// Attente bornée de la session de reprise avant d'abandonner l'envoi.
const RESUME_READY: Duration = Duration::from_secs(30);
const RESUME_POLL: Duration = Duration::from_millis(200);
const TICK: Duration = Duration::from_secs(1);

/// Ce que l'interface affiche d'une session.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffStatus {
    pub session_id: String,
    /// Raison pour laquelle la passation est indisponible ; absente : possible.
    pub blocker: Option<Blocker>,
    /// Une passation est en cours (bandeau et bouton d'annulation).
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureReason {
    Timeout,
    Unrecognized,
    Lost,
    ResumeNotReady,
    /// La conversation de reprise n'a pas pu être créée.
    Error,
}

/// Échec d'une passation, à signaler.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffFailure {
    pub reason: FailureReason,
    /// Délai accordé à cette passation (minutes).
    pub minutes: u32,
    /// Texte de l'erreur ([`FailureReason::Error`]).
    pub message: Option<String>,
}

struct Run {
    state: HandoffState,
    /// Figés au départ : un changement de réglage pendant l'attente ne les modifie pas.
    minutes: u32,
    seq: u64,
}

impl Run {
    fn timeout_ms(&self) -> u64 {
        u64::from(self.minutes) * 60_000
    }
}

#[derive(Default)]
struct Session {
    /// Projet de la session, connu à son lancement.
    root: Option<PathBuf>,
    task: bool,
    other_engine: bool,
    plugin: Option<bool>,
    pty: Option<u32>,
    activity: Option<Activity>,
    run: Option<Run>,
    /// Dernier état annoncé.
    sent: Option<HandoffStatus>,
}

impl Session {
    fn status(&self, id: &str) -> HandoffStatus {
        HandoffStatus {
            session_id: id.to_string(),
            blocker: blocker(Conditions {
                task: self.task,
                other_engine: self.other_engine,
                in_progress: self.run.is_some(),
                plugin: self.plugin,
                activity: self.activity,
            }),
            running: self.run.is_some(),
        }
    }

    /// Passe l'événement à la passation en cours ; rend celle qui vient de se terminer.
    fn feed(&mut self, event: Event) -> Option<(Run, Phase)> {
        let run = self.run.as_mut()?;
        run.state = run.state.step(event, run.timeout_ms());
        if run.state.pending() {
            return None;
        }
        let run = self.run.take()?;
        let phase = run.state.phase;
        Some((run, phase))
    }

    fn set_activity(&mut self, activity: Option<Activity>) -> Option<(Run, Phase)> {
        if self.activity == activity {
            return None;
        }
        self.activity = activity;
        self.feed(Event::Activity(activity))
    }
}

/// État des passations, dans [`Core`].
#[derive(Clone)]
pub struct Handoffs {
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    seq: Arc<std::sync::atomic::AtomicU64>,
    epoch: Instant,
}

impl Default for Handoffs {
    fn default() -> Self {
        Self {
            sessions: Default::default(),
            seq: Default::default(),
            epoch: Instant::now(),
        }
    }
}

impl Handoffs {
    fn now(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
}

/// Modifie une session puis annonce son état s'il a changé, sous le même verrou pour que les
/// annonces arrivent dans l'ordre. `force` : annoncé même inchangé.
fn update<T>(core: &Core, id: &str, force: bool, f: impl FnOnce(&mut Session) -> T) -> T {
    let mut sessions = core.handoffs.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let session = sessions.entry(id.to_string()).or_default();
    let out = f(session);
    if let Some(root) = session.root.clone() {
        let status = session.status(id);
        if force || session.sent.as_ref() != Some(&status) {
            session.sent = Some(status.clone());
            crate::tabs::emit_project(core, &root, ProjectEvent::HandoffChanged(status));
        }
    }
    out
}

fn fail(core: &Core, root: &Path, reason: FailureReason, minutes: u32, message: Option<String>) {
    let failure = HandoffFailure {
        reason,
        minutes,
        message,
    };
    crate::tabs::emit_project(core, root, ProjectEvent::HandoffFailed(failure));
}

/// Suite d'une passation terminée, hors du fil qui l'a constaté.
fn finish(core: &Core, id: &str, finished: Option<(Run, Phase)>) {
    let Some((run, phase)) = finished else {
        return;
    };
    let root = update(core, id, false, |s| s.root.clone());
    let Some(root) = root else {
        return;
    };
    let reason = match phase {
        Phase::Done => {
            let core = core.clone();
            executor::spawn_blocking(move || resume(&core, &root, run.minutes));
            return;
        }
        Phase::Timeout => FailureReason::Timeout,
        Phase::Unrecognized => FailureReason::Unrecognized,
        Phase::Lost => FailureReason::Lost,
        Phase::Sent | Phase::Working | Phase::Cancelled => return,
    };
    fail(core, &root, reason, run.minutes, None);
}

/// Ouvre la conversation de reprise et lui envoie la commande, une fois son terminal ouvert et la
/// session démarrée (sinon la commande serait tapée dans le vide).
fn resume(core: &Core, root: &Path, minutes: u32) {
    let id = match crate::conversations::create_in(core, root, None, Some(AssistantId::CLAUDE)) {
        Ok(id) => id,
        Err(e) => return fail(core, root, FailureReason::Error, minutes, Some(e.to_string())),
    };
    // L'interface ouvre son onglet : c'est son terminal qui lance la session.
    crate::tabs::emit_project(core, root, ProjectEvent::HandoffResume { session_id: id.clone() });
    if wait_ready(core, &id, RESUME_READY) {
        crate::tasks::submit(core, &id, RESUME_COMMAND.into());
    } else {
        fail(core, root, FailureReason::ResumeNotReady, minutes, None);
    }
}

/// Vrai dès que la session est prête ; faux si elle ne l'est pas au bout de `timeout`.
fn wait_ready(core: &Core, id: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let ready = core
            .handoffs
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|s| s.pty.is_some() && s.activity.is_some());
        if ready || Instant::now() >= deadline {
            return ready;
        }
        std::thread::sleep(RESUME_POLL);
    }
}

/// La commande d'une conversation est prête à être lancée : note ce qui décide de la passation.
/// Une session relancée perd son état précédent.
pub(crate) fn launched(core: &Core, root: &Path, id: &str, engine: AssistantId, plugin: bool) {
    let finished = update(core, id, false, |s| {
        s.root = Some(root.to_path_buf());
        s.task = false;
        s.other_engine = engine != AssistantId::CLAUDE;
        s.plugin = Some(plugin);
        s.pty = None;
        s.set_activity(None)
    });
    finish(core, id, finished);
}

/// La session tourne dans le terminal `pty` ; `task` : session d'une tâche parallèle.
pub(crate) fn opened(core: &Core, id: &str, pty: u32, task: bool) {
    // Annoncé même si la passation ne change pas : la session est ouverte.
    let finished = update(core, id, true, |s| {
        s.task |= task;
        s.pty = Some(pty);
        s.set_activity(None)
    });
    finish(core, id, finished);
}

/// Le terminal `pty` de la session est fini. Sans effet si elle a été relancée dans un autre.
pub(crate) fn closed(core: &Core, id: &str, pty: u32) {
    let finished = update(core, id, true, |s| {
        if s.pty != Some(pty) {
            return None;
        }
        s.pty = None;
        s.set_activity(None)
    });
    finish(core, id, finished);
}

/// Activité d'une session après un événement de ses hooks ; `None` : session terminée.
pub(crate) fn activity_after(previous: Option<Activity>, event: &HookEvent) -> Option<Activity> {
    match event.event.as_str() {
        "SessionStart" | "Stop" => Some(Activity::Idle),
        "UserPromptSubmit" | "PreToolUse" => Some(Activity::Working),
        // Rappel d'inactivité : la session est au repos, sans demande de permission.
        "Notification" if crate::tasks::is_idle_reminder(event) => previous.map(|_| Activity::Idle),
        "Notification" => Some(Activity::Waiting),
        "SessionEnd" => None,
        _ => previous,
    }
}

/// Sessions ouvertes dans un terminal d'IDEuh, avec leur activité (`None` : pas encore prête).
pub fn open_sessions(core: &Core) -> HashMap<String, Option<Activity>> {
    let sessions = core.handoffs.sessions.lock().unwrap_or_else(|e| e.into_inner());
    sessions
        .iter()
        .filter(|(_, s)| s.pty.is_some())
        .map(|(id, s)| (id.clone(), s.activity))
        .collect()
}

/// Lit les sessions ouvertes sous leur verrou, et exécute `f` avant de le relâcher : aucune session
/// ne s'ouvre ni ne change d'état pendant `f`. `f` reçoit le test « ouverte dans un terminal de cette
/// instance » et ne doit pas toucher aux sessions (le verrou n'est pas réentrant).
pub fn with_open_sessions<T>(core: &Core, f: impl FnOnce(&dyn Fn(&str) -> bool) -> T) -> T {
    let sessions = core.handoffs.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let is_open = |name: &str| sessions.get(name).is_some_and(|s| s.pty.is_some());
    f(&is_open)
}

/// Tape `text` dans le terminal de la session, sans valider (commande slash à compléter). Faux si
/// elle n'est pas ouverte.
pub fn insert(core: &Core, id: &str, text: &str) -> bool {
    let sessions = core.handoffs.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let pty = sessions.get(id).and_then(|s| s.pty);
    drop(sessions);
    pty.is_some_and(|pty| core.pty.write(pty, text.into()).is_ok())
}

/// Événement d'une session d'agent : son activité, qui fait avancer la passation.
pub(crate) fn on_hook(core: &Core, event: &HookEvent) {
    let id = event.session_id.as_str();
    let known = core
        .handoffs
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .is_some_and(|s| s.pty.is_some());
    if !known {
        return;
    }
    let finished = update(core, id, false, |s| s.set_activity(activity_after(s.activity, event)));
    finish(core, id, finished);
}

/// Note la passation de `id` si rien ne l'empêche ; rend son numéro. La commande reste à envoyer.
fn begin(core: &Core, id: &str) -> Option<u64> {
    let minutes = core
        .settings
        .get()
        .claude
        .handoff_timeout_min
        .clamp(HANDOFF_TIMEOUT_MIN, HANDOFF_TIMEOUT_MAX);
    let seq = core.handoffs.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = core.handoffs.now();
    update(core, id, false, |s| {
        if s.status(id).blocker.is_some() {
            return None;
        }
        s.run = Some(Run {
            state: HandoffState::start(now),
            minutes,
            seq,
        });
        Some(seq)
    })
}

/// Fait avancer l'horloge de la passation `seq` ; faux quand il n'y a plus rien à attendre.
fn tick(core: &Core, id: &str, seq: u64, now: u64) -> bool {
    let (alive, finished) = update(core, id, false, |s| {
        if s.run.as_ref().is_none_or(|r| r.seq != seq) {
            return (false, None);
        }
        let finished = s.feed(Event::Tick(now));
        (finished.is_none(), finished)
    });
    finish(core, id, finished);
    alive
}

/// Lance la passation de la conversation `id` ; la reprise s'ouvre dans une nouvelle
/// conversation. Sans effet si elle est indisponible.
pub fn start(core: &Core, id: &str) {
    let Some(seq) = begin(core, id) else {
        return;
    };
    let (core, id) = (core.clone(), id.to_string());
    executor::spawn_blocking(move || {
        crate::tasks::submit(&core, &id, HANDOFF_COMMAND.into());
        loop {
            std::thread::sleep(TICK);
            if !tick(&core, &id, seq, core.handoffs.now()) {
                break;
            }
        }
    });
}

/// Annule la passation en attente, et interrompt le tour de Claude en cours (Échap).
pub fn cancel(core: &Core, id: &str) {
    let pty = update(core, id, false, |s| {
        s.feed(Event::Cancel)?;
        s.pty
    });
    if let Some(pty) = pty {
        let _ = core.pty.write(pty, "\u{1b}".into());
    }
}

/// Annonce l'état de la session `id` (conversation que l'interface affiche, lancée ou non).
pub async fn refresh(core: &Core, root: &str, id: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || {
        let launched = core
            .handoffs
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .is_some_and(|s| s.plugin.is_some() || s.pty.is_some());
        // Jamais lancée : son assistant et sa nature se lisent dans le projet.
        let found = (!launched).then(|| {
            (
                crate::tasks::is_task_session(&core, &root, &id),
                crate::conversations::engine_of(&root, &id).is_some_and(|e| e != AssistantId::CLAUDE),
            )
        });
        update(&core, &id, true, |s| {
            s.root = Some(root);
            if let Some((task, other_engine)) = found {
                s.task = task;
                s.other_engine = other_engine;
            }
        });
        Ok(())
    })
    .await
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;

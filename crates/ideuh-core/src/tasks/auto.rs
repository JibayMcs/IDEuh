//! Enchaînement automatique après le tour d'un agent, sans interface :
//!
//! ```text
//! fin de tour -> vérification -+-> réussie : relecture -+-> approuvée : prête pour la file
//!                              |                        +-> à corriger : rapport à l'agent
//!                              +-> en échec : rapport à l'agent (tentatives limitées),
//!                                  puis décision de l'utilisateur
//! ```
//!
//! Un seul pilote : ce module décide, l'interface affiche les étapes ([`ProjectEvent::TasksStep`])
//! et demande les actions manuelles, qui passent par les mêmes fonctions. La mise en file
//! d'intégration reste demandée par l'utilisateur ([`crate::integration::task_enqueue`]). Les tâches
//! d'un graphe sont vérifiées et réparées par l'ordonnanceur (`scheduler/`) : ignorées ici.
//!
//! Tout part des hooks des sessions ([`on_hook`], appelé par [`crate::hooks::announce`]). Les
//! rapports sont tapés dans le terminal de la session, rattaché à elle par [`SESSION_VAR`] ; ils
//! attendent qu'elle soit prête si elle n'est pas (encore) ouverte.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde::Serialize;

use super::*;
use crate::alerts::{AlertKind, alert};
use crate::core::{Core, ProjectEvent, executor};
use crate::error::{Result, blocking};
use crate::guard;
use crate::hooks::HookEvent;
use crate::reviewer::{self, ReviewOptions, Severity};
use crate::settings::{Language, ReviewMode};

/// Variable d'environnement d'une session de tâche : son identifiant. Le terminal lancé avec elle
/// (pty.rs) reçoit les messages destinés à la session.
pub const SESSION_VAR: &str = "IDEUH_TASK_SESSION";

/// Gate affichée tant qu'aucune n'a démarré.
const STARTING: &str = "…";
/// Message d'une vérification ou d'une relecture annulée par l'utilisateur : rien à signaler.
const CANCELLED: &str = "annulé";
/// La session vient de démarrer : son interface finit de s'afficher avant qu'on y tape.
const SETTLE: Duration = Duration::from_millis(400);
/// Entrée part un peu après le texte, sinon Claude la prendrait pour une partie d'un collage.
const ENTER_DELAY: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------------------
// Étapes annoncées à l'interface
// ---------------------------------------------------------------------------

/// Étape franchie par une tâche.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "step", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Step {
    /// Vérification réussie (`count` gates).
    Verified {
        count: usize,
    },
    /// Vérification en échec, sans réparation demandée.
    VerifyFailed {
        gates: Vec<String>,
    },
    /// Vérification en échec, rapport transmis à l'agent.
    RepairSent {
        gates: Vec<String>,
        attempt: u32,
        max: u32,
    },
    /// Tentatives épuisées, ou panne que l'agent ne peut pas corriger : à l'utilisateur de décider.
    NeedsHuman {
        max: u32,
    },
    ReviewStarted,
    /// Relecture sortie, quel que soit son résultat.
    ReviewEnded,
    /// Relecture sans point à corriger (`count` remarques).
    Approved {
        count: usize,
    },
    /// Points à corriger, rapport transmis à l'agent.
    ReviewRepairSent {
        count: usize,
    },
    /// Points à corriger, sans réparation demandée.
    ReviewChanges {
        count: usize,
    },
    /// Étape automatique impossible.
    Failed {
        message: String,
    },
}

/// Étape d'une tâche, telle qu'annoncée à l'interface.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStep {
    pub task_id: String,
    pub title: String,
    #[serde(flatten)]
    pub step: Step,
}

/// Tâche menée par une étape : son projet, son identifiant, son titre et sa session.
struct Target {
    core: Core,
    root: PathBuf,
    id: String,
    title: String,
    session: String,
}

impl Target {
    fn find(core: &Core, root: &Path, id: &str) -> Result<Self> {
        let row = find(&open_db(root)?, id)?;
        Ok(Self {
            core: core.clone(),
            root: root.to_path_buf(),
            id: row.id,
            title: row.title,
            session: row.session_id,
        })
    }

    fn emit(&self, event: ProjectEvent) {
        crate::tabs::emit_project(&self.core, &self.root, event);
    }

    fn step(&self, step: Step) {
        self.emit(ProjectEvent::TasksStep(TaskStep {
            task_id: self.id.clone(),
            title: self.title.clone(),
            step,
        }));
    }

    fn gate(&self, gate: Option<&str>) {
        self.emit(ProjectEvent::TasksGate {
            task_id: self.id.clone(),
            gate: gate.map(String::from),
        });
    }

    /// Erreur d'une étape que personne n'attend ; une annulation ne se signale pas.
    fn failed(&self, e: &crate::error::Error) {
        let message = e.to_string();
        if message != CANCELLED {
            self.step(Step::Failed { message });
        }
    }
}

// ---------------------------------------------------------------------------
// État
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Phase {
    Verify,
    Review,
}

/// Session d'une tâche dans un terminal d'IDEuh.
#[derive(Default)]
struct Live {
    /// Terminal où elle tourne.
    pty: Option<u32>,
    /// Elle a annoncé son démarrage : elle peut recevoir du texte.
    ready: bool,
    /// Messages à transmettre dès qu'elle sera prête.
    pending: Vec<String>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Live>,
    /// Sessions en plein tour : leur fin de tour se signale (pas celle d'une session au repos).
    working: HashSet<String>,
    /// Étapes en cours, par tâche : jamais deux fois la même en même temps.
    busy: HashSet<(Phase, String)>,
}

/// État de l'enchaînement, dans [`Core`].
#[derive(Default, Clone)]
pub struct AutoState {
    state: Arc<Mutex<State>>,
    /// Tenu pendant la frappe d'un message : deux messages ne se mélangent pas.
    typing: Arc<Mutex<()>>,
}

impl AutoState {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// La session tourne dans le terminal `pty` (elle n'est pas encore prête).
    pub(crate) fn opened(&self, session: &str, pty: u32) {
        let mut state = self.lock();
        let live = state.sessions.entry(session.to_string()).or_default();
        live.pty = Some(pty);
        live.ready = false;
    }

    /// Le terminal `pty` de la session est fini. Sans effet si elle a été relancée dans un autre.
    pub(crate) fn closed(&self, session: &str, pty: u32) {
        let mut state = self.lock();
        let Some(live) = state.sessions.get_mut(session).filter(|l| l.pty == Some(pty)) else {
            return;
        };
        live.pty = None;
        live.ready = false;
        if live.pending.is_empty() {
            state.sessions.remove(session);
        }
        state.working.remove(session);
    }

    /// Réserve une étape ; `None` si elle est déjà en cours pour cette tâche.
    fn begin<'a>(&self, phase: Phase, target: &'a Target) -> Option<Busy<'a>> {
        if !self.lock().busy.insert((phase, target.id.clone())) {
            return None;
        }
        match phase {
            Phase::Verify => target.gate(Some(STARTING)),
            Phase::Review => target.step(Step::ReviewStarted),
        }
        Some(Busy { phase, target })
    }
}

/// Étape en cours ; rendue et annoncée finie à la sortie (même sur erreur ou panique).
struct Busy<'a> {
    phase: Phase,
    target: &'a Target,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let key = (self.phase, self.target.id.clone());
        self.target.core.auto.lock().busy.remove(&key);
        match self.phase {
            Phase::Verify => self.target.gate(None),
            Phase::Review => self.target.step(Step::ReviewEnded),
        }
        // L'état de la tâche a changé (résultat, tentatives) : liste à relire.
        self.target.emit(ProjectEvent::TasksQueue);
    }
}

// ---------------------------------------------------------------------------
// Messages à l'agent
// ---------------------------------------------------------------------------

/// Transmet un message à une session et le valide ; il attend si elle n'est pas prête. Bloque le
/// temps de la frappe.
pub(crate) fn submit(core: &Core, session: &str, text: String) {
    let pty = {
        let mut state = core.auto.lock();
        let live = state.sessions.entry(session.to_string()).or_default();
        match live.pty.filter(|_| live.ready) {
            Some(pty) => pty,
            None => return live.pending.push(text),
        }
    };
    let _typing = core.auto.typing.lock().unwrap_or_else(|e| e.into_inner());
    // Un saut de ligne validerait avant la fin.
    let line = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if core.pty.write(pty, line).is_err() {
        // Terminal fermé entre-temps : le message attend la prochaine ouverture.
        let mut state = core.auto.lock();
        state
            .sessions
            .entry(session.to_string())
            .or_default()
            .pending
            .push(text);
        return;
    }
    std::thread::sleep(ENTER_DELAY);
    let _ = core.pty.write(pty, "\r".into());
}

/// Compose un message pour l'agent d'une tâche et le transmet à sa session.
async fn send(core: &Core, root: &str, id: &str, message: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let (core, id) = (core.clone(), id.to_string());
    blocking(move || {
        let target = Target::find(&core, &root, &id)?;
        submit(&core, &target.session, message);
        Ok(())
    })
    .await
}

/// Transmet à l'agent le rapport de la dernière vérification en échec (à la demande).
pub async fn task_request_repair(core: &Core, root: &str, id: String) -> Result<()> {
    let message = task_repair_message(core, root, id.clone()).await?;
    send(core, root, &id, message).await
}

/// Transmet à l'agent la dernière relecture (à la demande).
pub async fn task_send_review(core: &Core, root: &str, id: String) -> Result<()> {
    let message = reviewer::task_review_message(core, root, id.clone()).await?;
    send(core, root, &id, message).await
}

/// Conflit ou échec dans la file : demande à l'agent d'intégrer le run dans sa branche.
pub async fn task_ask_integration(core: &Core, root: &str, id: String) -> Result<()> {
    let message = crate::integration::run_item_message(core, root, id.clone()).await?;
    send(core, root, &id, message).await
}

// ---------------------------------------------------------------------------
// Vérification et relecture
// ---------------------------------------------------------------------------

/// Vérifie une tâche et en tire la suite : rapport à l'agent, ou main à l'utilisateur. Vrai si
/// elle est vérifiée (à l'instant, ou déjà dans cet état) ; faux aussi si une vérification lancée
/// d'ici tourne déjà.
fn verify_step(target: &Target, opts: &VerifyOptions) -> Result<bool> {
    let core = &target.core;
    let Some(busy) = core.auto.begin(Phase::Verify, target) else {
        return Ok(false);
    };
    let cfg = core.settings.get().tasks;
    let out = verify(&target.root, &target.id, opts, &cfg, |g| target.gate(Some(g)))?;
    // Étape finie avant de réveiller l'agent : sa prochaine fin de tour doit pouvoir en lancer une.
    drop(busy);
    if out.skipped {
        return Ok(out.passed);
    }
    let gates = || {
        let failed = out.results.iter().filter(|r| !r.passed);
        failed.map(|r| r.name.clone()).collect()
    };
    let max = out.max_attempts;
    if out.passed {
        target.step(Step::Verified {
            count: out.results.len(),
        });
    } else if let Some(report) = out.repair {
        submit(core, &target.session, report);
        target.step(Step::RepairSent {
            gates: gates(),
            attempt: out.attempts,
            max,
        });
    } else if out.needs_human {
        target.step(Step::NeedsHuman { max });
        let texts = Texts::of(core);
        alert(
            core,
            AlertKind::Error,
            texts.task_blocked(),
            &texts.needs_human(&target.title, max),
        );
    } else {
        let failed: Vec<String> = gates();
        let texts = Texts::of(core);
        alert(
            core,
            AlertKind::Error,
            texts.checks_failed(),
            &texts.failed_gates(&target.title, &failed),
        );
        target.step(Step::VerifyFailed { gates: failed });
    }
    Ok(out.passed)
}

/// Fait relire une tâche et en tire la suite. Sans effet si une relecture tourne déjà.
fn review_step(target: &Target, opts: &ReviewOptions) -> Result<()> {
    let core = &target.core;
    let Some(busy) = core.auto.begin(Phase::Review, target) else {
        return Ok(());
    };
    let settings = core.settings.get();
    let out = reviewer::review(&target.root, &target.id, opts, &settings)?;
    drop(busy);
    let Some(review) = out.review.filter(|_| !out.skipped) else {
        return Ok(());
    };
    let count = review.count(Severity::Blocker) + review.count(Severity::Major);
    if out.approved {
        target.step(Step::Approved {
            count: review.findings.len(),
        });
    } else if let Some(report) = out.repair {
        submit(core, &target.session, report);
        target.step(Step::ReviewRepairSent { count });
    } else if out.needs_human {
        target.step(Step::NeedsHuman {
            max: settings.tasks.max_attempts,
        });
    } else {
        target.step(Step::ReviewChanges { count });
    }
    Ok(())
}

/// Après une vérification réussie : relecture automatique, selon les réglages.
fn auto_review(target: &Target) {
    let cfg = task_settings(&target.core);
    let blocking = cfg.review == ReviewMode::Blocking;
    if !blocking && cfg.review != ReviewMode::Advisory {
        return;
    }
    let opts = ReviewOptions {
        auto: true,
        repair: blocking && cfg.auto_repair,
    };
    if let Err(e) = review_step(target, &opts) {
        target.failed(&e);
    }
}

fn task_settings(core: &Core) -> crate::settings::Tasks {
    core.settings.get().tasks
}

/// Vérification demandée par l'utilisateur. Rend la main à la fin de la vérification ; la
/// relecture automatique suit en arrière-plan. Le résultat est annoncé ([`Step`]).
pub async fn task_verify(core: &Core, root: &str, id: String, options: VerifyOptions) -> Result<()> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || {
        let target = Target::find(&core, &root, &id)?;
        if verify_step(&target, &options)? {
            executor::spawn_blocking(move || auto_review(&target));
        }
        Ok(())
    })
    .await
}

/// Relecture demandée par l'utilisateur. Le résultat est annoncé ([`Step`]).
pub async fn task_review(core: &Core, root: &str, id: String, options: ReviewOptions) -> Result<()> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    blocking(move || review_step(&Target::find(&core, &root, &id)?, &options)).await
}

// ---------------------------------------------------------------------------
// Événements des sessions
// ---------------------------------------------------------------------------

/// Rappel envoyé par Claude Code une minute après la fin d'un tour (« Claude is waiting for your
/// input ») : la session est au repos, ce n'est pas une demande de permission.
pub(crate) fn is_idle_reminder(event: &HookEvent) -> bool {
    event.notification_type.as_deref() == Some("idle_prompt")
        || event
            .message
            .as_deref()
            .is_some_and(|m| m.to_lowercase().contains("waiting for your input"))
}

/// Suite à donner à un événement de session, hors du fil qui le reçoit.
#[derive(Debug, PartialEq)]
enum Reaction {
    /// Session prête : lui transmettre ces messages.
    Deliver(Vec<String>),
    /// Elle attend une réponse de l'utilisateur.
    Waiting(String),
    /// Son tour est fini ; `worked` : elle travaillait.
    TurnEnded { worked: bool },
}

impl AutoState {
    /// Note un événement de session et rend ce qu'il déclenche.
    fn record(&self, event: &HookEvent) -> Vec<Reaction> {
        let session = event.session_id.as_str();
        let mut state = self.lock();
        let mut out = Vec::new();
        match event.event.as_str() {
            "SessionStart" => {}
            "UserPromptSubmit" | "PreToolUse" => {
                state.working.insert(session.to_string());
            }
            "Notification" if is_idle_reminder(event) => return out,
            "Notification" => out.push(Reaction::Waiting(event.message.clone().unwrap_or_default())),
            "Stop" => {
                let worked = state.working.remove(session);
                out.push(Reaction::TurnEnded { worked });
            }
            "SessionEnd" => {
                state.working.remove(session);
                if let Some(live) = state.sessions.get_mut(session) {
                    live.ready = false;
                }
                return out;
            }
            _ => return out,
        }
        // Seule une session d'un terminal d'IDEuh peut recevoir du texte (pas un agent de graphe).
        if let Some(live) = state.sessions.get_mut(session).filter(|l| l.pty.is_some()) {
            live.ready = true;
            if !live.pending.is_empty() {
                out.push(Reaction::Deliver(std::mem::take(&mut live.pending)));
            }
        }
        out
    }
}

/// Événement d'une session d'agent (hooks de Claude, journal de Codex). Ne bloque pas : la suite
/// se déroule en arrière-plan.
pub(crate) fn on_hook(core: &Core, event: &HookEvent) {
    for reaction in core.auto.record(event) {
        let (core, session) = (core.clone(), event.session_id.clone());
        executor::spawn_blocking(move || react(&core, &session, reaction));
    }
}

fn react(core: &Core, session: &str, reaction: Reaction) {
    match reaction {
        Reaction::Deliver(messages) => {
            std::thread::sleep(SETTLE);
            for message in messages {
                submit(core, session, message);
            }
        }
        Reaction::Waiting(message) => {
            let task = task_of(core, session);
            if let Some(title) = alert_title(core, session, task.as_ref()) {
                alert(core, AlertKind::Action, &Texts::of(core).waiting(&title), &message);
            }
        }
        Reaction::TurnEnded { worked } => turn_ended(core, session, worked),
    }
}

/// Fin d'un tour : alerte de bureau, puis vérification (et relecture) de la tâche.
fn turn_ended(core: &Core, session: &str, worked: bool) {
    let task = task_of(core, session);
    if worked && let Some(title) = alert_title(core, session, task.as_ref()) {
        let texts = Texts::of(core);
        alert(core, AlertKind::Done, &texts.done(&title), texts.done_body());
    }
    let cfg = task_settings(core);
    let Some(task) = task.filter(|t| t.exists && !t.in_graph && cfg.auto_verify) else {
        return;
    };
    let opts = VerifyOptions {
        auto: true,
        repair: cfg.auto_repair,
    };
    match verify_step(&task.target, &opts) {
        Ok(true) => auto_review(&task.target),
        Ok(false) => {}
        Err(e) => task.target.failed(&e),
    }
}

/// Tâche d'une session.
struct SessionTask {
    target: Target,
    /// Son worktree existe toujours.
    exists: bool,
    /// Pilotée par l'orchestrateur, qui a ses propres étapes et alertes.
    in_graph: bool,
}

/// Tâche d'une session, parmi les projets ouverts.
fn task_of(core: &Core, session: &str) -> Option<SessionTask> {
    crate::tabs::roots(core).into_iter().find_map(|root| {
        task_in(core, &root, session).unwrap_or_else(|e| {
            eprintln!("[ideuh] tâche de la session {session} : {e}");
            None
        })
    })
}

fn task_in(core: &Core, root: &Path, session: &str) -> Result<Option<SessionTask>> {
    // Pas encore de base (ni de tâche) : rien à créer pour une simple lecture.
    if !root.join(STATE_DIR).join("ideuh.db").exists() {
        return Ok(None);
    }
    let db = open_db(root)?;
    let row = db
        .query_row(
            "SELECT * FROM tasks WHERE session_id = ?1 AND removed_at IS NULL",
            [session],
            read_row,
        )
        .optional()
        .map_err(sql)?;
    let Some(row) = row else { return Ok(None) };
    let in_graph = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM graph_nodes WHERE task_id = ?1)",
            [&row.id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    Ok(Some(SessionTask {
        exists: worktree_path(root, &row.slug).is_dir(),
        in_graph,
        target: Target {
            core: core.clone(),
            root: root.to_path_buf(),
            id: row.id,
            title: row.title,
            session: row.session_id,
        },
    }))
}

/// `session` est celle d'une tâche du projet `root`.
pub(crate) fn is_task_session(core: &Core, root: &Path, session: &str) -> bool {
    matches!(task_in(core, root, session), Ok(Some(_)))
}

/// Titre d'une session interactive pour ses alertes ; `None` : session d'un graphe, ou inconnue
/// des projets ouverts.
fn alert_title(core: &Core, session: &str, task: Option<&SessionTask>) -> Option<String> {
    match task {
        Some(task) => (!task.in_graph).then(|| task.target.title.clone()),
        None => crate::tabs::roots(core)
            .iter()
            .find_map(|root| crate::conversations::title_of(core, root, session)),
    }
}

// ---------------------------------------------------------------------------
// Textes des alertes de bureau
// ---------------------------------------------------------------------------

/// Textes des alertes, dans la langue de l'interface.
#[derive(Clone, Copy)]
struct Texts {
    french: bool,
}

impl Texts {
    fn of(core: &Core) -> Self {
        Self { french: french(core) }
    }

    fn task_blocked(self) -> &'static str {
        if self.french {
            "IDEuh : tâche à reprendre"
        } else {
            "IDEuh: task needs you"
        }
    }

    fn needs_human(self, title: &str, max: u32) -> String {
        if self.french {
            format!("« {title} » : vérifications toujours en échec après {max} tentatives, à vous de décider.")
        } else {
            format!("\"{title}\": checks still failing after {max} attempts, your call.")
        }
    }

    fn checks_failed(self) -> &'static str {
        if self.french {
            "IDEuh : vérification en échec"
        } else {
            "IDEuh: checks failed"
        }
    }

    fn failed_gates(self, title: &str, gates: &[String]) -> String {
        let gates = gates.join(", ");
        if self.french {
            format!("« {title} » : {gates}")
        } else {
            format!("\"{title}\": {gates}")
        }
    }

    fn waiting(self, title: &str) -> String {
        if self.french {
            format!("Claude attend votre réponse : {title}")
        } else {
            format!("Claude is waiting for you: {title}")
        }
    }

    fn done(self, title: &str) -> String {
        if self.french {
            format!("Claude a terminé : {title}")
        } else {
            format!("Claude is done: {title}")
        }
    }

    fn done_body(self) -> &'static str {
        if self.french {
            "Le tour est fini, la session attend la suite."
        } else {
            "The turn is over, the session is waiting for what's next."
        }
    }
}

/// L'interface est-elle en français (sinon en anglais) ?
pub(crate) fn french(core: &Core) -> bool {
    match core.settings.get().appearance.language {
        Language::Fr => true,
        Language::En => false,
        Language::Auto => system_locale().to_lowercase().starts_with("fr"),
    }
}

/// Langue du système (`fr_FR.UTF-8`, `fr-FR`…), vide si elle est inconnue.
#[cfg(not(windows))]
fn system_locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

#[cfg(windows)]
fn system_locale() -> String {
    // LOCALE_NAME_MAX_LENGTH.
    let mut name = [0u16; 85];
    // SAFETY: le tampon vit pendant l'appel et sa taille est celle annoncée.
    let len =
        unsafe { windows_sys::Win32::Globalization::GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    // La longueur compte le zéro final ; 0 en cas d'échec.
    String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod tests;

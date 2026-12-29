//! Questions du cœur à l'utilisateur : confirmation d'une demande de Claude par le MCP (lancer un
//! graphe, fusionner un run, nettoyer le disque), modifications locales à mettre de côté avant une
//! fusion.
//!
//! Le cœur décide de tout : s'il faut demander (le bypass des permissions saute certaines
//! confirmations), jusqu'à quand attendre, et ce que vaut l'absence de réponse. L'interface affiche
//! la question ([`ProjectEvent::McpAsk`]), la referme si elle expire
//! ([`ProjectEvent::McpExpired`]) et rend le choix de l'utilisateur ([`reply`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::{Core, ProjectEvent};
use crate::alerts::{AlertKind, alert};
use crate::assistants::AssistantId;
use crate::error::{Error, Result};
use crate::tasks::Autonomy;

/// Délai de réponse de l'utilisateur, toutes les questions d'une même demande comprises.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Ce qui est demandé, avec de quoi l'expliquer à l'utilisateur.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Question {
    /// Claude veut lancer un graphe.
    Run {
        graph_id: i64,
        title: String,
        nodes: usize,
        parallelism: u32,
        agent_model: String,
        autonomy: Autonomy,
        executor: AssistantId,
    },
    /// Claude veut fusionner un run dans la branche de l'utilisateur.
    Merge {
        cleanup: bool,
        repo: String,
        branch: String,
        target: String,
    },
    /// Claude veut nettoyer le disque.
    Cleanup {
        project: String,
        count: usize,
        size: String,
        items: Vec<String>,
    },
    /// Fichiers modifiés localement que le run modifie aussi : les mettre de côté pour fusionner ?
    LocalChanges { files: Vec<String> },
}

impl Question {
    /// Confirmation sautée quand le bypass des permissions est actif. Sans joker : une question
    /// ajoutée oblige à se prononcer.
    fn skipped_in_bypass(&self) -> bool {
        match self {
            Self::Run { .. } | Self::Merge { .. } | Self::Cleanup { .. } => true,
            // Toucher au travail de l'utilisateur se demande toujours.
            Self::LocalChanges { .. } => false,
        }
    }

    /// Alerte de bureau d'une demande de Claude ; `None` : suite d'une action déjà sous les yeux
    /// de l'utilisateur.
    fn alert(&self) -> Option<&'static str> {
        match self {
            Self::Run { .. } => Some("Claude veut lancer un graphe"),
            Self::Merge { .. } => Some("Claude veut fusionner le run"),
            Self::Cleanup { .. } => Some("Claude demande à nettoyer le disque"),
            Self::LocalChanges { .. } => None,
        }
    }
}

/// Question posée, telle que l'interface la reçoit. Deux choix : accepter ou refuser.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// À rendre avec la réponse.
    pub id: u64,
    #[serde(flatten)]
    pub question: Question,
    /// Secondes laissées pour répondre.
    pub timeout: u64,
}

/// Réponse à une question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Accepted,
    /// Acceptée sans rien demander (bypass des permissions) : à signaler à l'utilisateur par
    /// [`ProjectEvent::McpAuto`].
    Auto,
    Refused,
}

#[derive(Default)]
struct State {
    last: u64,
    pending: HashMap<u64, mpsc::Sender<bool>>,
}

/// Questions en attente de réponse, dans [`Core`].
#[derive(Clone, Default)]
pub struct Questions(Arc<Mutex<State>>);

impl Questions {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(&self) -> (u64, mpsc::Receiver<bool>) {
        let (tx, rx) = mpsc::channel();
        let mut state = self.lock();
        state.last += 1;
        let id = state.last;
        state.pending.insert(id, tx);
        (id, rx)
    }
}

/// Pose une question sur un projet et attend la réponse, au plus tard à `deadline` : au-delà, c'est
/// une erreur. Bloquant.
pub(crate) fn ask(core: &Core, root: &Path, question: &Question, deadline: Instant) -> Result<Answer> {
    let title = question.alert();
    if title.is_some() {
        // La demande de Claude s'affiche dans l'onglet du projet, mis au premier plan.
        crate::tabs::focus_root(core, root);
    }
    let notify = || {
        if let Some(title) = title {
            alert(core, AlertKind::Action, "IDEuh", title);
        }
    };
    if question.skipped_in_bypass() && core.settings.get().security.bypass_permissions {
        notify();
        return Ok(Answer::Auto);
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let (id, answer) = core.questions.open();
    let ask = Ask {
        id,
        question: question.clone(),
        timeout: left.as_secs(),
    };
    crate::tabs::emit_project(core, root, ProjectEvent::McpAsk(ask));
    notify();
    let accepted = match answer.recv_timeout(left) {
        Ok(accepted) => accepted,
        Err(_) => {
            let unanswered = core.questions.lock().pending.remove(&id).is_some();
            // Déjà retirée : la réponse est arrivée au dernier moment, elle compte.
            match answer.try_recv().ok().filter(|_| !unanswered) {
                Some(accepted) => accepted,
                None => {
                    crate::tabs::emit_project(core, root, ProjectEvent::McpExpired { id });
                    return Err(Error::msg("pas de réponse de l'utilisateur dans IDEuh (15 min)"));
                }
            }
        }
    };
    Ok(if accepted { Answer::Accepted } else { Answer::Refused })
}

/// Test : pose une question comme le cœur, et rend vrai si elle est acceptée. Bloquant.
#[cfg(any(test, feature = "test-support"))]
pub fn test_ask(core: &Core, root: &Path, question: &Question) -> Result<bool> {
    let deadline = Instant::now() + std::time::Duration::from_secs(60);
    Ok(ask(core, root, question, deadline)? != Answer::Refused)
}

/// Réponse de l'utilisateur à la question `id` ; sans effet si elle n'attend plus.
pub fn reply(core: &Core, id: u64, accepted: bool) {
    let mut state = core.questions.lock();
    // Envoyée sous le verrou : une question retirée a toujours sa réponse.
    if let Some(tx) = state.pending.remove(&id) {
        let _ = tx.send(accepted);
    }
}

/// Test : répond à la prochaine question posée, comme l'interface.
#[cfg(test)]
pub(crate) fn answer_next(core: &Core, accepted: bool) -> std::thread::JoinHandle<()> {
    let core = core.clone();
    std::thread::spawn(move || {
        for _ in 0..1000 {
            let id = core.questions.lock().pending.keys().next().copied();
            if let Some(id) = id {
                return reply(&core, id, accepted);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("aucune question posée");
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::CoreEvent;
    use crate::core::testing::{Recorder, core_in, core_with};
    use crate::settings::Settings;

    fn merge() -> Question {
        Question::Merge {
            cleanup: true,
            repo: String::new(),
            branch: "ideuh/run-1".into(),
            target: "main".into(),
        }
    }

    fn local_changes() -> Question {
        Question::LocalChanges {
            files: vec!["a.txt".into()],
        }
    }

    fn base() -> std::path::PathBuf {
        std::env::temp_dir().join("ideuh-questions")
    }

    fn bypass() -> (Core, Arc<Recorder>) {
        let mut settings = Settings::default();
        settings.security.bypass_permissions = true;
        core_with(&base(), settings)
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn events(recorder: &Recorder) -> Vec<ProjectEvent> {
        let events = recorder.take_events().into_iter();
        events
            .filter_map(|e| match e {
                CoreEvent::Project { event, .. } => Some(event),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn accepted_or_refused_by_the_user() {
        let (core, recorder) = core_in(&base());
        for (accepted, expected) in [(true, Answer::Accepted), (false, Answer::Refused)] {
            let user = answer_next(&core, accepted);
            assert_eq!(ask(&core, Path::new("/p"), &merge(), soon()).unwrap(), expected);
            user.join().unwrap();
            let events = events(&recorder);
            let [ProjectEvent::McpAsk(asked)] = &events[..] else {
                panic!("une seule question attendue : {events:?}");
            };
            assert_eq!(asked.question, merge());
            assert!(asked.timeout > 50 && asked.timeout <= 60, "{}", asked.timeout);
            assert_eq!(
                recorder.take_calls(),
                ["notify IDEuh : Claude veut fusionner le run", "attention"]
            );
        }
    }

    #[test]
    fn expires_without_an_answer() {
        let (core, recorder) = core_in(&base());
        let deadline = Instant::now() + Duration::from_millis(30);
        let e = ask(&core, Path::new("/p"), &merge(), deadline).unwrap_err();
        assert!(e.to_string().contains("pas de réponse"), "{e}");
        let events = events(&recorder);
        let [ProjectEvent::McpAsk(asked), ProjectEvent::McpExpired { id }] = &events[..] else {
            panic!("question puis expiration attendues : {events:?}");
        };
        assert_eq!(asked.id, *id);
        // Une réponse tardive n'a plus d'effet, et la question suivante attend la sienne.
        reply(&core, *id, true);
        let user = answer_next(&core, false);
        assert_eq!(ask(&core, Path::new("/p"), &merge(), soon()).unwrap(), Answer::Refused);
        user.join().unwrap();
    }

    #[test]
    fn skipped_in_bypass() {
        let (core, recorder) = bypass();
        let questions = [
            Question::Run {
                graph_id: 3,
                title: "G".into(),
                nodes: 2,
                parallelism: 2,
                agent_model: "sonnet".into(),
                autonomy: Autonomy::Auto,
                executor: AssistantId::CLAUDE,
            },
            merge(),
            Question::Cleanup {
                project: "p".into(),
                count: 1,
                size: "1 Go".into(),
                items: vec![],
            },
        ];
        for question in questions {
            assert_eq!(ask(&core, Path::new("/p"), &question, soon()).unwrap(), Answer::Auto);
            assert!(events(&recorder).is_empty(), "rien à confirmer");
            // L'utilisateur est prévenu quand même.
            assert_eq!(recorder.take_calls().len(), 2);
        }
    }

    #[test]
    fn local_changes_are_always_asked() {
        let (core, recorder) = bypass();
        let user = answer_next(&core, false);
        assert_eq!(
            ask(&core, Path::new("/p"), &local_changes(), soon()).unwrap(),
            Answer::Refused
        );
        user.join().unwrap();
        assert_eq!(events(&recorder).len(), 1);
        assert!(recorder.take_calls().is_empty(), "pas d'alerte de bureau");
    }
}

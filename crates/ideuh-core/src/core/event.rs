//! Événements du cœur vers l'interface. Chacun connaît le nom et la charge utile JSON que
//! l'interface Solid reçoit : c'est un contrat avec `src/`, figé par les tests de ce fichier.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use super::WorkspaceId;
use super::question::{Ask, Question};
use crate::handoff::{HandoffFailure, HandoffStatus};
use crate::hooks::HookEvent;
use crate::index::IndexStatus;
use crate::integration::MergeStep;
use crate::lease::Holder;
use crate::project::FsChanged;
use crate::resources::OrphanHold;
use crate::settings::Settings;
use crate::tabs::TabsInfo;
use crate::tasks::TaskStep;

/// Destinataire des événements : l'interface qui héberge le cœur. `send` ne bloque pas
/// longtemps et s'appelle depuis n'importe quel fil.
pub trait EventSink: Send + Sync {
    fn send(&self, event: CoreEvent);
}

/// À qui s'adresse un événement.
#[derive(Debug, PartialEq)]
pub enum Scope<'a> {
    /// Toute l'application.
    App,
    /// Les vues où ce projet est ouvert (onglets et fenêtres détachées), et elles seules : les
    /// identifiants de graphes, chemins et tâches n'ont de sens que là.
    Project(&'a Path),
    /// Ces vues seulement.
    Workspaces(&'a [WorkspaceId]),
}

/// Mise à jour d'IDEuh disponible.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
    pub notes: String,
    pub date: Option<String>,
}

/// Ce qui change dans une page web native (absent : inchangé).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageChange {
    pub id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub loading: Option<bool>,
}

/// Tout ce que le cœur annonce à l'interface.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    /// Onglets ouverts, fermés, activés ou réordonnés.
    TabsChanged(TabsInfo),
    SettingsChanged(Box<Settings>),
    /// Réglage invalide ou ramené dans ses bornes.
    SettingsError(String),
    /// Activité d'une session Claude (hooks) ou Codex (journal suivi).
    ClaudeHook(HookEvent),
    UpdateAvailable(UpdateInfo),
    /// Ressources d'une vérification orpheline, gardées (`held`) puis rendues.
    GatesOrphan {
        hold: OrphanHold,
        held: bool,
    },
    /// Page web native, pour les vues qui l'affichent.
    WebChanged {
        targets: Vec<WorkspaceId>,
        change: WebPageChange,
    },
    /// Événement propre à un projet.
    Project {
        root: PathBuf,
        event: ProjectEvent,
    },
}

/// Événement propre à un projet (sa racine est dans [`CoreEvent::Project`]).
#[derive(Debug, Clone)]
pub enum ProjectEvent {
    FsChanged(FsChanged),
    ConversationsChanged,
    /// Ce qu'une session permet en matière de passation.
    HandoffChanged(HandoffStatus),
    /// Passation terminée : ouvrir la conversation de reprise, créée par le cœur.
    HandoffResume {
        session_id: String,
    },
    HandoffFailed(HandoffFailure),
    /// Détenteur du bail quand ce n'est pas cette instance.
    LeaseChanged(Option<Holder>),
    /// Raison pour laquelle le bail n'a pas pu être pris.
    LeaseWarning(Option<String>),
    /// Tâches ou file d'intégration à relire.
    TasksQueue,
    /// Vérification en cours d'une tâche (`gate` absente : terminée).
    TasksGate {
        task_id: String,
        gate: Option<String>,
    },
    /// Étape franchie par une tâche (vérification, réparation, relecture).
    TasksStep(TaskStep),
    GraphChanged {
        graph_id: i64,
    },
    /// Médias d'un graphe à relire.
    GraphMedia {
        graph_id: i64,
    },
    GraphActivity {
        graph_id: i64,
        node_id: String,
        text: String,
    },
    /// Point de pause posé, retiré ou atteint sur un nœud (icône de sa carte).
    GraphPauseAfter {
        graph_id: i64,
        node_id: String,
        enabled: bool,
    },
    /// Graphe à ouvrir dans l'éditeur (créé par le MCP).
    GraphOpen {
        graph_id: i64,
    },
    /// L'utilisateur a rendu l'agent d'un nœud : le nœud reprend, sauf `error`.
    GraphTakenBack {
        graph_id: i64,
        node_id: String,
        error: Option<String>,
    },
    /// Étape de la fusion d'un run dans la branche de l'utilisateur.
    RunMerge(MergeStep),
    /// Question à l'utilisateur, à laquelle l'interface répond par `question::reply`.
    McpAsk(Ask),
    /// Question restée sans réponse : à refermer.
    McpExpired {
        id: u64,
    },
    /// Demande de Claude acceptée sans confirmation (bypass des permissions), à signaler.
    McpAuto(Question),
    IndexStatus(IndexStatus),
}

impl CoreEvent {
    /// Nom de l'événement pour l'interface.
    pub fn name(&self) -> &'static str {
        match self {
            Self::TabsChanged(_) => "tabs:changed",
            Self::SettingsChanged(_) => "settings:changed",
            Self::SettingsError(_) => "settings:error",
            Self::ClaudeHook(_) => "claude:hook",
            Self::UpdateAvailable(_) => "update:available",
            Self::GatesOrphan { .. } => "gates:orphan",
            Self::WebChanged { .. } => "web:changed",
            Self::Project { event, .. } => event.name(),
        }
    }

    /// Charge utile JSON de l'événement.
    pub fn payload(&self) -> Value {
        match self {
            Self::TabsChanged(info) => value(info),
            Self::SettingsChanged(settings) => value(settings),
            Self::SettingsError(message) => value(message),
            Self::ClaudeHook(event) => value(event),
            Self::UpdateAvailable(info) => value(info),
            Self::GatesOrphan { hold, held } => {
                json!({ "unit": hold.unit, "resources": hold.resources, "held": held })
            }
            Self::WebChanged { change, .. } => value(change),
            Self::Project { event, .. } => event.payload(),
        }
    }

    pub fn scope(&self) -> Scope<'_> {
        match self {
            Self::Project { root, .. } => Scope::Project(root),
            Self::WebChanged { targets, .. } => Scope::Workspaces(targets),
            _ => Scope::App,
        }
    }
}

impl ProjectEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::FsChanged(_) => "fs:changed",
            Self::ConversationsChanged => "conversations:changed",
            Self::HandoffChanged(_) => "handoff:changed",
            Self::HandoffResume { .. } => "handoff:resume",
            Self::HandoffFailed(_) => "handoff:failed",
            Self::LeaseChanged(_) => "lease:changed",
            Self::LeaseWarning(_) => "lease:warning",
            Self::TasksQueue => "tasks:queue",
            Self::TasksGate { .. } => "tasks:gate",
            Self::TasksStep(_) => "tasks:step",
            Self::GraphChanged { .. } => "graph:changed",
            Self::GraphMedia { .. } => "graph:media",
            Self::GraphActivity { .. } => "graph:activity",
            Self::GraphPauseAfter { .. } => "graph:pauseAfter",
            Self::GraphOpen { .. } => "graph:open",
            Self::GraphTakenBack { .. } => "graph:takenBack",
            Self::RunMerge(_) => "run:merge",
            Self::McpAsk(_) => "mcp:ask",
            Self::McpExpired { .. } => "mcp:expired",
            Self::McpAuto(_) => "mcp:auto",
            Self::IndexStatus(_) => "index:status",
        }
    }

    pub fn payload(&self) -> Value {
        match self {
            Self::FsChanged(change) => value(change),
            Self::ConversationsChanged | Self::TasksQueue => Value::Null,
            Self::HandoffChanged(status) => value(status),
            Self::HandoffResume { session_id } => json!({ "sessionId": session_id }),
            Self::HandoffFailed(failure) => value(failure),
            Self::LeaseChanged(holder) => value(holder),
            Self::LeaseWarning(reason) => value(reason),
            Self::TasksGate { task_id, gate } => json!({ "taskId": task_id, "gate": gate }),
            Self::TasksStep(step) => value(step),
            Self::GraphChanged { graph_id } | Self::GraphMedia { graph_id } | Self::GraphOpen { graph_id } => {
                json!({ "graphId": graph_id })
            }
            Self::GraphActivity {
                graph_id,
                node_id,
                text,
            } => json!({ "graphId": graph_id, "nodeId": node_id, "text": text }),
            Self::GraphPauseAfter {
                graph_id,
                node_id,
                enabled,
            } => json!({ "graphId": graph_id, "nodeId": node_id, "enabled": enabled }),
            Self::GraphTakenBack {
                graph_id,
                node_id,
                error,
            } => json!({ "graphId": graph_id, "nodeId": node_id, "error": error }),
            Self::RunMerge(step) => value(step),
            Self::McpAsk(ask) => value(ask),
            Self::McpExpired { id } => json!({ "id": id }),
            Self::McpAuto(question) => value(question),
            Self::IndexStatus(status) => value(status),
        }
    }
}

/// Nos charges sont des structures simples : leur conversion en JSON n'échoue pas.
fn value(payload: &impl Serialize) -> Value {
    serde_json::to_value(payload).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::Step;

    fn project(event: ProjectEvent) -> CoreEvent {
        CoreEvent::Project {
            root: "/p".into(),
            event,
        }
    }

    fn step(step: Step) -> CoreEvent {
        project(ProjectEvent::TasksStep(TaskStep {
            task_id: "t".into(),
            title: "T".into(),
            step,
        }))
    }

    /// Noms et charges tels que `src/` les écoute (texte comparé : l'ordre des champs compte).
    #[test]
    fn names_and_payloads_are_frozen() {
        let index = IndexStatus {
            disabled: false,
            truncated: false,
            max_files: 9,
            indexing: true,
            done: 1,
            total: 2,
            files: 3,
            symbols: 4,
        };
        let hold = OrphanHold {
            unit: "u".into(),
            resources: "db".into(),
        };
        let web = WebPageChange {
            id: "p1".into(),
            url: Some("https://a.test/".into()),
            title: None,
            loading: Some(true),
        };
        let tabs = TabsInfo {
            tabs: vec![crate::tabs::Tab {
                label: WorkspaceId::tab(1),
                root: Some("/p".into()),
                loaded: true,
            }],
            active: WorkspaceId::tab(1),
            web: vec![],
            active_web: None,
        };
        let hook = HookEvent {
            session_id: "s".into(),
            event: "Stop".into(),
            message: None,
            notification_type: None,
        };
        let update = UpdateInfo {
            version: "2".into(),
            current: "1".into(),
            notes: String::new(),
            date: None,
        };
        let holder = Holder {
            pid: 7,
            app: "IDEuh".into(),
        };
        let fs = FsChanged {
            paths: vec!["/p/a".into()],
            git: true,
            tasks: false,
        };
        let run = Question::Run {
            graph_id: 3,
            title: "G".into(),
            nodes: 2,
            parallelism: 2,
            agent_model: "sonnet".into(),
            autonomy: crate::tasks::Autonomy::Auto,
            executor: crate::assistants::AssistantId::CLAUDE,
        };
        let handoff = HandoffStatus {
            session_id: "s".into(),
            blocker: Some(crate::handoff::Blocker::NotReady),
            running: false,
        };
        let failure = HandoffFailure {
            reason: crate::handoff::FailureReason::ResumeNotReady,
            minutes: 15,
            message: None,
        };
        let cases = [
            (
                project(ProjectEvent::HandoffChanged(handoff)),
                "handoff:changed",
                r#"{"sessionId":"s","blocker":"notReady","running":false}"#,
            ),
            (
                project(ProjectEvent::HandoffResume { session_id: "s".into() }),
                "handoff:resume",
                r#"{"sessionId":"s"}"#,
            ),
            (
                project(ProjectEvent::HandoffFailed(failure)),
                "handoff:failed",
                r#"{"reason":"resumeNotReady","minutes":15,"message":null}"#,
            ),
            (
                CoreEvent::TabsChanged(tabs),
                "tabs:changed",
                r#"{"tabs":[{"label":"tab-1","root":"/p","loaded":true}],"active":"tab-1","web":[],"activeWeb":null}"#,
            ),
            (CoreEvent::SettingsError("e".into()), "settings:error", r#""e""#),
            (
                CoreEvent::ClaudeHook(hook),
                "claude:hook",
                r#"{"sessionId":"s","event":"Stop"}"#,
            ),
            (
                CoreEvent::UpdateAvailable(update),
                "update:available",
                r#"{"version":"2","current":"1","notes":"","date":null}"#,
            ),
            (
                CoreEvent::GatesOrphan { hold, held: true },
                "gates:orphan",
                r#"{"unit":"u","resources":"db","held":true}"#,
            ),
            (
                CoreEvent::WebChanged {
                    targets: vec![],
                    change: web,
                },
                "web:changed",
                r#"{"id":"p1","url":"https://a.test/","title":null,"loading":true}"#,
            ),
            (
                project(ProjectEvent::FsChanged(fs)),
                "fs:changed",
                r#"{"paths":["/p/a"],"git":true,"tasks":false}"#,
            ),
            (
                project(ProjectEvent::ConversationsChanged),
                "conversations:changed",
                "null",
            ),
            (
                project(ProjectEvent::LeaseChanged(Some(holder))),
                "lease:changed",
                r#"{"pid":7,"app":"IDEuh"}"#,
            ),
            (project(ProjectEvent::LeaseChanged(None)), "lease:changed", "null"),
            (project(ProjectEvent::LeaseWarning(None)), "lease:warning", "null"),
            (project(ProjectEvent::TasksQueue), "tasks:queue", "null"),
            (
                project(ProjectEvent::TasksGate {
                    task_id: "t".into(),
                    gate: None,
                }),
                "tasks:gate",
                r#"{"taskId":"t","gate":null}"#,
            ),
            (
                step(Step::RepairSent {
                    gates: vec!["tests".into()],
                    attempt: 1,
                    max: 3,
                }),
                "tasks:step",
                r#"{"taskId":"t","title":"T","step":"repairSent","gates":["tests"],"attempt":1,"max":3}"#,
            ),
            (
                step(Step::ReviewStarted),
                "tasks:step",
                r#"{"taskId":"t","title":"T","step":"reviewStarted"}"#,
            ),
            (
                project(ProjectEvent::GraphChanged { graph_id: 3 }),
                "graph:changed",
                r#"{"graphId":3}"#,
            ),
            (
                project(ProjectEvent::GraphMedia { graph_id: 3 }),
                "graph:media",
                r#"{"graphId":3}"#,
            ),
            (
                project(ProjectEvent::GraphOpen { graph_id: 3 }),
                "graph:open",
                r#"{"graphId":3}"#,
            ),
            (
                project(ProjectEvent::GraphActivity {
                    graph_id: 3,
                    node_id: "n".into(),
                    text: "x".into(),
                }),
                "graph:activity",
                r#"{"graphId":3,"nodeId":"n","text":"x"}"#,
            ),
            (
                project(ProjectEvent::GraphPauseAfter {
                    graph_id: 3,
                    node_id: "n".into(),
                    enabled: true,
                }),
                "graph:pauseAfter",
                r#"{"graphId":3,"nodeId":"n","enabled":true}"#,
            ),
            (
                project(ProjectEvent::GraphTakenBack {
                    graph_id: 3,
                    node_id: "n".into(),
                    error: None,
                }),
                "graph:takenBack",
                r#"{"graphId":3,"nodeId":"n","error":null}"#,
            ),
            (
                project(ProjectEvent::RunMerge(MergeStep::Started {
                    worktree: "/w".into(),
                    tasks: vec!["t".into()],
                })),
                "run:merge",
                r#"{"step":"started","worktree":"/w","tasks":["t"]}"#,
            ),
            (
                project(ProjectEvent::RunMerge(MergeStep::Merged { message: "m".into() })),
                "run:merge",
                r#"{"step":"merged","message":"m"}"#,
            ),
            (
                project(ProjectEvent::RunMerge(MergeStep::Declined)),
                "run:merge",
                r#"{"step":"declined"}"#,
            ),
            (
                project(ProjectEvent::McpAsk(Ask {
                    id: 1,
                    question: run.clone(),
                    timeout: 900,
                })),
                "mcp:ask",
                r#"{"id":1,"kind":"run","graphId":3,"title":"G","nodes":2,"parallelism":2,"agentModel":"sonnet","autonomy":"auto","executor":"claude","timeout":900}"#,
            ),
            (
                project(ProjectEvent::McpAsk(Ask {
                    id: 2,
                    question: Question::LocalChanges {
                        files: vec!["a.txt".into()],
                    },
                    timeout: 900,
                })),
                "mcp:ask",
                r#"{"id":2,"kind":"localChanges","files":["a.txt"],"timeout":900}"#,
            ),
            (
                project(ProjectEvent::McpExpired { id: 1 }),
                "mcp:expired",
                r#"{"id":1}"#,
            ),
            (
                project(ProjectEvent::McpAuto(run)),
                "mcp:auto",
                r#"{"kind":"run","graphId":3,"title":"G","nodes":2,"parallelism":2,"agentModel":"sonnet","autonomy":"auto","executor":"claude"}"#,
            ),
            (
                project(ProjectEvent::IndexStatus(index)),
                "index:status",
                r#"{"disabled":false,"truncated":false,"maxFiles":9,"indexing":true,"done":1,"total":2,"files":3,"symbols":4}"#,
            ),
        ];
        for (event, name, payload) in cases {
            assert_eq!(event.name(), name);
            assert_eq!(event.payload().to_string(), payload, "{name}");
        }
        let settings = CoreEvent::SettingsChanged(Box::default());
        assert_eq!(settings.name(), "settings:changed");
        assert_eq!(
            settings.payload().to_string(),
            serde_json::to_string(&Settings::default()).unwrap()
        );
    }

    #[test]
    fn scope_keeps_project_events_in_their_project() {
        assert_eq!(CoreEvent::SettingsError(String::new()).scope(), Scope::App);
        assert_eq!(
            project(ProjectEvent::TasksQueue).scope(),
            Scope::Project(Path::new("/p"))
        );
        // Une page web ne s'adresse qu'aux vues qui l'affichent.
        let targets = vec![WorkspaceId::tab(1), WorkspaceId::tab(2)];
        let web = CoreEvent::WebChanged {
            targets: targets.clone(),
            change: WebPageChange {
                id: "p1".into(),
                url: None,
                title: Some("Titre".into()),
                loading: None,
            },
        };
        assert_eq!(web.scope(), Scope::Workspaces(&targets));
        assert_eq!(
            web.payload().to_string(),
            r#"{"id":"p1","url":null,"title":"Titre","loading":null}"#
        );
    }
}

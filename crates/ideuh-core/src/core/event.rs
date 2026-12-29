//! Événements du cœur vers l'interface. Chacun connaît le nom et la charge utile JSON que
//! l'interface Solid reçoit : c'est un contrat avec `src/`, figé par les tests de ce fichier.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use super::WorkspaceId;
use crate::hooks::HookEvent;
use crate::index::IndexStatus;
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
    /// Graphe à ouvrir dans l'éditeur (créé par le MCP).
    GraphOpen {
        graph_id: i64,
    },
    /// Question du MCP à l'utilisateur : `id`, `kind` (`run`, `merge`, `cleanup`) et les champs de ce genre.
    McpAsk(Value),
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
            Self::LeaseChanged(_) => "lease:changed",
            Self::LeaseWarning(_) => "lease:warning",
            Self::TasksQueue => "tasks:queue",
            Self::TasksGate { .. } => "tasks:gate",
            Self::TasksStep(_) => "tasks:step",
            Self::GraphChanged { .. } => "graph:changed",
            Self::GraphMedia { .. } => "graph:media",
            Self::GraphActivity { .. } => "graph:activity",
            Self::GraphOpen { .. } => "graph:open",
            Self::McpAsk(_) => "mcp:ask",
            Self::IndexStatus(_) => "index:status",
        }
    }

    pub fn payload(&self) -> Value {
        match self {
            Self::FsChanged(change) => value(change),
            Self::ConversationsChanged | Self::TasksQueue => Value::Null,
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
            Self::McpAsk(question) => question.clone(),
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
        let cases = [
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
                project(ProjectEvent::McpAsk(json!({ "kind": "run", "id": 1 }))),
                "mcp:ask",
                r#"{"kind":"run","id":1}"#,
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

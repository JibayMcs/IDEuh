//! Événements du cœur vers l'interface. Chacun connaît le nom et la charge utile JSON que
//! l'interface reçoit : c'est un contrat, figé par les tests de ce fichier.

use std::path::{Path, PathBuf};

use serde::Serialize;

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
    /// Extinction de la machine annoncée ; `None` : annulée ou remise.
    PowerOff(Option<crate::power::Countdown>),
    /// Ressources d'une vérification orpheline, gardées (`held`) puis rendues.
    GatesOrphan {
        hold: OrphanHold,
        held: bool,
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
            Self::PowerOff(_) => "power:off",
            Self::GatesOrphan { .. } => "gates:orphan",
            Self::Project { event, .. } => event.name(),
        }
    }

    pub fn scope(&self) -> Scope<'_> {
        match self {
            Self::Project { root, .. } => Scope::Project(root),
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(event: ProjectEvent) -> CoreEvent {
        CoreEvent::Project {
            root: "/p".into(),
            event,
        }
    }

    #[test]
    fn scope_keeps_project_events_in_their_project() {
        assert_eq!(CoreEvent::SettingsError(String::new()).scope(), Scope::App);
        assert_eq!(
            project(ProjectEvent::TasksQueue).scope(),
            Scope::Project(Path::new("/p"))
        );
    }
}

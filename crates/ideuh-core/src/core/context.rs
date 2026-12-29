//! Contexte du cœur : ce dont la logique a besoin, sans connaître l'interface.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use super::{AppPaths, CoreEvent, EventSink, Host};
use crate::assistants::AssistantRegistry;
use crate::hooks::HookSocket;
use crate::settings::SettingsState;
use crate::updater::UpdateConfig;

/// Contexte partagé, à cloner librement (un `Arc`). Un par application.
#[derive(Clone)]
pub struct Core(Arc<Shared>);

/// Ce que l'interface fournit pour créer le contexte.
pub struct CoreParts {
    pub paths: AppPaths,
    pub host: Arc<dyn Host>,
    pub events: Arc<dyn EventSink>,
    pub settings: SettingsState,
}

/// Contenu de [`Core`]. Chaque état est un partage (`Clone` sans copie).
pub struct Shared {
    pub paths: AppPaths,
    pub host: Arc<dyn Host>,
    events: Arc<dyn EventSink>,
    pub settings: SettingsState,
    /// Assistants d'IA, par identifiant.
    pub assistants: AssistantRegistry,
    pub tabs: crate::tabs::TabState,
    /// Surveillance des fichiers des projets ouverts.
    pub projects: crate::project::ProjectState,
    pub pty: crate::pty::PtyManager,
    /// Vérification, réparation et relecture automatiques des tâches.
    pub auto: crate::tasks::AutoState,
    /// Passations de conversations.
    pub handoffs: crate::handoff::Handoffs,
    /// Propriétaires des pages web ouvertes.
    pub web_pages: crate::web_page::WebOwners,
    pub lsp: crate::lsp::LspManager,
    pub dap: crate::dap::DapManager,
    /// Dernier refactoring appliqué, annulable.
    pub refactors: crate::refactor::History,
    pub index: crate::index::IndexState,
    /// Installations d'outils en cours.
    pub installing: crate::toolchain::Installing,
    /// Titres des conversations.
    pub titles: crate::conversations::TitleCache,
    /// Jauge de contexte des conversations.
    pub contexts: crate::context::ContextCache,
    /// Questions en attente d'une réponse de l'utilisateur.
    pub questions: super::question::Questions,
    /// Sessions d'agents reprises en main par l'utilisateur.
    pub takeovers: crate::orchestrator::takeover::Takeovers,
    hook_socket: OnceLock<HookSocket>,
    update_config: OnceLock<UpdateConfig>,
}

impl Core {
    pub fn new(parts: CoreParts) -> Self {
        Self(Arc::new(Shared {
            paths: parts.paths,
            host: parts.host,
            events: parts.events,
            settings: parts.settings,
            assistants: AssistantRegistry::shared().clone(),
            tabs: Default::default(),
            projects: Default::default(),
            pty: Default::default(),
            auto: Default::default(),
            handoffs: Default::default(),
            web_pages: Default::default(),
            lsp: Default::default(),
            dap: Default::default(),
            refactors: Default::default(),
            index: Default::default(),
            installing: Default::default(),
            titles: Default::default(),
            contexts: Default::default(),
            questions: Default::default(),
            takeovers: Default::default(),
            hook_socket: OnceLock::new(),
            update_config: OnceLock::new(),
        }))
    }
}

impl Deref for Core {
    type Target = Shared;

    fn deref(&self) -> &Shared {
        &self.0
    }
}

impl Shared {
    /// Annonce un événement à l'interface (propre à un projet : `tabs::emit_project`).
    pub fn emit(&self, event: CoreEvent) {
        self.events.send(event);
    }

    /// Socket des hooks et du MCP ; `None` si l'écoute n'a pas pu démarrer.
    pub fn hook_socket(&self) -> Option<&HookSocket> {
        self.hook_socket.get()
    }

    /// Socket ouvert au démarrage (une seule fois ; les appels suivants sont ignorés).
    pub fn set_hook_socket(&self, socket: HookSocket) {
        let _ = self.hook_socket.set(socket);
    }

    /// Version installée, points d'accès et clé publique ; `None` : pas de mise à jour.
    pub fn update_config(&self) -> Option<&UpdateConfig> {
        self.update_config.get()
    }

    /// Fournie au démarrage par l'interface (une seule fois ; les appels suivants sont ignorés).
    pub fn set_update_config(&self, config: UpdateConfig) {
        let _ = self.update_config.set(config);
    }
}

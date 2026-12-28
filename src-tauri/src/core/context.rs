//! Contexte du cœur : ce dont la logique a besoin, sans connaître l'interface.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use super::{AppPaths, CoreEvent, EventSink, Host};
use crate::hooks::HookSocket;
use crate::settings::SettingsState;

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

/// Contenu de [`Core`]. Chaque état est un partage (`Clone` sans copie) : les modules pas encore
/// migrés le reçoivent aussi par `State<...>` de Tauri, et voient le même.
pub struct Shared {
    pub paths: AppPaths,
    pub host: Arc<dyn Host>,
    events: Arc<dyn EventSink>,
    pub settings: SettingsState,
    pub tabs: crate::tabs::TabState,
    /// Surveillance des fichiers des projets ouverts.
    pub projects: crate::project::ProjectState,
    pub pty: crate::pty::PtyManager,
    pub lsp: crate::lsp::LspManager,
    pub dap: crate::dap::DapManager,
    pub index: crate::index::IndexState,
    /// Installations d'outils en cours.
    pub installing: crate::toolchain::Installing,
    /// Titres des conversations.
    pub titles: crate::conversations::TitleCache,
    /// Jauge de contexte des conversations.
    pub contexts: crate::context::ContextCache,
    /// Propriétaires des pages web natives.
    pub web_pages: crate::browser::WebOwners,
    hook_socket: OnceLock<HookSocket>,
}

impl Core {
    pub fn new(parts: CoreParts) -> Self {
        Self(Arc::new(Shared {
            paths: parts.paths,
            host: parts.host,
            events: parts.events,
            settings: parts.settings,
            tabs: Default::default(),
            projects: Default::default(),
            pty: Default::default(),
            lsp: Default::default(),
            dap: Default::default(),
            index: Default::default(),
            installing: Default::default(),
            titles: Default::default(),
            contexts: Default::default(),
            web_pages: Default::default(),
            hook_socket: OnceLock::new(),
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
}

/// Ce qui mène au contexte. Pendant la migration, les fonctions transverses prennent
/// `&impl AsCore` : un module migré leur passe `&Core`, un module pas encore migré son
/// `&AppHandle` (implémenté dans `adapter.rs`).
pub trait AsCore {
    fn core(&self) -> &Core;
}

impl AsCore for Core {
    fn core(&self) -> &Core {
        self
    }
}

impl<T: AsCore + ?Sized> AsCore for &T {
    fn core(&self) -> &Core {
        (**self).core()
    }
}

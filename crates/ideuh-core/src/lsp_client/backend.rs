//! Vrais serveurs : processus de [`crate::lsp`], boîte à outils et réglages d'IDEuh.

use std::path::Path;
use std::sync::Arc;

use super::client::{Launched, Launcher};
use super::jsonrpc::{BoxFuture, Transport};
use super::manager::Backend;
use crate::core::{Core, StreamSink, WorkspaceId};
use crate::error::Result;
use crate::lsp::{self, LspEvent};
use crate::settings::{Analysis, LspLanguage};
use crate::toolchain::{self, LANGUAGES};

/// Serveurs d'un onglet : ils s'arrêtent avec lui.
pub struct CoreBackend {
    core: Core,
    owner: WorkspaceId,
}

impl CoreBackend {
    pub fn new(core: Core, owner: WorkspaceId) -> Self {
        Self { core, owner }
    }
}

struct Process {
    core: Core,
    id: u32,
}

impl Transport for Process {
    fn send(&self, message: &str) -> Result<()> {
        lsp::send(&self.core, self.id, message)
    }

    fn stop(&self) {
        lsp::stop(&self.core, self.id);
    }
}

impl Launcher for CoreBackend {
    fn launch(&self, root: &Path, language: &str, events: StreamSink<LspEvent>) -> BoxFuture<Result<Launched>> {
        let (core, owner) = (self.core.clone(), self.owner.clone());
        let (root, language) = (root.to_string_lossy().into_owned(), language.to_string());
        Box::pin(async move {
            let started = lsp::start(&core, &root, &language, events, &owner).await?;
            Ok(Launched {
                transport: Arc::new(Process { core, id: started.id }),
                server: started.server,
                managed: started.managed,
                initialization_options: started.initialization_options,
            })
        })
    }
}

impl Backend for CoreBackend {
    fn analysis(&self) -> Analysis {
        self.core.settings.get().analysis
    }

    fn language_settings(&self, id: &str) -> LspLanguage {
        self.core.settings.get().lsp.get(id).cloned().unwrap_or_default()
    }

    fn available(&self) -> Vec<&'static str> {
        let settings = self.core.settings.get();
        let can_start = |id: &str| {
            let conf = settings.lsp.get(id).cloned().unwrap_or_default();
            let language = toolchain::language(id).ok();
            language.is_some_and(|l| match conf.use_system {
                true => !conf.system_path.trim().is_empty() || toolchain::find_system(l.system_command).is_some(),
                false => toolchain::language_status(l, false).installed,
            })
        };
        LANGUAGES.iter().map(|l| l.id).filter(|id| can_start(id)).collect()
    }
}

//! Vrais adaptateurs : processus de [`crate::dap`], boîte à outils, compilation et points
//! d'arrêt du miroir du localStorage ([`crate::local_store`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::connection::Transport;
use super::launch::Adapter;
use super::session::Backend;
use crate::core::{Core, StreamSink, WorkspaceId};
use crate::dap::{self, DapEvent, DotnetOutput, NodeEnv};
use crate::error::{Result, blocking};
use crate::local_store;
use crate::lsp_client::jsonrpc::BoxFuture;
use crate::toolchain::{self, DebuggerStatus, InstallEvent};

/// Adaptateurs d'un onglet : ils s'arrêtent avec lui.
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
    owner: WorkspaceId,
    id: u32,
}

impl Transport for Process {
    fn send(&self, message: &str) -> Result<()> {
        dap::send(&self.core, self.id, message)
    }

    fn stop(&self) {
        dap::stop(&self.core, self.id);
    }

    fn child(&self, events: StreamSink<DapEvent>) -> BoxFuture<Result<Arc<dyn Transport>>> {
        let (core, owner, parent) = (self.core.clone(), self.owner.clone(), self.id);
        Box::pin(blocking(move || {
            let id = dap::connect_child(&core, parent, events, &owner)?;
            Ok(Arc::new(Process { core, owner, id }) as Arc<dyn Transport>)
        }))
    }
}

impl Backend for CoreBackend {
    fn debugger_status(&self) -> Vec<DebuggerStatus> {
        toolchain::debugger_status()
    }

    fn install(&self, adapter: Adapter, events: StreamSink<InstallEvent>) -> BoxFuture<Result<()>> {
        let core = self.core.clone();
        Box::pin(async move { toolchain::debugger_install(&core, adapter.id(), events).await })
    }

    fn cargo_build(&self, root: &str, cwd: &str, args: Vec<String>) -> BoxFuture<Result<String>> {
        let (core, root, cwd) = (self.core.clone(), root.to_string(), cwd.to_string());
        Box::pin(async move { dap::debug_cargo_build(&core, &root, &cwd, args).await })
    }

    fn dotnet_build(&self, root: &str, cwd: &str, args: Vec<String>) -> BoxFuture<Result<Vec<DotnetOutput>>> {
        let (core, root, cwd) = (self.core.clone(), root.to_string(), cwd.to_string());
        Box::pin(async move { dap::debug_dotnet_build(&core, &root, &cwd, args).await })
    }

    fn find_program(&self, root: &str, cwd: &str, name: &str) -> Result<String> {
        dap::debug_find_program(&self.core, root, cwd, name)
    }

    fn node_env(&self) -> Result<NodeEnv> {
        dap::debug_node_env()
    }

    fn launch(
        &self,
        root: &str,
        adapter: Adapter,
        events: StreamSink<DapEvent>,
    ) -> BoxFuture<Result<Arc<dyn Transport>>> {
        let (core, owner, root) = (self.core.clone(), self.owner.clone(), root.to_string());
        Box::pin(blocking(move || {
            let id = dap::start(&core, &root, adapter.id(), events, &owner)?;
            Ok(Arc::new(Process { core, owner, id }) as Arc<dyn Transport>)
        }))
    }

    fn breakpoints(&self, root: &str) -> BTreeMap<String, Vec<u32>> {
        let store = self
            .core
            .paths
            .data_dir()
            .and_then(|dir| local_store::read(&dir.join(local_store::FILE)));
        match store {
            Ok(store) => store.and_then(|mut s| s.breakpoints.remove(root)).unwrap_or_default(),
            // Miroir illisible : aucun point d'arrêt, comme l'interface Solid.
            Err(_) => BTreeMap::new(),
        }
    }

    fn save_breakpoints(&self, root: &str, lines: BTreeMap<String, Vec<u32>>) {
        let Ok(dir) = self.core.paths.data_dir() else {
            return;
        };
        if let Err(e) = local_store::save_breakpoints(&dir.join(local_store::FILE), root, &lines) {
            eprintln!("[ideuh] points d'arrêt non enregistrés : {e}");
        }
    }
}

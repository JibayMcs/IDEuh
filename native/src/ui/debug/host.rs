//! Ce que la session de débogage du cœur demande à l'interface : ses événements passent par un
//! canal vers le fil principal, l'accord d'installation par une boîte du système.

use ideuh_core::core::{Confirm, Core, executor};
use ideuh_core::dap_session::{DebugEvent, DebugHost};
use ideuh_core::lsp_client::jsonrpc::BoxFuture;
use smol::channel::Sender;

use crate::ui::i18n::{t, t_with};

pub(super) struct Host {
    pub core: Core,
    pub events: Sender<DebugEvent>,
}

impl DebugHost for Host {
    fn event(&self, event: DebugEvent) {
        // Vue disparue : plus personne à prévenir.
        let _ = self.events.try_send(event);
    }

    fn confirm_install(&self, name: &str, download: u64) -> BoxFuture<bool> {
        let size = download.div_ceil(1_000_000).to_string();
        let request = Confirm {
            title: t("debug.install.title").into(),
            message: t_with("debug.install.message", &[("name", name), ("size", &size)]).into(),
            accept: t("debug.install.ok").into(),
            cancel: t("common.actions.cancel").into(),
        };
        let core = self.core.clone();
        Box::pin(async move {
            let answer = executor::spawn_blocking(move || core.host.confirm(request));
            answer.await.unwrap_or(false)
        })
    }
}

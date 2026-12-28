//! Flux : une suite de messages vers celui qui a lancé un travail (terminal, serveur de langage,
//! débogueur, installation, mise à jour). À la différence d'un [`super::CoreEvent`], un flux n'a
//! qu'un destinataire, donné par l'appelant.
//!
//! | Flux | Message |
//! |---|---|
//! | terminal (`pty.rs`) | [`PtyEvent`](crate::pty::PtyEvent) |
//! | serveur de langage (`lsp.rs`) | [`LspEvent`](crate::lsp::LspEvent) |
//! | débogueur (`dap.rs`) | [`DapEvent`](crate::dap::DapEvent) |
//! | installation d'outils (`toolchain.rs`) | [`InstallEvent`](crate::toolchain::InstallEvent) |
//! | mise à jour (`updater.rs`) | [`UpdateProgress`] |

use std::sync::{Arc, mpsc};

use serde::Serialize;

/// Le destinataire du flux n'est plus là : inutile de continuer à envoyer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("destinataire du flux fermé")]
pub struct Closed;

/// Destinataire d'un flux. Les messages arrivent dans l'ordre d'envoi.
pub trait Sink<T>: Send + Sync {
    fn send(&self, message: T) -> Result<(), Closed>;
}

/// Flux partagé entre fils : le type que prennent les fonctions du cœur.
pub type StreamSink<T> = Arc<dyn Sink<T>>;

impl<T: Send> Sink<T> for mpsc::Sender<T> {
    fn send(&self, message: T) -> Result<(), Closed> {
        mpsc::Sender::send(self, message).map_err(|_| Closed)
    }
}

/// Avancement du téléchargement d'une mise à jour (octets reçus, taille annoncée).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub received: u64,
    pub total: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_is_a_sink() {
        let (tx, rx) = mpsc::channel();
        let sink: StreamSink<u32> = Arc::new(tx);
        sink.send(1).unwrap();
        assert_eq!(rx.recv(), Ok(1));
        drop(rx);
        assert_eq!(sink.send(2), Err(Closed));
    }
}

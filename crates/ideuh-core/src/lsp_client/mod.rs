//! Client LSP du cœur, pour l'interface native (l'interface Solid garde le sien, dans
//! `src/lib/lsp/`).
//!
//! - [`manager`] : [`LanguageServers`], un par projet ouvert, choisit le serveur de chaque
//!   langage, le démarre, le met en veille et le relance ;
//! - [`client`] : [`LanguageClient`], un serveur : documents, diagnostics, état ;
//! - `features` : ses requêtes (complétion, survol, navigation, renommage, actions, formatage…) ;
//! - `server_requests` : ce que le serveur demande de lui-même ;
//! - [`jsonrpc`] : requêtes, réponses, délais et annulation ;
//! - [`position`] : textes et colonnes, en octets pour l'éditeur, dans l'unité négociée pour le
//!   serveur ;
//! - [`types`] : ce qui est rendu à l'éditeur ;
//! - [`backend`] : branchement sur les processus de [`crate::lsp`] et la boîte à outils.
//!
//! L'éditeur fournit un [`ClientHost`] et signale ses documents au gestionnaire (`open`, `change`,
//! `close`), ce qui ne bloque jamais. Les requêtes sont des futurs utilisables depuis n'importe quel
//! exécuteur ; en abandonner un annule la requête.

pub mod backend;
pub mod client;
pub mod document;
mod features;
pub mod jsonrpc;
pub mod manager;
pub mod position;
mod server_requests;
pub mod types;
pub mod uri;

#[cfg(test)]
mod tests;

pub use backend::CoreBackend;
pub use client::{ClientEvent, ClientHost, ClientOptions, ClientState, ClientStatus, LanguageClient, StatusReason};
pub use features::{CompletionTrigger, FormatOptions, Goto};
pub use jsonrpc::RpcError;
pub use manager::{LanguageServers, StartReason};
pub use position::{Encoding, Position, Range, Text, TextEdit};

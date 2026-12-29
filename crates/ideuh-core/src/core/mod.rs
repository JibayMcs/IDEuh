//! Fondation du cœur d'IDEuh, sans Tauri : ce que la logique voit de l'application qui l'héberge.
//!
//! - [`CoreEvent`] : tout ce que le cœur annonce à l'interface, par un [`EventSink`] ;
//! - [`Sink`] : les flux (terminaux, serveurs de langage, débogueurs, téléchargements) ;
//! - [`Host`] : ce que le cœur demande à l'interface (dialogues, alertes, fenêtre, vues) ;
//! - [`question`] : les questions à l'utilisateur (confirmations du MCP), leur délai et le bypass ;
//! - [`AppPaths`] : les dossiers de l'application ;
//! - [`WorkspaceId`] : le propriétaire d'un onglet, d'un terminal ou d'une session ;
//! - [`executor`] : les travaux bloquants et asynchrones ;
//! - [`Core`] : le contexte qui regroupe tout cela et l'état partagé.
//!
//! L'implémentation pour Tauri est dans `src-tauri/src/adapter.rs`, celle pour gpui dans
//! `native/src/app/host.rs`. Conventions : `README.md`.

mod context;
mod event;
pub mod executor;
mod host;
mod paths;
pub mod question;
mod stream;
#[cfg(test)]
pub(crate) mod testing;
mod workspace;

#[cfg(test)]
mod boundary;

pub use context::{Core, CoreParts, Shared};
pub use event::{CoreEvent, EventSink, ProjectEvent, Scope, UpdateInfo, WebPageChange};
pub use host::{Confirm, Host, SaveFile, Views};
pub use paths::{APP_ID, AppPaths};
pub use stream::{Closed, Sink, StreamSink, UpdateProgress};
pub use workspace::WorkspaceId;

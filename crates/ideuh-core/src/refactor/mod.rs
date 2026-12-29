//! Refactorings : un [`Plan`] est la suite ordonnée des changements à faire (éditions de texte,
//! créations, renommages, suppressions), venu d'un serveur de langage
//! ([`crate::lsp_client::types::WorkspaceEdit`]) ou d'un renommage textuel. L'interface le montre
//! en aperçu, l'utilisateur coche, puis [`apply()`] l'exécute en entier ou pas du tout.
//!
//! - [`plan`] : construction, sélection et aperçu (sans écriture) ;
//! - `apply` : application atomique et annulation du dernier refactoring.
//!
//! Portage de `src/lib/refactor/` (l'interface Solid garde le sien).

mod apply;
pub mod plan;
#[cfg(test)]
mod tests;

pub use apply::{Applied, Buffers, History, NoBuffers, Undone, apply, undo};
pub use plan::{EditPreview, Key, OpenDocument, Plan, TextualRename};

//! Version native d'IDEuh (gpui), branchée sur `ideuh-core`. Voir `README.md`.
//!
//! - [`app`] : l'application (démarrage, état, pont avec le cœur) ;
//! - [`ui`] : les vues, les commandes, les traductions et les icônes ;
//! - `editor`, `terminal`, `graph` et `shell` : les volets du prototype et sa coquille, lancés par
//!   le binaire `ideuh-native-proto` (voir `PROTO.md`).

pub mod app;
pub mod ui;

pub mod editor;
pub mod graph;
pub mod shell;
pub mod terminal;

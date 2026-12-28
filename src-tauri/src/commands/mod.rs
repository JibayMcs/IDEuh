//! Commandes appelées par l'interface Solid (`invoke`) : une par fonction du cœur, sans logique.
//! Convention : `core/README.md`.

pub mod alerts;
pub mod claude_cli;
pub mod clipboard;
pub mod codex_sessions;
pub mod conversations;
pub mod git;
pub mod handoff;
pub mod local_store;
pub mod pty;
pub mod tabs;
pub mod turns;

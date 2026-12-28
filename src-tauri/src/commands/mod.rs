//! Commandes appelées par l'interface Solid (`invoke`) : une par fonction du cœur, sans logique.
//! Convention : `core/README.md`.

pub mod alerts;
pub mod claude_cli;
pub mod clipboard;
pub mod codex_sessions;
pub mod conversations;
pub mod dap;
pub mod fs;
pub mod git;
pub mod handoff;
pub mod index;
pub mod local_store;
pub mod lsp;
pub mod plugins;
pub mod project;
pub mod pty;
pub mod review;
pub mod run;
pub mod search;
pub mod settings;
pub mod tabs;
pub mod templates;
pub mod toolchain;
pub mod turns;
pub mod updater;

//! Commandes appelées par l'interface Solid (`invoke`) : une par fonction du cœur, sans logique.
//! Convention : `crates/ideuh-core/src/core/README.md`.

pub mod alerts;
pub mod assistants;
pub mod claude_cli;
pub mod clipboard;
pub mod conversations;
pub mod dap;
pub mod disk;
pub mod fs;
pub mod git;
pub mod handoff;
pub mod index;
pub mod integration;
pub mod lease;
pub mod local_store;
pub mod lsp;
pub mod mcp;
pub mod media;
pub mod orchestrator;
pub mod plugins;
pub mod project;
pub mod pty;
pub mod resources;
pub mod review;
pub mod reviewer;
pub mod run;
pub mod scheduler;
pub mod search;
pub mod settings;
pub mod sysmon;
pub mod tabs;
pub mod tasks;
pub mod templates;
pub mod toolchain;
pub mod turns;
pub mod updater;

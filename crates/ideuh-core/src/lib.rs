//! Cœur d'IDEuh, sans Tauri : toute la logique de l'application (projets, Git, terminaux, sessions
//! Claude, tâches, graphes, index, serveurs de langage). Ce qu'il attend de l'interface qui
//! l'héberge est dans [`core`] ; `src-tauri` en est l'adaptateur pour Tauri.

pub mod alerts;
pub mod assistants;
pub mod claude_cli;
pub mod clipboard;
pub mod codex_cli;
pub mod codex_sessions;
pub mod context;
#[cfg(test)]
mod contracts;
pub mod conversations;
pub mod core;
pub mod dap;
pub mod dap_session;
pub mod disk;
pub mod dotnet;
pub mod error;
pub mod framed;
pub mod fs;
pub mod gates;
pub mod git;
pub mod git_cli;
pub mod git_rebase;
pub mod graph_model;
pub mod guard;
pub mod handoff;
pub mod hooks;
pub mod i18n;
pub mod index;
pub mod integration;
pub mod lease;
pub mod local_store;
pub mod lsp;
pub mod lsp_client;
pub mod mcp;
pub mod media;
pub mod orchestrator;
pub mod platform;
pub mod plugins;
pub mod process;
pub mod project;
pub mod pty;
pub mod quota;
pub mod refactor;
pub mod repos;
pub mod resources;
pub mod review;
pub mod reviewer;
pub mod run;
pub mod scheduler;
pub mod search;
pub mod settings;
pub mod slash;
pub mod sql_enum;
pub mod sysmon;
pub mod tabs;
pub mod tasks;
pub mod templates;
#[cfg(test)]
mod test_util;
pub mod toolchain;
pub mod turns;
pub mod updater;
pub mod watch;
pub mod web_page;

//! `ideuh-native [dossier]` : l'application native. Le prototype et ses bancs de mesure sont dans
//! `src/bin/ideuh-native-proto.rs`.

// Pas de console à côté de la fenêtre sous Windows (version publiée).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use ideuh_core::project::{Launch, launch_of};

fn main() -> ExitCode {
    ideuh_native::stack::enlarge_threads();
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // Le cœur relance l'exécutable courant dans ces modes (hooks et MCP des conversations) : ils
    // sont traités avant l'instance unique et sans fenêtre, comme dans la version Tauri.
    match launch_of(args.iter().cloned()) {
        Launch::Hook => ideuh_core::hooks::relay(),
        Launch::Mcp => ideuh_core::mcp::serve(),
        Launch::Install(language) => {
            std::process::exit(ideuh_core::toolchain::install_cli(&language))
        }
        Launch::Interface => return ideuh_native::app::run(&args),
    }
    ExitCode::SUCCESS
}

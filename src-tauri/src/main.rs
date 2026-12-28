// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ideuh_lib::Launch;

fn main() {
    // Les modes sans fenêtre sont traités avant tout démarrage de Tauri.
    match ideuh_lib::launch_of(std::env::args()) {
        // Relais des hooks Claude (`ideuh --hook`).
        Launch::Hook => ideuh_lib::hook_relay(),
        // Serveur MCP des conversations (`ideuh --mcp`) : relaie les appels d'outils à
        // l'application.
        Launch::Mcp => ideuh_lib::mcp_serve(),
        // Installation d'un langage en console : `ideuh --install php`.
        Launch::Install(lang) => std::process::exit(ideuh_lib::install_cli(&lang)),
        Launch::Interface => ideuh_lib::run(),
    }
}

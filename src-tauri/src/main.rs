// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Relais des hooks Claude (`ideuh --hook`) : traité avant tout démarrage de Tauri.
    if std::env::args().nth(1).as_deref() == Some("--hook") {
        ideuh_lib::hook_relay();
        return;
    }
    // Serveur MCP des conversations (`ideuh --mcp`) : relaie les appels d'outils à l'application.
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        ideuh_lib::mcp_serve();
        return;
    }
    // Installation d'un langage en console : `ideuh --install php`.
    if std::env::args().nth(1).as_deref() == Some("--install") {
        let lang = std::env::args().nth(2).unwrap_or_default();
        std::process::exit(ideuh_lib::install_cli(&lang));
    }
    ideuh_lib::run()
}

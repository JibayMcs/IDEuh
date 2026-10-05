// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Relais des hooks Claude (`ideuh --hook`) : traité avant tout démarrage de Tauri.
    if std::env::args().nth(1).as_deref() == Some("--hook") {
        ideuh_lib::hook_relay();
        return;
    }
    ideuh_lib::run()
}

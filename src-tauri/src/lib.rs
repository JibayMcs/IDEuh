mod adapter;
mod alerts;
mod browser;
mod claude_cli;
mod clipboard;
mod codex_cli;
mod codex_sessions;
mod commands;
mod context;
#[cfg(test)]
mod contracts;
mod conversations;
pub mod core;
mod dap;
mod dotnet;
mod error;
mod focus;
mod framed;
mod fs;
mod gates;
mod git;
mod git_cli;
mod git_rebase;
mod guard;
mod handoff;
mod hooks;
mod index;
mod integration;
mod lease;
mod local_store;
mod lsp;
mod mcp;
mod media;
mod orchestrator;
mod platform;
mod plugins;
mod process;
mod project;
mod pty;
mod repos;
mod resources;
mod review;
mod reviewer;
mod run;
mod scheduler;
mod search;
mod settings;
mod sql_enum;
mod sysmon;
mod tabs;
mod tasks;
mod templates;
#[cfg(test)]
mod test_util;
mod toolchain;
mod turns;
mod updater;
mod watch;

use tauri::webview::PageLoadEvent;
use tauri::{Manager, RunEvent};

use crate::core::{CoreEvent, WorkspaceId};

pub use project::{Launch, launch_of};

/// Point d'entrée de `ideuh --hook` (voir hooks.rs).
pub fn hook_relay() {
    hooks::relay();
}

/// Point d'entrée de `ideuh --mcp` : serveur MCP de l'orchestrateur (voir mcp.rs).
pub fn mcp_serve() {
    mcp::serve();
}

/// Point d'entrée de `ideuh --install <langage>` (voir toolchain.rs).
pub fn install_cli(language: &str) -> i32 {
    toolchain::install_cli(language)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Un seul exécuteur pour Tauri et le cœur (core/executor.rs) : à faire avant tout usage.
    tauri::async_runtime::set(crate::core::executor::handle());
    tauri::Builder::default()
        // Instance unique, identifiée par l'application et non par le chemin du binaire (l'AppImage
        // change de point de montage à chaque lancement). Les modes --hook/--mcp/--install sont
        // traités dans main() avant d'arriver ici.
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            adapter::second_instance(app, argv, cwd);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(updater::plugin())
        .manage(updater::UpdateState::default())
        .setup(|app| {
            let core = adapter::init(app.handle());
            settings::start_watch(&core);
            if let Some(socket) = hooks::start(app.handle()) {
                core.set_hook_socket(socket);
            }
            // Linux X11 : un clic active la fenêtre inactive (voir focus.rs).
            focus::install();
            // Gates laissées en cours par une instance d'IDEuh disparue (plantage).
            // Celles dont l'arrêt n'est pas confirmé gardent leurs ressources, avis à l'appui.
            let events = core.clone();
            std::thread::spawn(move || {
                resources::recover_orphans(move |hold, held| {
                    let hold = hold.clone();
                    events.emit(CoreEvent::GatesOrphan { hold, held });
                })
            });
            // Fenêtre principale et onglets de projets (plein écran, au premier plan).
            adapter::create_window(app.handle())?;
            updater::spawn_checks(app.handle());
            // Bail des projets : reprise d'un bail libéré par une autre instance (lease.rs).
            lease::watch(app.handle().clone());
            Ok(())
        })
        // Un rechargement de la page (Ctrl+R, HMR) fait perdre au frontend ses PTY :
        // on les tue pour ne pas laisser de shells ni de sessions Claude orphelins.
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                tabs::reloaded(&webview.state::<core::Core>(), &WorkspaceId::new(webview.label()));
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Rangées par module : un domaine migré ne change que son groupe.
            // commands::alerts
            commands::alerts::desktop_alert,
            // commands::tabs
            commands::tabs::tabs_list,
            commands::tabs::tab_new,
            commands::tabs::tab_activate,
            commands::tabs::tab_busy,
            commands::tabs::project_icon,
            commands::tabs::tab_close,
            commands::tabs::tab_web_open,
            commands::tabs::tab_web_close,
            commands::tabs::tab_web_reorder,
            // browser
            browser::web_open,
            browser::web_bounds,
            browser::web_nav,
            browser::web_close,
            // claude_cli
            claude_cli::mcp_list,
            claude_cli::claude_usage,
            claude_cli::claude_custom_commands,
            // clipboard
            clipboard::clipboard_read,
            clipboard::clipboard_copy_files,
            clipboard::clipboard_copy_image,
            clipboard::clipboard_paste_into,
            // codex_sessions
            codex_sessions::codex_usage,
            // conversations
            conversations::conversations_list,
            conversations::conversation_tail,
            conversations::conversation_create,
            conversations::conversation_launch,
            conversations::conversation_rename,
            conversations::conversation_hide,
            // dap
            dap::dap_start,
            dap::dap_connect,
            dap::dap_send,
            dap::dap_stop,
            dap::debug_cargo_build,
            dap::debug_node_env,
            dap::debug_dotnet_build,
            dap::debug_find_program,
            dap::debug_paths_exist,
            // commands::fs
            commands::fs::read_dir,
            commands::fs::read_file,
            commands::fs::write_file,
            commands::fs::write_file_bytes,
            commands::fs::export_png,
            commands::fs::paths_exist,
            commands::fs::fs_create,
            commands::fs::fs_rename,
            commands::fs::fs_move,
            commands::fs::reveal_path,
            commands::fs::open_url,
            commands::fs::fs_trash,
            commands::fs::list_files,
            // git
            git::git_status,
            git::git_ignore_path,
            git::git_head_content,
            git::git_branches,
            git::git_log,
            git::git_blame,
            git::git_commit_files,
            git::git_file_at,
            git::git_stash_list,
            // git_cli
            git_cli::git_commit,
            git_cli::git_last_message,
            git_cli::git_rollback,
            git_cli::git_push,
            git_cli::git_pull,
            git_cli::git_fetch,
            git_cli::git_fetch_background,
            git_cli::git_checkout,
            git_cli::git_branch_create,
            git_cli::git_branch_rename,
            git_cli::git_branch_delete,
            git_cli::git_merge,
            git_cli::git_revert,
            git_cli::git_cherry_pick,
            git_cli::git_hunks,
            git_cli::git_conflict_sides,
            git_cli::git_take_side,
            git_cli::git_mark_resolved,
            git_cli::git_revert_hunk,
            git_cli::git_tag_create,
            git_cli::git_tag_delete,
            git_cli::git_tag_push,
            git_cli::git_abort,
            git_cli::git_stash_push,
            git_cli::git_stash_action,
            git_cli::git_generate_message,
            git_cli::git_generate_cancel,
            // git_rebase
            git_rebase::git_rebase_interactive,
            git_rebase::git_continue,
            // handoff
            handoff::claude_plugin_info,
            handoff::claude_plugin_reveal,
            handoff::handoff_paths_save,
            // commands::index
            commands::index::index_status,
            commands::index::index_search,
            commands::index::index_definitions,
            commands::index::index_outline,
            // integration
            integration::task_enqueue,
            integration::task_dequeue,
            integration::run_status,
            integration::run_list,
            integration::run_mark_merged,
            integration::run_files,
            integration::run_merge,
            integration::run_merge_blocker,
            integration::run_abandon,
            integration::run_resume,
            integration::run_cancel,
            integration::run_item_message,
            // lease
            lease::project_lease,
            lease::project_lease_warning,
            // local_store
            local_store::local_store_save,
            // lsp
            lsp::lsp_start,
            lsp::lsp_send,
            lsp::lsp_stop,
            // mcp
            mcp::mcp_reply,
            mcp::mcp_install,
            // media
            media::graph_media,
            media::graph_media_seen,
            media::graph_media_delete,
            media::graph_media_scan,
            // orchestrator::planner
            orchestrator::planner::graph_plan,
            orchestrator::planner::graph_replan,
            orchestrator::planner::graph_plan_cancel,
            // orchestrator::store
            orchestrator::store::graph_list,
            orchestrator::store::graph_get,
            orchestrator::store::graph_set_config,
            orchestrator::store::graph_delete,
            orchestrator::store::graph_save,
            orchestrator::store::graph_positions,
            orchestrator::store::graph_rename,
            orchestrator::store::graph_create,
            // plugins
            plugins::plugins_list,
            plugins::plugin_code,
            plugins::plugins_location,
            plugins::plugin_create_sample,
            // commands::project
            commands::project::project_open,
            commands::project::recent_projects,
            commands::project::startup_project,
            // pty
            pty::pty_spawn,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            // repos
            repos::repo_list,
            // resources
            resources::orphan_holds,
            // commands::review
            commands::review::conversation_files,
            commands::review::conversation_baseline,
            // reviewer
            reviewer::task_review,
            reviewer::task_review_cancel,
            reviewer::task_review_details,
            reviewer::task_review_message,
            // commands::run
            commands::run::run_configs,
            commands::run::run_configs_save,
            // scheduler
            scheduler::graph_run,
            scheduler::graph_pause,
            scheduler::graph_cancel,
            scheduler::graph_node_action,
            scheduler::graph_node_log,
            scheduler::graph_node_chat,
            scheduler::graph_node_live,
            scheduler::graph_node_takeover,
            scheduler::graph_node_stop,
            // scheduler::interact
            scheduler::interact::graph_node_fix,
            scheduler::interact::graph_node_instruct,
            // commands::search
            commands::search::search_text,
            commands::search::replace_text,
            // commands::settings
            commands::settings::settings_get,
            commands::settings::monospace_fonts,
            commands::settings::settings_save,
            commands::settings::layout_load,
            commands::settings::layout_save,
            // sysmon
            sysmon::system_stats,
            sysmon::perf_dump,
            // tasks
            tasks::task_list,
            tasks::task_create,
            tasks::task_files,
            tasks::task_launch,
            tasks::task_merge,
            tasks::task_remove,
            tasks::task_verify,
            tasks::task_verify_cancel,
            tasks::task_verification,
            tasks::task_repair_message,
            tasks::task_retry,
            tasks::gates_config,
            tasks::gates_edit,
            // commands::templates
            commands::templates::template_list,
            commands::templates::template_save,
            commands::templates::template_delete,
            commands::templates::graph_from_template,
            // toolchain
            toolchain::debugger_status,
            toolchain::debugger_install,
            toolchain::toolchain_status,
            toolchain::toolchain_location,
            toolchain::toolchain_install,
            toolchain::toolchain_uninstall,
            // turns
            turns::graph_stats_get,
            // updater
            updater::update_status,
            updater::update_check,
            updater::update_install,
        ])
        .build(tauri::generate_context!())
        .expect("erreur au démarrage de l'application")
        .run(|app, event| {
            // Fenêtre principale fermée : les fenêtres détachées (panneaux de nœuds) partent avec.
            if let RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } = &event
                && label == adapter::WINDOW
            {
                app.exit(0);
            }
            if let RunEvent::Exit = event {
                adapter::shutdown(app);
            }
        });
}

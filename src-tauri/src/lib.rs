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
        .plugin(commands::updater::plugin())
        .manage(updater::UpdateState::default())
        .setup(|app| {
            let core = adapter::init(app.handle());
            settings::start_watch(&core);
            let mcp_core = core.clone();
            let mcp = move |call, stream| mcp::answer(&mcp_core, call, stream);
            if let Some(socket) = hooks::start(&core, mcp) {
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
            updater::spawn_checks(core.clone(), app.state::<updater::UpdateState>().inner().clone());
            // Bail des projets : reprise d'un bail libéré par une autre instance (lease.rs).
            lease::watch(core.clone());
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
            // commands::claude_cli
            commands::claude_cli::mcp_list,
            commands::claude_cli::claude_usage,
            commands::claude_cli::claude_custom_commands,
            // commands::clipboard
            commands::clipboard::clipboard_read,
            commands::clipboard::clipboard_copy_files,
            commands::clipboard::clipboard_copy_image,
            commands::clipboard::clipboard_paste_into,
            // commands::codex_sessions
            commands::codex_sessions::codex_usage,
            // commands::conversations
            commands::conversations::conversations_list,
            commands::conversations::conversation_tail,
            commands::conversations::conversation_create,
            commands::conversations::conversation_launch,
            commands::conversations::conversation_rename,
            commands::conversations::conversation_hide,
            // commands::dap
            commands::dap::dap_start,
            commands::dap::dap_connect,
            commands::dap::dap_send,
            commands::dap::dap_stop,
            commands::dap::debug_cargo_build,
            commands::dap::debug_node_env,
            commands::dap::debug_dotnet_build,
            commands::dap::debug_find_program,
            commands::dap::debug_paths_exist,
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
            commands::git::git_status,
            commands::git::git_ignore_path,
            commands::git::git_head_content,
            commands::git::git_branches,
            commands::git::git_log,
            commands::git::git_blame,
            commands::git::git_commit_files,
            commands::git::git_file_at,
            commands::git::git_stash_list,
            // git_cli
            commands::git::git_commit,
            commands::git::git_last_message,
            commands::git::git_rollback,
            commands::git::git_push,
            commands::git::git_pull,
            commands::git::git_fetch,
            commands::git::git_fetch_background,
            commands::git::git_checkout,
            commands::git::git_branch_create,
            commands::git::git_branch_rename,
            commands::git::git_branch_delete,
            commands::git::git_merge,
            commands::git::git_revert,
            commands::git::git_cherry_pick,
            commands::git::git_hunks,
            commands::git::git_conflict_sides,
            commands::git::git_take_side,
            commands::git::git_mark_resolved,
            commands::git::git_revert_hunk,
            commands::git::git_tag_create,
            commands::git::git_tag_delete,
            commands::git::git_tag_push,
            commands::git::git_abort,
            commands::git::git_stash_push,
            commands::git::git_stash_action,
            commands::git::git_generate_message,
            commands::git::git_generate_cancel,
            // git_rebase
            commands::git::git_rebase_interactive,
            commands::git::git_continue,
            // commands::handoff
            commands::handoff::claude_plugin_info,
            commands::handoff::claude_plugin_reveal,
            commands::handoff::handoff_paths_save,
            // commands::index
            commands::index::index_status,
            commands::index::index_search,
            commands::index::index_definitions,
            commands::index::index_outline,
            // commands::integration
            commands::integration::task_enqueue,
            commands::integration::task_dequeue,
            commands::integration::run_status,
            commands::integration::run_list,
            commands::integration::run_mark_merged,
            commands::integration::run_files,
            commands::integration::run_merge,
            commands::integration::run_merge_blocker,
            commands::integration::run_abandon,
            commands::integration::run_resume,
            commands::integration::run_cancel,
            commands::integration::run_item_message,
            // commands::lease
            commands::lease::project_lease,
            commands::lease::project_lease_warning,
            // commands::local_store
            commands::local_store::local_store_save,
            // commands::lsp
            commands::lsp::lsp_start,
            commands::lsp::lsp_send,
            commands::lsp::lsp_stop,
            // commands::mcp
            commands::mcp::mcp_reply,
            commands::mcp::mcp_install,
            // commands::media
            commands::media::graph_media,
            commands::media::graph_media_seen,
            commands::media::graph_media_delete,
            commands::media::graph_media_scan,
            // commands::orchestrator (planner)
            commands::orchestrator::graph_plan,
            commands::orchestrator::graph_replan,
            commands::orchestrator::graph_plan_cancel,
            // commands::orchestrator (store)
            commands::orchestrator::graph_list,
            commands::orchestrator::graph_get,
            commands::orchestrator::graph_set_config,
            commands::orchestrator::graph_delete,
            commands::orchestrator::graph_save,
            commands::orchestrator::graph_positions,
            commands::orchestrator::graph_rename,
            commands::orchestrator::graph_create,
            // commands::plugins
            commands::plugins::plugins_list,
            commands::plugins::plugin_code,
            commands::plugins::plugins_location,
            commands::plugins::plugin_create_sample,
            // commands::project
            commands::project::project_open,
            commands::project::recent_projects,
            commands::project::startup_project,
            // commands::pty
            commands::pty::pty_spawn,
            commands::pty::pty_write,
            commands::pty::pty_resize,
            commands::pty::pty_kill,
            // repos
            commands::git::repo_list,
            // commands::resources
            commands::resources::orphan_holds,
            // commands::review
            commands::review::conversation_files,
            commands::review::conversation_baseline,
            // commands::reviewer
            commands::reviewer::task_review,
            commands::reviewer::task_review_cancel,
            commands::reviewer::task_review_details,
            commands::reviewer::task_review_message,
            // commands::run
            commands::run::run_configs,
            commands::run::run_configs_save,
            // commands::scheduler
            commands::scheduler::graph_run,
            commands::scheduler::graph_pause,
            commands::scheduler::graph_cancel,
            commands::scheduler::graph_node_action,
            commands::scheduler::graph_node_log,
            commands::scheduler::graph_node_chat,
            commands::scheduler::graph_node_live,
            commands::scheduler::graph_node_takeover,
            commands::scheduler::graph_node_stop,
            // commands::scheduler (interact)
            commands::scheduler::graph_node_fix,
            commands::scheduler::graph_node_instruct,
            // commands::search
            commands::search::search_text,
            commands::search::replace_text,
            // commands::settings
            commands::settings::settings_get,
            commands::settings::monospace_fonts,
            commands::settings::settings_save,
            commands::settings::layout_load,
            commands::settings::layout_save,
            // commands::sysmon
            commands::sysmon::system_stats,
            commands::sysmon::perf_dump,
            // commands::tasks
            commands::tasks::task_list,
            commands::tasks::task_create,
            commands::tasks::task_files,
            commands::tasks::task_launch,
            commands::tasks::task_merge,
            commands::tasks::task_remove,
            commands::tasks::task_verify,
            commands::tasks::task_verify_cancel,
            commands::tasks::task_verification,
            commands::tasks::task_repair_message,
            commands::tasks::task_retry,
            commands::tasks::gates_config,
            commands::tasks::gates_edit,
            // commands::templates
            commands::templates::template_list,
            commands::templates::template_save,
            commands::templates::template_delete,
            commands::templates::graph_from_template,
            // commands::toolchain
            commands::toolchain::debugger_status,
            commands::toolchain::debugger_install,
            commands::toolchain::toolchain_status,
            commands::toolchain::toolchain_location,
            commands::toolchain::toolchain_install,
            commands::toolchain::toolchain_uninstall,
            // commands::turns
            commands::turns::graph_stats_get,
            // commands::updater
            commands::updater::update_status,
            commands::updater::update_check,
            commands::updater::update_install,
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

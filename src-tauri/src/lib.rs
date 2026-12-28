mod alerts;
mod browser;
mod claude_cli;
mod clipboard;
mod codex_cli;
mod codex_sessions;
mod context;
#[cfg(test)]
mod contracts;
mod conversations;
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
use tauri::{Emitter, Manager, RunEvent};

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
    tauri::Builder::default()
        // Instance unique, identifiée par l'application et non par le chemin du binaire (l'AppImage
        // change de point de montage à chaque lancement). Les modes --hook/--mcp/--install sont
        // traités dans main() avant d'arriver ici.
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            let (app, cwd) = (app.clone(), std::path::PathBuf::from(cwd));
            // Hors du thread appelant : la création d'une vue peut attendre la boucle principale.
            std::thread::spawn(move || tabs::handle_second_instance(&app, &argv, &cwd));
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(updater::plugin())
        .manage(updater::UpdateState::default())
        .manage(pty::PtyManager::default())
        .manage(project::ProjectState::default())
        .manage(tabs::TabState::default())
        .manage(browser::WebOwners::default())
        .manage(lsp::LspManager::default())
        .manage(dap::DapManager::default())
        .manage(index::IndexState::default())
        .manage(toolchain::Installing::default())
        .manage(conversations::TitleCache::default())
        .manage(context::ContextCache::default())
        .setup(|app| {
            let settings = settings::init(app.handle());
            app.manage(settings);
            if let Some(socket) = hooks::start(app.handle()) {
                app.manage(socket);
            }
            // Linux X11 : un clic active la fenêtre inactive (voir focus.rs).
            focus::install();
            // Gates laissées en cours par une instance d'IDEuh disparue (plantage).
            // Celles dont l'arrêt n'est pas confirmé gardent leurs ressources, avis à l'appui.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                resources::recover_orphans(move |hold, held| {
                    let _ = handle.emit(
                        "gates:orphan",
                        serde_json::json!({ "unit": hold.unit, "resources": hold.resources, "held": held }),
                    );
                })
            });
            // Fenêtre principale et onglets de projets (plein écran, au premier plan).
            tabs::create_window(app.handle())?;
            updater::spawn_checks(app.handle());
            // Bail des projets : reprise d'un bail libéré par une autre instance (lease.rs).
            lease::watch(app.handle().clone());
            Ok(())
        })
        // Un rechargement de la page (Ctrl+R, HMR) fait perdre au frontend ses PTY :
        // on les tue pour ne pas laisser de shells ni de sessions Claude orphelins.
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                let label = webview.label();
                webview.state::<pty::PtyManager>().kill_owned(label);
                webview.state::<lsp::LspManager>().kill_owned(label);
                webview.state::<dap::DapManager>().kill_owned(label);
                // Interface rechargée : elle a perdu ses pages web, qui seraient orphelines.
                browser::close_for_tab(webview.app_handle(), label);
            }
        })
        .invoke_handler(tauri::generate_handler![
            project::project_open,
            lease::project_lease,
            lease::project_lease_warning,
            repos::repo_list,
            updater::update_status,
            resources::orphan_holds,
            updater::update_check,
            updater::update_install,
            tabs::tabs_list,
            tabs::tab_new,
            tabs::tab_activate,
            tabs::tab_busy,
            sysmon::system_stats,
            sysmon::perf_dump,
            tabs::project_icon,
            tabs::tab_close,
            tabs::tab_web_open,
            tabs::tab_web_close,
            tabs::tab_web_reorder,
            browser::web_open,
            browser::web_bounds,
            browser::web_nav,
            browser::web_close,
            project::recent_projects,
            project::startup_project,
            fs::read_dir,
            fs::read_file,
            fs::write_file,
            fs::write_file_bytes,
            fs::export_png,
            fs::paths_exist,
            clipboard::clipboard_read,
            clipboard::clipboard_copy_files,
            clipboard::clipboard_copy_image,
            clipboard::clipboard_paste_into,
            fs::fs_create,
            fs::fs_rename,
            fs::fs_move,
            fs::reveal_path,
            fs::open_url,
            fs::fs_trash,
            fs::list_files,
            git::git_status,
            git::git_ignore_path,
            git::git_head_content,
            git::git_branches,
            git::git_log,
            git::git_blame,
            git::git_commit_files,
            git::git_file_at,
            git::git_stash_list,
            git_cli::git_commit,
            git_cli::git_last_message,
            git_cli::git_rollback,
            git_cli::git_push,
            git_cli::git_pull,
            git_cli::git_fetch,
            git_cli::git_fetch_background,
            git_rebase::git_rebase_interactive,
            git_rebase::git_continue,
            git_cli::git_checkout,
            git_cli::git_branch_create,
            git_cli::git_branch_rename,
            git_cli::git_branch_delete,
            git_cli::git_merge,
            search::search_text,
            run::run_configs,
            plugins::plugins_list,
            plugins::plugin_code,
            plugins::plugins_location,
            plugins::plugin_create_sample,
            dap::dap_start,
            dap::dap_connect,
            dap::dap_send,
            dap::dap_stop,
            dap::debug_cargo_build,
            dap::debug_node_env,
            dap::debug_dotnet_build,
            dap::debug_find_program,
            dap::debug_paths_exist,
            index::index_status,
            index::index_search,
            index::index_definitions,
            index::index_outline,
            toolchain::debugger_status,
            toolchain::debugger_install,
            run::run_configs_save,
            search::replace_text,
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
            pty::pty_spawn,
            pty::pty_write,
            mcp::mcp_reply,
            mcp::mcp_install,
            media::graph_media,
            media::graph_media_seen,
            media::graph_media_delete,
            media::graph_media_scan,
            pty::pty_resize,
            pty::pty_kill,
            conversations::conversations_list,
            conversations::conversation_tail,
            conversations::conversation_create,
            conversations::conversation_launch,
            claude_cli::mcp_list,
            claude_cli::claude_usage,
            codex_sessions::codex_usage,
            claude_cli::claude_custom_commands,
            conversations::conversation_rename,
            conversations::conversation_hide,
            review::conversation_files,
            review::conversation_baseline,
            lsp::lsp_start,
            lsp::lsp_send,
            lsp::lsp_stop,
            toolchain::toolchain_status,
            toolchain::toolchain_location,
            toolchain::toolchain_install,
            toolchain::toolchain_uninstall,
            settings::settings_get,
            settings::monospace_fonts,
            settings::settings_save,
            settings::layout_load,
            settings::layout_save,
            local_store::local_store_save,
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
            handoff::claude_plugin_info,
            handoff::claude_plugin_reveal,
            handoff::handoff_paths_save,
            tasks::gates_config,
            tasks::gates_edit,
            orchestrator::planner::graph_plan,
            orchestrator::planner::graph_replan,
            orchestrator::planner::graph_plan_cancel,
            orchestrator::store::graph_list,
            orchestrator::store::graph_get,
            orchestrator::store::graph_set_config,
            orchestrator::store::graph_delete,
            orchestrator::store::graph_save,
            orchestrator::store::graph_positions,
            orchestrator::store::graph_rename,
            orchestrator::store::graph_create,
            templates::template_list,
            templates::template_save,
            templates::template_delete,
            templates::graph_from_template,
            scheduler::graph_run,
            alerts::desktop_alert,
            scheduler::graph_pause,
            scheduler::graph_cancel,
            scheduler::graph_node_action,
            scheduler::interact::graph_node_fix,
            scheduler::interact::graph_node_instruct,
            scheduler::graph_node_log,
            scheduler::graph_node_chat,
            scheduler::graph_node_live,
            scheduler::graph_node_takeover,
            scheduler::graph_node_stop,
            turns::graph_stats_get,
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
            reviewer::task_review,
            reviewer::task_review_cancel,
            reviewer::task_review_details,
            reviewer::task_review_message,
        ])
        .build(tauri::generate_context!())
        .expect("erreur au démarrage de l'application")
        .run(|app, event| {
            // Ne laisse aucun shell ni session Claude orphelin derrière nous.
            // Fenêtre principale fermée : les fenêtres détachées (panneaux de nœuds) partent avec.
            if let RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } = &event
                && label == "main"
            {
                app.exit(0);
            }
            if let RunEvent::Exit = event {
                mcp::withdraw();
                app.state::<pty::PtyManager>().kill_all();
                app.state::<lsp::LspManager>().kill_all();
                app.state::<dap::DapManager>().kill_all();
                index::shutdown(app);
                scheduler::shutdown();
                if let Some(socket) = app.try_state::<hooks::HookSocket>() {
                    let _ = std::fs::remove_file(&socket.0);
                }
            }
        });
}

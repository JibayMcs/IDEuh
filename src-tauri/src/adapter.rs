//! Adaptateur Tauri : l'implémentation des traits du cœur (`core/`) et le cycle de vie de
//! l'application. Avec `lib.rs` et `commands/`, le seul code qui connaisse Tauri.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, Emitter, EventTarget, LogicalPosition, Manager, State, WebviewUrl, Window};
use tauri_plugin_dialog::{DialogExt, FilePath, MessageDialogButtons};
use tauri_plugin_notification::NotificationExt;

use crate::core::{
    AppPaths, AsCore, Closed, Confirm, Core, CoreEvent, CoreParts, EventSink, Host, SaveFile, Scope, Sink, Views,
    WorkspaceId,
};
use crate::error::{Error, Result};
use crate::settings::SettingsState;

/// Fenêtre principale : elle contient une vue web par onglet de projet.
pub const WINDOW: &str = "main";

fn failed(e: impl std::fmt::Display) -> Error {
    Error::msg(e.to_string())
}

// ---------------------------------------------------------------------------
// Contexte
// ---------------------------------------------------------------------------

impl AsCore for AppHandle {
    fn core(&self) -> &Core {
        self.state::<Core>().inner()
    }
}

impl AsCore for State<'_, Core> {
    fn core(&self) -> &Core {
        self.inner()
    }
}

/// Crée le contexte du cœur et le confie à Tauri. Les états que les modules pas encore migrés
/// demandent par `State<...>` sont ceux du contexte, partagés : chaque domaine migré retire le
/// sien.
pub fn init(app: &AppHandle) -> Core {
    let tauri = Arc::new(TauriHost(app.clone()));
    let core = Core::new(CoreParts {
        paths: paths(app),
        host: tauri.clone(),
        events: tauri,
        settings: SettingsState::load(),
    });
    app.manage(core.settings.clone());
    app.manage(core.projects.clone());
    app.manage(core.pty.clone());
    app.manage(core.lsp.clone());
    app.manage(core.dap.clone());
    app.manage(core.index.clone());
    app.manage(core.installing.clone());
    app.manage(core.titles.clone());
    app.manage(core.contexts.clone());
    app.manage(core.web_pages.clone());
    app.manage(core.clone());
    core
}

fn paths(app: &AppHandle) -> AppPaths {
    let p = app.path();
    AppPaths {
        data: p.app_data_dir().ok(),
        config: p.app_config_dir().ok(),
        cache: p.app_cache_dir().ok(),
        log: p.app_log_dir().ok(),
        resources: p.resource_dir().ok(),
    }
}

// ---------------------------------------------------------------------------
// Événements et flux
// ---------------------------------------------------------------------------

struct TauriHost(AppHandle);

impl EventSink for TauriHost {
    fn send(&self, event: CoreEvent) {
        let (name, payload) = (event.name(), event.payload());
        let targets = match event.scope() {
            Scope::App => {
                let _ = self.0.emit(name, payload);
                return;
            }
            Scope::Project(root) => {
                let tabs = crate::tabs::loaded_on(&self.0, root);
                with_detached(tabs, self.0.webviews().into_keys())
            }
            Scope::Workspaces(ids) => ids.iter().map(|id| id.as_str().to_string()).collect(),
        };
        for label in targets {
            let _ = self.0.emit_to(EventTarget::webview(label), name, payload.clone());
        }
    }
}

/// Vues d'un projet : ses onglets, précédés de leurs fenêtres détachées de nœuds
/// (`node-<onglet>-<graphe>`) parmi `views`.
fn with_detached(tabs: Vec<WorkspaceId>, views: impl Iterator<Item = String>) -> Vec<String> {
    let detached = views.filter(|l| {
        l.strip_prefix("node-")
            .is_some_and(|rest| tabs.iter().any(|t| rest.starts_with(&format!("{t}-"))))
    });
    let mut out: Vec<String> = detached.collect();
    out.extend(tabs.iter().map(WorkspaceId::to_string));
    out
}

/// Flux vers la page qui a appelé la commande.
impl<T: tauri::ipc::IpcResponse + Send + Sync> Sink<T> for tauri::ipc::Channel<T> {
    fn send(&self, message: T) -> std::result::Result<(), Closed> {
        tauri::ipc::Channel::send(self, message).map_err(|_| Closed)
    }
}

// ---------------------------------------------------------------------------
// Fenêtre, dialogues, système
// ---------------------------------------------------------------------------

impl TauriHost {
    fn window(&self) -> Option<Window> {
        self.0.get_window(WINDOW)
    }

    fn with_view(&self, id: &WorkspaceId, f: impl FnOnce(tauri::Webview)) {
        if let Some(view) = self.0.get_webview(id.as_str()) {
            f(view);
        }
    }
}

fn picked(path: Option<FilePath>) -> Result<Option<PathBuf>> {
    path.map(|p| p.into_path().map_err(failed)).transpose()
}

impl Host for TauriHost {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>> {
        picked(self.0.dialog().file().set_title(title).blocking_pick_folder())
    }

    fn save_file(&self, request: SaveFile) -> Result<Option<PathBuf>> {
        let mut dialog = self
            .0
            .dialog()
            .file()
            .set_title(request.title)
            .set_file_name(request.file_name);
        if let Some((name, extensions)) = &request.filter {
            let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(name, &extensions);
        }
        picked(dialog.blocking_save_file())
    }

    fn confirm(&self, request: Confirm) -> bool {
        self.0
            .dialog()
            .message(request.message)
            .title(request.title)
            .buttons(MessageDialogButtons::OkCancelCustom(request.accept, request.cancel))
            .blocking_show()
    }

    fn notify(&self, title: &str, body: &str) -> Result<()> {
        let notification = self.0.notification().builder().title(title).body(body);
        notification.show().map_err(failed)
    }

    fn request_attention(&self) {
        if let Some(w) = self.window() {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    }

    fn is_focused(&self) -> bool {
        self.window().and_then(|w| w.is_focused().ok()).unwrap_or(false)
    }

    fn show_window(&self) -> bool {
        let Some(w) = self.window() else { return false };
        let _ = w.unminimize();
        let _ = w.show();
        true
    }

    fn raise_window(&self) {
        if let Some(w) = self.window() {
            raise(&w);
        }
    }

    fn open_url(&self, url: &str) -> Result<()> {
        crate::fs::open_in_browser(url)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        crate::fs::reveal(path)
    }

    fn allow_media(&self, root: &Path) -> Result<()> {
        self.0
            .asset_protocol_scope()
            .allow_directory(root, true)
            .map_err(failed)
    }
}

/// Met la fenêtre au premier plan avec le focus clavier, depuis n'importe quel fil (voir
/// focus.rs).
fn raise(window: &Window) {
    #[cfg(target_os = "linux")]
    {
        let w = window.clone();
        // Au repos de la boucle GTK : après les demandes de tao déjà en attente (`show`).
        let deferred = move || {
            gtk::glib::idle_add_local_once(move || match w.gtk_window() {
                Ok(gtk_window) => crate::focus::present(&gtk_window),
                Err(_) => {
                    let _ = w.set_focus();
                }
            });
        };
        if window.run_on_main_thread(deferred).is_err() {
            let _ = window.set_focus();
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window.set_focus();
}

// ---------------------------------------------------------------------------
// Vues des onglets
// ---------------------------------------------------------------------------

impl Views for TauriHost {
    /// Le projet est transmis à la vue avant le chargement de la page.
    fn open_workspace(&self, id: &WorkspaceId, root: Option<&str>) -> Result<()> {
        let window = self
            .window()
            .ok_or_else(|| Error::msg("fenêtre principale introuvable"))?;
        let init = format!(
            "window.__IDEUH_TAB__ = {};",
            serde_json::json!({ "label": id, "project": root })
        );
        let builder = WebviewBuilder::new(id.as_str(), WebviewUrl::App("index.html".into()))
            .initialization_script(&init)
            .auto_resize();
        let size = window.inner_size().map_err(failed)?;
        let view = window
            .add_child(builder, LogicalPosition::new(0.0, 0.0), size)
            .map_err(|e| Error::msg(format!("onglet : {e}")))?;
        // Sous Linux, sous la couche où les pages web sont posées à position absolue.
        crate::browser::adopt_tab_view(&view);
        Ok(())
    }

    fn show_workspace(&self, id: &WorkspaceId) {
        self.with_view(id, |view| {
            let _ = view.show();
            let _ = view.set_focus();
        });
    }

    fn hide_workspace(&self, id: &WorkspaceId) {
        self.with_view(id, |view| {
            let _ = view.hide();
        });
    }

    fn close_workspace(&self, id: &WorkspaceId) {
        self.with_view(id, |view| {
            let _ = view.close();
        });
    }

    fn close_pages_of(&self, id: &WorkspaceId) {
        crate::browser::close_for_tab(&self.0, id);
    }

    fn hide_pages_of(&self, id: &WorkspaceId) {
        crate::browser::hide_for_tab(&self.0, id);
    }

    fn hide_global_pages(&self, except: Option<&str>) {
        crate::browser::hide_global(&self.0, except);
    }

    fn close_page(&self, page: &str) {
        crate::browser::close(&self.0, page);
    }
}

// ---------------------------------------------------------------------------
// Cycle de vie
// ---------------------------------------------------------------------------

/// Fenêtre principale (plein écran, au premier plan), puis les onglets (`tabs::restore`).
pub fn create_window(app: &AppHandle) -> Result<()> {
    let builder = tauri::window::WindowBuilder::new(app, WINDOW)
        .title("IDEuh")
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 560.0)
        .decorations(false)
        .maximized(true)
        .focused(true);
    // Linux : créée masquée, pour que mutter la découvre déjà sans décorations (voir focus.rs).
    #[cfg(target_os = "linux")]
    let builder = builder.visible(false);
    let window = builder.build().map_err(|e| Error::msg(format!("fenêtre : {e}")))?;
    #[cfg(target_os = "linux")]
    let _ = window.show();
    #[cfg(not(target_os = "linux"))]
    let _ = window;
    crate::tabs::restore(app.core())
}

/// Seconde invocation d'`ideuh`, reçue par la première instance.
pub fn second_instance(app: &AppHandle, argv: Vec<String>, cwd: String) {
    let (app, cwd) = (app.clone(), PathBuf::from(cwd));
    // Hors du thread appelant : la création d'une vue peut attendre la boucle principale.
    std::thread::spawn(move || {
        // La demande peut arriver pendant le démarrage, avant le contexte : on l'attend.
        for _ in 0..100 {
            if let Some(core) = app.try_state::<Core>() {
                crate::tabs::handle_second_instance(&core, &argv, &cwd);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("[ideuh] seconde invocation ignorée : démarrage inachevé");
    });
}

/// Fermeture : ne laisse aucun shell ni session Claude orphelin derrière nous.
pub fn shutdown(app: &AppHandle) {
    crate::mcp::withdraw();
    let Some(core) = app.try_state::<Core>() else { return };
    core.pty.kill_all();
    core.lsp.kill_all();
    core.dap.kill_all();
    crate::index::shutdown(&core);
    crate::scheduler::shutdown();
    if let Some(socket) = core.hook_socket() {
        let _ = std::fs::remove_file(&socket.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_events_reach_tabs_and_their_detached_windows() {
        let views = ["tab-1", "tab-12", "node-tab-1-7", "node-tab-12-8", "web-p1"];
        let targets = with_detached(vec![WorkspaceId::tab(1)], views.iter().map(|v| v.to_string()));
        assert_eq!(targets, ["node-tab-1-7", "tab-1"]);
        assert!(with_detached(vec![], views.iter().map(|v| v.to_string())).is_empty());
    }
}

//! Onglets de projets : la fenêtre principale contient une vue web par projet ouvert, comme
//! les onglets d'un navigateur. Seul l'onglet actif est affiché ; les autres continuent de
//! tourner (terminaux, sessions Claude, graphes). Un onglet restauré au lancement ne crée sa
//! vue qu'à sa première activation. Les événements propres à un projet ne vont qu'aux vues
//! de ce projet (`emit_project`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, Webview, WebviewUrl};

use crate::error::{Error, Result};
use crate::platform::Canonicalize;
use crate::platform::Slash;

const WINDOW: &str = "main";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub label: String,
    /// Projet ouvert dans l'onglet (aucun : écran d'accueil).
    pub root: Option<String>,
    /// Vue web créée (un onglet restauré n'en a pas avant d'être activé).
    pub loaded: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabsInfo {
    pub tabs: Vec<Tab>,
    pub active: String,
}

#[derive(Default)]
struct Inner {
    tabs: Vec<Tab>,
    active: String,
    next: u32,
}

#[derive(Default)]
pub struct TabState(Mutex<Inner>);

/// Onglets enregistrés : projets ouverts et onglet actif, rouverts au lancement suivant.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    roots: Vec<String>,
    active: usize,
}

fn saved_file(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("tabs.json"))
}

fn save(app: &AppHandle, inner: &Inner) {
    let roots: Vec<String> = inner.tabs.iter().filter_map(|t| t.root.clone()).collect();
    let active = inner
        .tabs
        .iter()
        .filter(|t| t.root.is_some())
        .position(|t| t.label == inner.active)
        .unwrap_or(0);
    if let Some(file) = saved_file(app) {
        let _ = std::fs::write(
            file,
            serde_json::to_string_pretty(&Saved { roots, active }).unwrap_or_default(),
        );
    }
}

fn info(inner: &Inner) -> TabsInfo {
    TabsInfo {
        tabs: inner.tabs.clone(),
        active: inner.active.clone(),
    }
}

fn changed(app: &AppHandle, inner: &Inner) {
    save(app, inner);
    let _ = app.emit("tabs:changed", info(inner));
}

/// Crée la vue web d'un onglet ; le projet lui est transmis avant le chargement de la page.
fn spawn_webview(app: &AppHandle, label: &str, root: Option<&str>) -> Result<Webview> {
    let window = app
        .get_window(WINDOW)
        .ok_or_else(|| Error::msg("fenêtre principale introuvable"))?;
    let init = format!(
        "window.__IDEUH_TAB__ = {};",
        serde_json::json!({ "label": label, "project": root })
    );
    let builder = WebviewBuilder::new(label, WebviewUrl::App("index.html".into()))
        .initialization_script(&init)
        .auto_resize();
    let size = window.inner_size().map_err(|e| Error::msg(e.to_string()))?;
    let view = window
        .add_child(builder, LogicalPosition::new(0.0, 0.0), size)
        .map_err(|e| Error::msg(format!("onglet : {e}")))?;
    // Sous Linux, sous la couche où les pages web sont posées à position absolue.
    crate::browser::adopt_tab_view(&view);
    Ok(view)
}

/// Démarrage : fenêtre principale (plein écran, au premier plan), onglets enregistrés et
/// projet passé en argument ; seule la vue de l'onglet actif est créée.
pub fn create_window(app: &AppHandle) -> Result<()> {
    let window = tauri::window::WindowBuilder::new(app, WINDOW)
        .title("IDEuh")
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 560.0)
        .decorations(false)
        .maximized(true)
        .focused(true)
        .build()
        .map_err(|e| Error::msg(format!("fenêtre : {e}")))?;
    let saved: Saved = saved_file(app)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut roots: Vec<String> = Vec::new();
    for r in saved.roots {
        if Path::new(&r).is_dir() && !roots.contains(&r) {
            roots.push(r);
        }
    }
    let mut active = saved.active.min(roots.len().saturating_sub(1));
    // Premier lancement avec onglets : le dernier projet ouvert (comme avant).
    if roots.is_empty() {
        roots.extend(crate::project::recents(app).into_iter().take(1));
    }
    if let Some(arg) = crate::project::startup_project()
        .and_then(|p| PathBuf::from(p).canonical().ok())
        .map(|p| p.slash())
    {
        active = match roots.iter().position(|r| r == &arg) {
            Some(i) => i,
            None => {
                roots.push(arg);
                roots.len() - 1
            }
        };
    }
    let state = app.state::<TabState>();
    let mut inner = state.0.lock().unwrap();
    if roots.is_empty() {
        inner.tabs.push(Tab {
            label: "tab-1".into(),
            root: None,
            loaded: false,
        });
        inner.next = 1;
    }
    for r in roots {
        inner.next += 1;
        let label = format!("tab-{}", inner.next);
        inner.tabs.push(Tab {
            label,
            root: Some(r),
            loaded: false,
        });
    }
    let first = inner.tabs[active.min(inner.tabs.len() - 1)].clone();
    spawn_webview(app, &first.label, first.root.as_deref())?;
    if let Some(t) = inner.tabs.iter_mut().find(|t| t.label == first.label) {
        t.loaded = true;
    }
    inner.active = first.label;
    save(app, &inner);
    let _ = window.set_focus();
    Ok(())
}

/// Projet d'une vue (appelé à l'ouverture d'un projet dans un onglet).
pub fn set_root(app: &AppHandle, label: &str, root: &Path) {
    let state = app.state::<TabState>();
    let mut inner = state.0.lock().unwrap();
    if let Some(t) = inner.tabs.iter_mut().find(|t| t.label == label) {
        t.root = Some(root.slash());
    }
    changed(app, &inner);
}

/// Projet ouvert dans un onglet.
pub fn root_of(app: &AppHandle, label: &str) -> Option<PathBuf> {
    app.state::<TabState>()
        .0
        .lock()
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.label == label)
        .and_then(|t| t.root.as_ref().map(PathBuf::from))
}

/// Projets ouverts dans des onglets.
pub fn roots(app: &AppHandle) -> Vec<PathBuf> {
    app.state::<TabState>()
        .0
        .lock()
        .unwrap()
        .tabs
        .iter()
        .filter_map(|t| t.root.as_ref().map(PathBuf::from))
        .collect()
}

/// Vues où un projet est ouvert : ses onglets et leurs fenêtres détachées de nœuds
/// (`node-<onglet>-<graphe>`).
fn labels_of(app: &AppHandle, root: &Path) -> Vec<String> {
    let tabs: Vec<String> = app
        .state::<TabState>()
        .0
        .lock()
        .unwrap()
        .tabs
        .iter()
        .filter(|t| t.loaded && t.root.as_deref().is_some_and(|r| Path::new(r) == root))
        .map(|t| t.label.clone())
        .collect();
    let detached = app.webviews().into_keys().filter(|l| {
        tabs.iter().any(|t| {
            l.strip_prefix("node-")
                .is_some_and(|rest| rest.starts_with(&format!("{t}-")))
        })
    });
    detached.chain(tabs.iter().cloned()).collect()
}

/// Événement propre à un projet : seulement aux onglets de ce projet (les identifiants de
/// graphes, chemins, tâches n'ont de sens que là).
pub fn emit_project<S: Serialize + Clone>(app: &AppHandle, root: &Path, event: &str, payload: S) {
    for label in labels_of(app, root) {
        let _ = app.emit_to(tauri::EventTarget::webview(label), event, payload.clone());
    }
}

fn activate(app: &AppHandle, label: &str) -> Result<()> {
    let state = app.state::<TabState>();
    let mut inner = state.0.lock().unwrap();
    let Some(tab) = inner.tabs.iter().find(|t| t.label == label).cloned() else {
        return Err(Error::msg("onglet inconnu"));
    };
    if !tab.loaded {
        spawn_webview(app, &tab.label, tab.root.as_deref())?;
        if let Some(t) = inner.tabs.iter_mut().find(|t| t.label == label) {
            t.loaded = true;
        }
    }
    for t in inner.tabs.iter().filter(|t| t.loaded && t.label != label) {
        if let Some(w) = app.get_webview(&t.label) {
            let _ = w.hide();
        }
        crate::browser::hide_for_tab(app, &t.label);
    }
    if let Some(w) = app.get_webview(label) {
        let _ = w.show();
        let _ = w.set_focus();
    }
    inner.active = label.to_string();
    changed(app, &inner);
    Ok(())
}

/// Met au premier plan l'onglet d'un projet (une question de Claude l'attend).
pub fn focus_root(app: &AppHandle, root: &Path) {
    let label = app
        .state::<TabState>()
        .0
        .lock()
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.root.as_deref().is_some_and(|r| Path::new(r) == root))
        .map(|t| t.label.clone());
    if let Some(label) = label {
        let _ = activate(app, &label);
    }
}

#[tauri::command]
pub fn tabs_list(app: AppHandle) -> TabsInfo {
    info(&app.state::<TabState>().0.lock().unwrap())
}

/// Nouvel onglet : sur un projet (déjà ouvert : son onglet est activé), ou vide (accueil).
#[tauri::command]
pub fn tab_new(path: Option<String>, app: AppHandle) -> Result<String> {
    open_folder(&app, path.map(PathBuf::from).as_deref())
}

/// Seconde invocation d'`ideuh` : ouvre le dossier demandé (ajouté aux récents) et met la
/// fenêtre au premier plan, dé-réduite.
pub fn handle_second_instance(app: &AppHandle, argv: &[String], cwd: &Path) {
    if let Some(dir) = crate::project::folder_from_args(argv, cwd) {
        match open_folder(app, Some(&dir)) {
            Ok(_) => {
                if let Ok(root) = dir.canonical() {
                    let _ = crate::project::push_recent(app, &root);
                }
            }
            Err(e) => eprintln!("[ideuh] ouverture de {} : {e}", dir.display()),
        }
    }
    if let Some(w) = app.get_window(WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Ouvre un dossier en onglet (activé s'il est déjà ouvert), ou un onglet vide sans dossier.
/// Partagé entre `tab_new` et l'instance unique.
pub fn open_folder(app: &AppHandle, path: Option<&Path>) -> Result<String> {
    let root = match path {
        Some(p) => Some(p.canonical()?.slash()),
        None => None,
    };
    let label = {
        let state = app.state::<TabState>();
        let mut inner = state.0.lock().unwrap();
        if let Some(r) = &root
            && let Some(t) = inner.tabs.iter().find(|t| t.root.as_ref() == Some(r))
        {
            t.label.clone()
        } else {
            inner.next += 1;
            let label = format!("tab-{}", inner.next);
            inner.tabs.push(Tab {
                label: label.clone(),
                root,
                loaded: false,
            });
            label
        }
    };
    activate(app, &label)?;
    Ok(label)
}

/// Ce qui tourne encore dans un onglet (à confirmer avant de le fermer) : graphes,
/// intégration, commandes des terminaux, sessions Claude.
#[tauri::command]
pub fn tab_busy(label: String, app: AppHandle) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(root) = root_of(&app, &label) {
        for title in crate::scheduler::running_graphs(&root) {
            out.push(format!("graphe « {title} »"));
        }
        if crate::integration::is_processing(&root) {
            out.push("intégration du run".into());
        }
    }
    for name in app.state::<crate::pty::PtyManager>().busy(&label) {
        out.push(if name == "claude" {
            "session Claude".into()
        } else {
            format!("terminal : {name}")
        });
    }
    out
}

/// Icône d'un projet ouvert ou récent (logo du dépôt), en data URL ; `None` sans icône.
#[tauri::command]
pub fn project_icon(path: String, app: AppHandle) -> Option<String> {
    use base64::Engine;
    let root = PathBuf::from(&path);
    let known = roots(&app).contains(&root) || crate::project::recents(&app).contains(&path);
    if !known {
        return None;
    }
    const CANDIDATES: [&str; 16] = [
        "icon.svg",
        "icon.png",
        ".idea/icon.svg",
        ".idea/icon.png",
        "public/favicon.svg",
        "public/favicon.png",
        "static/favicon.svg",
        "static/favicon.png",
        "src-tauri/icons/128x128.png",
        "src-tauri/icons/icon.png",
        "assets/icon.png",
        "assets/logo.png",
        "logo.svg",
        "logo.png",
        "public/favicon.ico",
        "favicon.ico",
    ];
    CANDIDATES.iter().find_map(|c| {
        let file = root.join(c);
        let meta = std::fs::metadata(&file).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 512 * 1024 {
            return None;
        }
        let mime = match c.rsplit('.').next() {
            Some("svg") => "image/svg+xml",
            Some("ico") => "image/x-icon",
            _ => "image/png",
        };
        let bytes = std::fs::read(&file).ok()?;
        Some(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    })
}

#[tauri::command]
pub fn tab_activate(label: String, app: AppHandle) -> Result<()> {
    activate(&app, &label)
}

/// Ferme un onglet : ses terminaux, sessions, serveurs de langage et débogueurs s'arrêtent
/// (les graphes de son projet continuent). Le dernier onglet laisse place à l'accueil.
#[tauri::command]
pub fn tab_close(label: String, app: AppHandle) -> Result<()> {
    let (tab, next) = {
        let state = app.state::<TabState>();
        let mut inner = state.0.lock().unwrap();
        let Some(i) = inner.tabs.iter().position(|t| t.label == label) else {
            return Ok(());
        };
        let tab = inner.tabs.remove(i);
        if inner.tabs.is_empty() {
            inner.next += 1;
            let label = format!("tab-{}", inner.next);
            inner.tabs.push(Tab {
                label,
                root: None,
                loaded: false,
            });
        }
        let next = if inner.active == label {
            inner.tabs[i.min(inner.tabs.len() - 1)].label.clone()
        } else {
            inner.active.clone()
        };
        save(&app, &inner);
        (tab, next)
    };
    // Hors du verrou : le ménage consulte les onglets restants.
    crate::project::closed(&app, &tab.label, tab.root.as_deref().map(Path::new));
    crate::browser::close_for_tab(&app, &tab.label);
    if let Some(w) = app.get_webview(&tab.label) {
        let _ = w.close();
    }
    crate::mcp::announce(&app, &roots(&app));
    activate(&app, &next)
}

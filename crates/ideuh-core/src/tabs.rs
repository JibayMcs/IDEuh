//! Onglets de projets : la fenêtre principale contient une vue web par projet ouvert, comme
//! les onglets d'un navigateur. Seul l'onglet actif est affiché ; les autres continuent de
//! tourner (terminaux, sessions Claude, graphes). Un onglet restauré au lancement ne crée sa
//! vue qu'à sa première activation. Les événements propres à un projet ne vont qu'aux vues
//! de ce projet (`emit_project`).
//!
//! Ce module tient l'état des onglets ; l'interface qui crée et montre les vues est derrière
//! `core::Views`, les commandes dans `commands/tabs.rs`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::core::{Core, CoreEvent, ProjectEvent, WorkspaceId};
use crate::error::{Error, Result};
use crate::platform::Canonicalize;
use crate::platform::Slash;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub label: WorkspaceId,
    /// Projet ouvert dans l'onglet (aucun : écran d'accueil).
    pub root: Option<String>,
    /// Vue web créée (un onglet restauré n'en a pas avant d'être activé).
    pub loaded: bool,
}

/// Onglet global : une page web de la fenêtre, indépendante des projets (voir browser.rs),
/// affichée sous la barre des onglets quel que soit le projet actif.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTab {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabsInfo {
    pub tabs: Vec<Tab>,
    pub active: WorkspaceId,
    /// Onglets globaux, dans l'ordre de la barre.
    pub web: Vec<WebTab>,
    /// Onglet global affiché par-dessus le projet actif (aucun : le projet).
    pub active_web: Option<String>,
}

#[derive(Default)]
struct Inner {
    tabs: Vec<Tab>,
    active: WorkspaceId,
    next: u32,
    web: Vec<WebTab>,
    active_web: Option<String>,
}

impl Inner {
    /// Ajoute un onglet, sans créer sa vue.
    fn add(&mut self, root: Option<String>) -> WorkspaceId {
        self.next += 1;
        let label = WorkspaceId::tab(self.next);
        self.tabs.push(Tab {
            label: label.clone(),
            root,
            loaded: false,
        });
        label
    }

    fn mark_loaded(&mut self, label: &WorkspaceId) {
        if let Some(t) = self.tabs.iter_mut().find(|t| &t.label == label) {
            t.loaded = true;
        }
    }
}

#[derive(Default, Clone)]
pub struct TabState(Arc<Mutex<Inner>>);

impl TabState {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }
}

/// Onglets enregistrés : projets ouverts, onglets globaux et onglet actif, rouverts au
/// lancement suivant.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Saved {
    roots: Vec<String>,
    active: usize,
    #[serde(default)]
    web: Vec<WebTab>,
    #[serde(default)]
    active_web: Option<String>,
}

/// Onglets globaux valides d'un fichier enregistré (adresse http(s), identifiant sûr, sans
/// doublon), et l'actif s'il en fait partie.
fn restored_web(saved: Vec<WebTab>, active: Option<String>) -> (Vec<WebTab>, Option<String>) {
    let mut web: Vec<WebTab> = Vec::new();
    for tab in saved {
        let ok = crate::web_page::checked_id(&tab.id).is_ok() && crate::web_page::parse_url(&tab.url).is_ok();
        if ok && !web.iter().any(|w| w.id == tab.id) {
            web.push(tab);
        }
    }
    let active = active.filter(|a| web.iter().any(|w| &w.id == a));
    (web, active)
}

/// Nouvel ordre des onglets globaux : ceux de `ids` d'abord, dans cet ordre, puis les autres.
fn reordered(web: &[WebTab], ids: &[String]) -> Vec<WebTab> {
    let mut out: Vec<WebTab> =
        ids.iter()
            .filter_map(|id| web.iter().find(|w| &w.id == id))
            .fold(Vec::new(), |mut acc, w| {
                if !acc.contains(w) {
                    acc.push(w.clone());
                }
                acc
            });
    out.extend(web.iter().filter(|w| !ids.contains(&w.id)).cloned());
    out
}

fn saved_file(core: &Core) -> Option<PathBuf> {
    let dir = core.paths.config_dir().ok()?;
    std::fs::create_dir_all(dir).ok()?;
    Some(dir.join("tabs.json"))
}

fn save(core: &Core, inner: &Inner) {
    let roots: Vec<String> = inner.tabs.iter().filter_map(|t| t.root.clone()).collect();
    let active = inner
        .tabs
        .iter()
        .filter(|t| t.root.is_some())
        .position(|t| t.label == inner.active)
        .unwrap_or(0);
    let saved = Saved {
        roots,
        active,
        web: inner.web.clone(),
        active_web: inner.active_web.clone(),
    };
    if let Some(file) = saved_file(core) {
        let _ = std::fs::write(file, serde_json::to_string_pretty(&saved).unwrap_or_default());
    }
}

fn info(inner: &Inner) -> TabsInfo {
    TabsInfo {
        tabs: inner.tabs.clone(),
        active: inner.active.clone(),
        web: inner.web.clone(),
        active_web: inner.active_web.clone(),
    }
}

fn changed(core: &Core, inner: &Inner) {
    save(core, inner);
    core.emit(CoreEvent::TabsChanged(info(inner)));
}

/// Démarrage, la fenêtre principale créée : onglets enregistrés et projet passé en argument ;
/// seule la vue de l'onglet actif est créée. La fenêtre passe au premier plan.
pub fn restore(core: &Core) -> Result<()> {
    let saved: Saved = saved_file(core)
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
        roots.extend(crate::project::recents(core).into_iter().take(1));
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
    let mut inner = core.tabs.lock();
    (inner.web, inner.active_web) = restored_web(saved.web, saved.active_web);
    if roots.is_empty() {
        inner.add(None);
    }
    for r in roots {
        inner.add(Some(r));
    }
    let first = inner.tabs[active.min(inner.tabs.len() - 1)].clone();
    core.host.open_workspace(&first.label, first.root.as_deref())?;
    inner.mark_loaded(&first.label);
    inner.active = first.label;
    save(core, &inner);
    core.host.raise_window();
    Ok(())
}

/// Projet d'une vue (appelé à l'ouverture d'un projet dans un onglet).
pub fn set_root(core: &Core, label: &WorkspaceId, root: &Path) {
    let mut inner = core.tabs.lock();
    if let Some(t) = inner.tabs.iter_mut().find(|t| &t.label == label) {
        t.root = Some(root.slash());
    }
    changed(core, &inner);
}

/// Projet ouvert dans un onglet.
pub fn root_of(core: &Core, label: &WorkspaceId) -> Option<PathBuf> {
    let inner = core.tabs.lock();
    let tab = inner.tabs.iter().find(|t| &t.label == label)?;
    tab.root.as_ref().map(PathBuf::from)
}

/// Projets ouverts dans des onglets.
pub fn roots(core: &Core) -> Vec<PathBuf> {
    let inner = core.tabs.lock();
    inner
        .tabs
        .iter()
        .filter_map(|t| t.root.as_ref().map(PathBuf::from))
        .collect()
}

/// Onglets chargés où un projet est ouvert (destinataires de ses événements ; l'interface y
/// ajoute leurs fenêtres détachées).
pub fn loaded_on(core: &Core, root: &Path) -> Vec<WorkspaceId> {
    let inner = core.tabs.lock();
    inner
        .tabs
        .iter()
        .filter(|t| t.loaded && t.root.as_deref().is_some_and(|r| Path::new(r) == root))
        .map(|t| t.label.clone())
        .collect()
}

/// Événement propre à un projet : seulement aux onglets de ce projet (les identifiants de
/// graphes, chemins, tâches n'ont de sens que là).
pub fn emit_project(core: &Core, root: &Path, event: ProjectEvent) {
    core.emit(CoreEvent::Project {
        root: root.to_path_buf(),
        event,
    });
}

/// Onglets chargés à masquer : tous sauf l'actif (un seul onglet de projet visible à la fois).
fn to_hide<'a>(tabs: &'a [Tab], active: &WorkspaceId) -> Vec<&'a WorkspaceId> {
    tabs.iter()
        .filter(|t| t.loaded && &t.label != active)
        .map(|t| &t.label)
        .collect()
}

/// Remet l'affichage d'accord avec l'onglet actif, à appeler après tout ce qui peut réafficher
/// les vues (`Window::show` sous Linux : `gtk_widget_show_all` sur la fenêtre, donc sur les
/// vues d'onglets rangées dans la couche GTK, même masquées).
fn settle(core: &Core) {
    let inner = core.tabs.lock();
    for label in to_hide(&inner.tabs, &inner.active) {
        core.host.hide_workspace(label);
        core.host.hide_pages_of(label);
    }
    core.host.hide_global_pages(inner.active_web.as_deref());
}

/// Affiche un onglet de projet ; sa vue est créée à sa première activation.
pub fn activate(core: &Core, label: &WorkspaceId) -> Result<()> {
    let mut inner = core.tabs.lock();
    let Some(tab) = inner.tabs.iter().find(|t| &t.label == label).cloned() else {
        return Err(Error::msg("onglet inconnu"));
    };
    if !tab.loaded {
        core.host.open_workspace(&tab.label, tab.root.as_deref())?;
        inner.mark_loaded(label);
    }
    for other in to_hide(&inner.tabs, label) {
        core.host.hide_workspace(other);
        core.host.hide_pages_of(other);
    }
    core.host.show_workspace(label);
    // Le projet reprend toute la zone : plus d'onglet global par-dessus.
    inner.active_web = None;
    core.host.hide_global_pages(None);
    inner.active = label.clone();
    changed(core, &inner);
    Ok(())
}

/// Nouvel ordre des onglets de projet (glisser-déposer dans la barre) : ceux de `labels` d'abord,
/// dans cet ordre, puis les autres. L'ordre est enregistré pour le lancement suivant.
pub fn reorder(core: &Core, labels: &[WorkspaceId]) {
    let mut inner = core.tabs.lock();
    inner.tabs.sort_by_key(|t| {
        let position = labels.iter().position(|l| l == &t.label);
        position.unwrap_or(usize::MAX)
    });
    changed(core, &inner);
}

/// Onglets de projet dont la vue existe (destinataires des changements d'un onglet global).
pub fn loaded_labels(core: &Core) -> Vec<WorkspaceId> {
    let inner = core.tabs.lock();
    inner
        .tabs
        .iter()
        .filter(|t| t.loaded)
        .map(|t| t.label.clone())
        .collect()
}

/// Adresse ou titre d'un onglet global changé par la navigation : enregistré pour le
/// lancement suivant (les interfaces le reçoivent par `web:changed`).
pub fn web_changed(core: &Core, id: &str, url: Option<&str>, title: Option<&str>) {
    let mut inner = core.tabs.lock();
    let Some(tab) = inner.web.iter_mut().find(|w| w.id == id) else {
        return;
    };
    let url = url.filter(|u| crate::web_page::parse_url(u).is_ok());
    let before = tab.clone();
    if let Some(url) = url {
        tab.url = url.to_string();
    }
    if let Some(title) = title {
        tab.title = Some(title.to_string()).filter(|t| !t.trim().is_empty());
    }
    if *tab != before {
        save(core, &inner);
    }
}

/// Ouvre (s'il n'existe pas) et affiche un onglet global, par-dessus le projet actif.
pub fn web_open(core: &Core, id: String, url: &str, title: Option<String>) -> Result<()> {
    crate::web_page::checked_id(&id)?;
    let url = crate::web_page::parse_url(url)?.to_string();
    let mut inner = core.tabs.lock();
    if !inner.web.iter().any(|w| w.id == id) {
        inner.web.push(WebTab {
            id: id.clone(),
            url,
            title: title.filter(|t| !t.trim().is_empty()),
        });
    }
    core.host.hide_global_pages(Some(&id));
    inner.active_web = Some(id);
    changed(core, &inner);
    Ok(())
}

/// Retire un onglet global : sa vue est fermée, sauf `keep` (page déplacée vers un onglet de
/// l'éditeur ou le panneau, qui garde sa vue et sa session). Le projet reprend la zone.
pub fn web_close(core: &Core, id: &str, keep: bool) -> Result<()> {
    crate::web_page::checked_id(id)?;
    {
        let mut inner = core.tabs.lock();
        inner.web.retain(|w| w.id != id);
        if inner.active_web.as_deref() == Some(id) {
            inner.active_web = None;
        }
        changed(core, &inner);
    }
    if !keep {
        core.host.close_page(id);
    }
    Ok(())
}

/// Nouvel ordre des onglets globaux (glisser-déposer dans la barre).
pub fn web_reorder(core: &Core, ids: &[String]) {
    let mut inner = core.tabs.lock();
    inner.web = reordered(&inner.web, ids);
    changed(core, &inner);
}

/// Met au premier plan l'onglet d'un projet (une question de Claude l'attend).
pub fn focus_root(core: &Core, root: &Path) {
    let label = core
        .tabs
        .lock()
        .tabs
        .iter()
        .find(|t| t.root.as_deref().is_some_and(|r| Path::new(r) == root))
        .map(|t| t.label.clone());
    if let Some(label) = label {
        let _ = activate(core, &label);
    }
}

pub fn list(core: &Core) -> TabsInfo {
    info(&core.tabs.lock())
}

/// Seconde invocation d'`ideuh` : ouvre le dossier demandé (ajouté aux récents) et met la
/// fenêtre au premier plan, dé-réduite.
pub fn handle_second_instance(core: &Core, argv: &[String], cwd: &Path) {
    if let Some(dir) = crate::project::folder_from_args(argv, cwd) {
        match open_folder(core, Some(&dir)) {
            Ok(_) => {
                if let Ok(root) = dir.canonical() {
                    let _ = crate::project::push_recent(core, &root);
                }
            }
            Err(e) => eprintln!("[ideuh] ouverture de {} : {e}", dir.display()),
        }
    }
    if core.host.show_window() {
        // `show` fait un `show_all` GTK (tao) : il réaffiche aussi les vues masquées.
        settle(core);
        // Avec un horodatage que mutter accepte (voir focus.rs).
        core.host.raise_window();
    }
}

/// Ouvre un dossier en onglet (activé s'il est déjà ouvert), ou un onglet vide sans dossier.
/// Partagé entre la commande `tab_new` et l'instance unique.
pub fn open_folder(core: &Core, path: Option<&Path>) -> Result<WorkspaceId> {
    let root = match path {
        Some(p) => Some(p.canonical()?.slash()),
        None => None,
    };
    let label = {
        let mut inner = core.tabs.lock();
        if let Some(r) = &root
            && let Some(t) = inner.tabs.iter().find(|t| t.root.as_ref() == Some(r))
        {
            t.label.clone()
        } else {
            inner.add(root)
        }
    };
    activate(core, &label)?;
    Ok(label)
}

/// Ce qui tourne encore dans un onglet (à confirmer avant de le fermer) : graphes,
/// intégration, commandes des terminaux, sessions Claude.
pub fn busy(core: &Core, label: &WorkspaceId) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(root) = root_of(core, label) {
        for title in crate::scheduler::running_graphs(&root) {
            out.push(format!("graphe « {title} »"));
        }
        if crate::integration::is_processing(&root) {
            out.push("intégration du run".into());
        }
    }
    for name in core.pty.busy(label) {
        let session = core.assistants.session_label(&name);
        out.push(session.unwrap_or_else(|| format!("terminal : {name}")));
    }
    out
}

/// Icône d'un projet ouvert ou récent (logo du dépôt), en data URL ; `None` sans icône.
pub fn project_icon(core: &Core, path: &str) -> Option<String> {
    use base64::Engine;
    let (mime, bytes) = project_icon_data(core, path)?;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{data}"))
}

/// Comme [`project_icon`] : le type MIME de l'image et ses octets.
pub fn project_icon_data(core: &Core, path: &str) -> Option<(&'static str, Vec<u8>)> {
    let root = PathBuf::from(path);
    let known = roots(core).contains(&root) || crate::project::recents(core).iter().any(|r| r == path);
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
        Some((mime, std::fs::read(&file).ok()?))
    })
}

/// Ferme un onglet : ses terminaux, sessions, serveurs de langage et débogueurs s'arrêtent
/// (les graphes de son projet continuent). Le dernier onglet laisse place à l'accueil.
pub fn close(core: &Core, label: &WorkspaceId) -> Result<()> {
    let (tab, next) = {
        let mut inner = core.tabs.lock();
        let Some(i) = inner.tabs.iter().position(|t| &t.label == label) else {
            return Ok(());
        };
        let tab = inner.tabs.remove(i);
        if inner.tabs.is_empty() {
            inner.add(None);
        }
        let next = if &inner.active == label {
            inner.tabs[i.min(inner.tabs.len() - 1)].label.clone()
        } else {
            inner.active.clone()
        };
        save(core, &inner);
        (tab, next)
    };
    // Hors du verrou : le ménage consulte les onglets restants.
    crate::project::closed(core, &tab.label, tab.root.as_deref().map(Path::new));
    core.host.close_pages_of(&tab.label);
    core.host.close_workspace(&tab.label);
    crate::mcp::announce(core, &roots(core));
    crate::lease::release_closed(&roots(core));
    activate(core, &next)
}

/// Interface d'une vue rechargée (Ctrl+R, HMR) : elle a perdu ses terminaux, ses sessions et
/// ses pages web, arrêtés pour ne laisser aucun processus orphelin.
pub fn reloaded(core: &Core, label: &WorkspaceId) {
    core.pty.kill_owned(label);
    core.lsp.kill_owned(label);
    core.dap.kill_owned(label);
    core.host.close_pages_of(label);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_tab_stays_visible() {
        let tab = |l: &str, loaded| Tab {
            label: l.into(),
            root: None,
            loaded,
        };
        let tabs = [tab("tab-1", true), tab("tab-2", true), tab("tab-3", false)];
        let (first, second) = (WorkspaceId::tab(1), WorkspaceId::tab(2));
        assert_eq!(to_hide(&tabs, &second), vec![&first]);
        assert_eq!(to_hide(&tabs, &first), vec![&second]);
    }

    fn web(id: &str, url: &str) -> WebTab {
        WebTab {
            id: id.into(),
            url: url.into(),
            title: None,
        }
    }

    #[test]
    fn saved_web_tabs_are_checked() {
        let (tabs, active) = restored_web(
            vec![
                web("p1", "https://example.com/"),
                web("p1", "https://autre.test/"),
                web("../x", "https://example.com/"),
                web("p2", "file:///etc/passwd"),
                web("p3", "http://localhost:3000/"),
            ],
            Some("p2".into()),
        );
        assert_eq!(
            tabs,
            vec![web("p1", "https://example.com/"), web("p3", "http://localhost:3000/")]
        );
        // L'onglet actif écarté n'est pas restauré.
        assert_eq!(active, None);
        let (_, active) = restored_web(vec![web("p3", "https://example.com/")], Some("p3".into()));
        assert_eq!(active.as_deref(), Some("p3"));
    }

    #[test]
    fn saved_tabs_read_older_files() {
        // Fichier d'avant les onglets globaux : aucun onglet global.
        let saved: Saved = serde_json::from_str(r#"{"roots":["/a"],"active":0}"#).unwrap();
        assert!(saved.web.is_empty() && saved.active_web.is_none());
        let saved: Saved = serde_json::from_str(
            r#"{"roots":[],"active":0,"web":[{"id":"p1","url":"https://example.com/"}],"activeWeb":"p1"}"#,
        )
        .unwrap();
        assert_eq!(saved.web, vec![web("p1", "https://example.com/")]);
        assert_eq!(saved.active_web.as_deref(), Some("p1"));
    }

    #[test]
    fn web_tabs_reorder() {
        let all = [
            web("a", "https://a.test/"),
            web("b", "https://b.test/"),
            web("c", "https://c.test/"),
        ];
        let ids = |tabs: Vec<WebTab>| tabs.into_iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!(ids(reordered(&all, &["c".into(), "a".into()])), ["c", "a", "b"]);
        // Identifiants inconnus ou répétés ignorés : aucun onglet perdu ni dupliqué.
        assert_eq!(
            ids(reordered(&all, &["x".into(), "b".into(), "b".into()])),
            ["b", "a", "c"]
        );
    }
    /// Vie des onglets sans interface réelle : une vue par onglet activé, une seule visible.
    #[test]
    fn tabs_live_without_a_real_interface() {
        let base = std::env::temp_dir().join(format!("ideuh-tabs-{}", uuid::Uuid::new_v4()));
        let dir = base.join("projet");
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonical().unwrap();
        let (core, host) = crate::core::testing::core_in(&base);

        let first = open_folder(&core, None).unwrap();
        assert_eq!(first, WorkspaceId::tab(1));
        host.take_calls();
        let second = open_folder(&core, Some(&dir)).unwrap();
        assert_eq!(
            host.take_calls(),
            [
                format!("open tab-2 {}", root.slash()),
                "hide tab-1".into(),
                "hide-pages tab-1".into(),
                "show tab-2".into(),
                "hide-global -".into(),
            ]
        );
        // Dossier déjà ouvert : le même onglet, sans nouvelle vue.
        assert_eq!(open_folder(&core, Some(&dir)).unwrap(), second);
        assert!(!host.take_calls().iter().any(|c| c.starts_with("open")));
        assert_eq!(roots(&core), std::slice::from_ref(&root));
        assert_eq!(loaded_on(&core, &root), std::slice::from_ref(&second));
        assert!(host.take_events().iter().all(|e| e.name() == "tabs:changed"));

        close(&core, &second).unwrap();
        assert_eq!(
            host.take_calls(),
            ["close-pages tab-2", "close tab-2", "show tab-1", "hide-global -"]
        );
        assert!(roots(&core).is_empty() && list(&core).active == first);
        crate::test_util::remove_dir(base);
    }
}

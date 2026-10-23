//! Pages web natives : une vue web Tauri enfant de la fenêtre principale, posée sur une zone
//! de l'interface (onglet global de la fenêtre, onglet de l'éditeur ou panneau latéral).
//! Contrairement à une iframe, elle n'est soumise ni à `X-Frame-Options` ni à l'isolation des
//! extensions.
//!
//! Sécurité : la page est distante, donc hors de toute capacité Tauri. Dans Tauri 2, une origine
//! distante (http/https) n'accède à l'IPC que si une capacité la déclare dans `remote.urls` :
//! aucune capacité du dossier capabilities n'a d'entrée `remote` (gardé par un test de
//! `src/lib/browser.test.ts`), ses commandes IPC sont donc refusées.
//! Seules les adresses http et https sont chargées, au départ comme en navigation. Les
//! cookies vivent dans un dossier de données propre (`web-pages`), séparé de l'interface.
//!
//! Chaque vue s'appelle `web-<id>`, l'identifiant étant unique et stable (il est enregistré).
//! Une page appartient soit à l'onglet de projet qui l'affiche (onglet de l'éditeur, panneau
//! latéral), qui reçoit ses changements (`web:changed`) et la ferme avec lui, soit à toute la
//! fenêtre (onglet global, voir `tabs.rs`) : tous les onglets reçoivent alors ses changements.
//! Changer une page d'emplacement ne change que son propriétaire et son rectangle : la même vue
//! est replacée, sans rechargement ni perte de session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Emitter, EventTarget, LogicalPosition, LogicalSize, Manager, Url, Webview, WebviewUrl};

use crate::error::{Error, Result};

const WINDOW: &str = "main";
const PREFIX: &str = "web-";

/// Erreur de `web_open` quand la vue ne peut pas être posée sur l'interface (Linux : couche GTK
/// introuvable). L'interface la reconnaît pour l'expliquer dans la langue de l'utilisateur.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const LAYER_ERROR: &str = "web-layer-unavailable";

/// Propriétaire de chaque page ouverte : l'onglet de projet, ou aucun pour un onglet global.
#[derive(Default)]
pub struct WebOwners(Mutex<HashMap<String, Option<String>>>);

fn set_owner(app: &AppHandle, id: &str, owner: Option<String>) {
    app.state::<WebOwners>().0.lock().unwrap().insert(id.to_string(), owner);
}

fn owner_of(app: &AppHandle, id: &str) -> Option<Option<String>> {
    app.state::<WebOwners>().0.lock().unwrap().get(id).cloned()
}

/// Pages retenues par `keep` (identifiant, propriétaire), retirées de la table si `forget`.
fn pages_where(app: &AppHandle, keep: impl Fn(&str, Option<&str>) -> bool, forget: bool) -> Vec<String> {
    let state = app.state::<WebOwners>();
    let mut owners = state.0.lock().unwrap();
    let ids: Vec<String> = owners
        .iter()
        .filter(|(id, owner)| keep(id, owner.as_deref()))
        .map(|(id, _)| id.clone())
        .collect();
    if forget {
        for id in &ids {
            owners.remove(id);
        }
    }
    ids
}

/// Rectangle en pixels CSS de l'interface, dans le repère de la vue qui l'a mesuré.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Taille de la zone d'affichage de l'interface en pixels CSS (`innerWidth`, `innerHeight`).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Changed {
    id: String,
    url: Option<String>,
    title: Option<String>,
    loading: Option<bool>,
}

/// Adresse à charger : http ou https, avec un hôte et sans identifiants incorporés.
pub fn parse_url(raw: &str) -> Result<Url> {
    let raw = raw.trim();
    let url = Url::parse(raw).map_err(|_| Error::msg(format!("adresse invalide : {raw}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::msg(format!(
            "seules les adresses http et https sont permises : {raw}"
        )));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(Error::msg(format!("adresse sans hôte : {raw}")));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::msg("adresse avec identifiants refusée"));
    }
    Ok(url)
}

/// Navigation permise dans la vue : `about:blank` (page vide) et les adresses qu'accepte
/// `parse_url` (http ou https, avec un hôte, sans identifiants). Tout le reste (`file:`,
/// `javascript:`, schémas d'application) est bloqué.
pub fn navigation_allowed(url: &Url) -> bool {
    url.as_str() == "about:blank" || parse_url(url.as_str()).is_ok()
}

/// Ce qu'on fait d'une demande de nouvelle fenêtre d'une page (`window.open`, `target=_blank`).
#[derive(Debug, PartialEq, Eq)]
pub enum NewWindow {
    /// Adresse http(s) : chargée dans la même vue. Jamais dans le navigateur du système sans
    /// geste de l'utilisateur (une page pourrait sinon y ouvrir des onglets à volonté).
    SameView(Url),
    /// Tout le reste (schéma interne, `javascript:`, `file:`…) : refusé.
    Deny,
}

/// Décision pour une nouvelle fenêtre : jamais une fenêtre d'IDEuh, qui échapperait au filtre
/// de navigation de la vue.
pub fn new_window_decision(url: &Url) -> NewWindow {
    match parse_url(url.as_str()) {
        Ok(url) => NewWindow::SameView(url),
        Err(_) => NewWindow::Deny,
    }
}

/// Identifiant d'une page : lettres, chiffres, `-` et `_` (il entre dans le nom de la vue).
pub fn checked_id(id: &str) -> Result<&str> {
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(Error::msg(format!("identifiant de page invalide : {id}")));
    }
    Ok(id)
}

fn label_of(id: &str) -> String {
    format!("{PREFIX}{id}")
}

/// Rectangle en pixels logiques de la fenêtre : le zoom de l'interface (pixels CSS ≠ pixels
/// logiques) se déduit du rapport entre la taille de la fenêtre et celle de la page.
pub fn scale_rect(
    rect: Rect,
    window: (f64, f64),
    viewport: Viewport,
) -> Option<(LogicalPosition<f64>, LogicalSize<f64>)> {
    if viewport.width < 1.0 || viewport.height < 1.0 {
        return None;
    }
    let (sx, sy) = (window.0 / viewport.width, window.1 / viewport.height);
    let (x, y) = ((rect.x * sx).round().max(0.0), (rect.y * sy).round().max(0.0));
    let (w, h) = ((rect.width * sx).round(), (rect.height * sy).round());
    if !(w >= 1.0 && h >= 1.0) {
        return None;
    }
    Some((LogicalPosition::new(x, y), LogicalSize::new(w, h)))
}

/// Changement d'une page : à l'onglet qui la possède, ou à tous pour un onglet global (dont
/// l'adresse et le titre sont aussi enregistrés).
fn emit(app: &AppHandle, change: Changed) {
    let targets = match owner_of(app, &change.id) {
        Some(Some(tab)) => vec![tab],
        Some(None) => {
            crate::tabs::web_changed(app, &change.id, change.url.as_deref(), change.title.as_deref());
            crate::tabs::loaded_labels(app)
        }
        None => return,
    };
    for tab in targets {
        let _ = app.emit_to(EventTarget::webview(tab), "web:changed", change.clone());
    }
}

fn data_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?.join("web-pages");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Linux (WebKitGTK) : sous GTK, `Window::add_child` (tauri-runtime-wry 2.12,
/// `WebviewKind::WindowChild`) construit la vue par `build_gtk(default_vbox)` : wry l'ajoute à
/// la `GtkBox` verticale de la fenêtre par `pack_start(vue, true, true, 0)`, et son
/// `set_bounds` n'agit que sur une vue X11 enfant ou posée dans un `GtkFixed`, donc jamais ici.
/// Une page affichée avec l'interface se partageait la hauteur avec elle (la page en dessous,
/// sur toute la largeur, l'interface écrasée en haut), quoi qu'on lui demande. Les onglets de
/// projet s'en sortaient parce qu'un seul est visible à la fois (une vue masquée ne prend pas de
/// place dans la boîte).
///
/// D'où cette couche, construite dans la boîte de la fenêtre : un `GtkOverlay` dont l'enfant
/// principal est une boîte où vivent les vues des onglets de projet (comme avant), et dont la
/// couche du dessus est un `GtkFixed` transparent aux clics (`overlay-pass-through` : seules ses
/// vues reçoivent les événements, le reste passe à l'interface) où sont posées les pages. Le
/// `GtkFixed` donne à ses enfants leur taille naturelle (pour WebKit, celle du contenu) : après
/// sa propre répartition (`size-allocate`), chaque page reçoit exactement son rectangle. Les
/// vues ne changent ainsi jamais la taille de l'interface : rien ne relance sa mise en page.
/// Fonctionne de même sous X11 et Wayland (pures vues GTK, pas de fenêtre X11 enfant).
///
/// Si la couche ne peut pas être posée (structure de la fenêtre inattendue, autre version de
/// wry), la page n'est pas ouverte : `web_open` renvoie `LAYER_ERROR` plutôt que de la laisser
/// dans la boîte, où elle repousserait l'interface.
#[cfg(target_os = "linux")]
mod layer {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gtk::prelude::*;

    const OVERLAY: &str = "ideuh-overlay";
    const TABS: &str = "ideuh-tabs";

    /// Une vue d'onglet de projet n'a pas pu être rangée : les pages ne peuvent pas être posées.
    static BROKEN: AtomicBool = AtomicBool::new(false);

    pub fn broken() -> bool {
        BROKEN.load(Ordering::SeqCst)
    }

    thread_local! {
        /// Rectangle de chaque page (pixels logiques de la fenêtre), par nom de vue. GTK ne se
        /// manipule que sur le fil principal : tout passe par `Webview::with_webview`.
        static RECTS: RefCell<HashMap<String, gtk::Allocation>> = RefCell::default();
    }

    /// Couches de la fenêtre dont `vbox` est la boîte : celle des onglets et celle des pages,
    /// créées au premier appel.
    fn layers(vbox: &gtk::Box) -> Option<(gtk::Box, gtk::Fixed)> {
        let overlay = vbox
            .children()
            .into_iter()
            .find(|c| c.widget_name() == OVERLAY)
            .and_then(|c| c.downcast::<gtk::Overlay>().ok())
            .unwrap_or_else(|| {
                let overlay = gtk::Overlay::new();
                overlay.set_widget_name(OVERLAY);
                let tabs = gtk::Box::new(gtk::Orientation::Vertical, 0);
                tabs.set_widget_name(TABS);
                overlay.add(&tabs);
                let pages = gtk::Fixed::new();
                overlay.add_overlay(&pages);
                overlay.set_overlay_pass_through(&pages, true);
                pages.connect_size_allocate(place_pages);
                vbox.pack_start(&overlay, true, true, 0);
                // Pas `show_all` : les vues d'onglets masquées doivent le rester.
                for w in [
                    overlay.upcast_ref::<gtk::Widget>(),
                    tabs.upcast_ref(),
                    pages.upcast_ref(),
                ] {
                    w.show();
                }
                overlay
            });
        let tabs = overlay.child()?.downcast::<gtk::Box>().ok()?;
        let pages = overlay
            .children()
            .into_iter()
            .find_map(|c| c.downcast::<gtk::Fixed>().ok())?;
        Some((tabs, pages))
    }

    /// Boîte de la fenêtre où wry vient de poser `view`.
    fn window_box(view: &gtk::Widget) -> Option<gtk::Box> {
        view.parent()?.downcast::<gtk::Box>().ok()
    }

    /// Vue d'un onglet de projet : dans la couche des onglets. Faux si elle n'a pas pu y être
    /// rangée (les pages ne pourront alors pas être posées).
    pub fn adopt_tab(view: &gtk::Widget) -> bool {
        let done = match window_box(view) {
            Some(parent) if parent.widget_name() == TABS => true,
            Some(vbox) => match layers(&vbox) {
                Some((tabs, _)) => {
                    vbox.remove(view);
                    tabs.pack_start(view, true, true, 0);
                    true
                }
                None => false,
            },
            None => false,
        };
        if !done {
            BROKEN.store(true, Ordering::SeqCst);
        }
        done
    }

    /// Vue d'une page : dans la couche des pages, nommée `label` (clé de son rectangle). Faux si
    /// la couche est introuvable : la vue est restée dans la boîte de la fenêtre.
    pub fn adopt_page(view: &gtk::Widget, label: &str) -> bool {
        if view.parent().is_some_and(|p| p.is::<gtk::Fixed>()) {
            return true;
        }
        let Some(vbox) = window_box(view) else { return false };
        let Some((_, pages)) = layers(&vbox) else { return false };
        vbox.remove(view);
        view.set_widget_name(label);
        pages.put(view, 0, 0);
        let label = label.to_string();
        view.connect_destroy(move |_| {
            RECTS.with(|r| r.borrow_mut().remove(&label));
        });
        true
    }

    /// Nouveau rectangle d'une page : la couche se répartit à nouveau s'il a changé.
    pub fn set_rect(view: &gtk::Widget, (x, y, width, height): (i32, i32, i32, i32)) {
        let rect = gtk::Allocation::new(x, y, width, height);
        let changed = RECTS.with(|r| r.borrow_mut().insert(view.widget_name().to_string(), rect) != Some(rect));
        if changed && let Some(pages) = view.parent() {
            pages.queue_allocate();
        }
    }

    /// Après la répartition du `GtkFixed` : chaque page visible reçoit son rectangle exact.
    fn place_pages(pages: &gtk::Fixed, area: &gtk::Allocation) {
        RECTS.with(|rects| {
            let rects = rects.borrow();
            for child in pages.children() {
                if let Some(r) = rects.get(child.widget_name().as_str())
                    && child.is_visible()
                {
                    child.size_allocate(&gtk::Allocation::new(
                        area.x() + r.x(),
                        area.y() + r.y(),
                        r.width(),
                        r.height(),
                    ));
                }
            }
        });
    }
}

/// Exécute `f` sur le widget GTK de la vue (fil principal) et rend son résultat : tout de suite
/// depuis le fil principal (commandes synchrones), sinon après le passage de la boucle GTK.
#[cfg(target_os = "linux")]
fn on_gtk<T: Send + 'static>(view: &Webview, f: impl FnOnce(&gtk::Widget) -> T + Send + 'static) -> Option<T> {
    use gtk::prelude::*;
    let (tx, rx) = std::sync::mpsc::channel();
    view.with_webview(move |pw| {
        let _ = tx.send(f(pw.inner().upcast_ref()));
    })
    .ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(5)).ok()
}

/// Vue d'un onglet de projet tout juste créée (`tabs.rs`) : sous Linux, rangée dans la couche
/// des onglets, sous celle des pages (voir `layer`). En cas d'échec, les pages refuseront de
/// s'ouvrir (`LAYER_ERROR`). Ailleurs, rien à faire.
pub fn adopt_tab_view(view: &Webview) {
    #[cfg(target_os = "linux")]
    if on_gtk(view, layer::adopt_tab) != Some(true) {
        eprintln!(
            "[ideuh] onglet {} : couche GTK des pages web introuvable, pages web désactivées",
            view.label()
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = view;
}

/// Pose la vue d'une page sur son rectangle (pixels logiques de la fenêtre).
#[cfg(target_os = "linux")]
fn set_rect(view: &Webview, pos: LogicalPosition<f64>, size: LogicalSize<f64>) -> Result<()> {
    use gtk::prelude::*;
    // `scale_rect` arrondit déjà : la conversion est exacte.
    let rect = (pos.x as i32, pos.y as i32, size.width as i32, size.height as i32);
    view.with_webview(move |pw| layer::set_rect(pw.inner().upcast_ref(), rect))
        .map_err(|e| Error::msg(e.to_string()))
}

/// Windows et macOS : `add_child` construit une vraie vue enfant (`build_as_child`), que
/// `set_bounds` place à une position absolue dans la fenêtre.
#[cfg(not(target_os = "linux"))]
fn set_rect(view: &Webview, pos: LogicalPosition<f64>, size: LogicalSize<f64>) -> Result<()> {
    view.set_bounds(tauri::Rect {
        position: pos.into(),
        size: size.into(),
    })
    .map_err(|e| Error::msg(e.to_string()))
}

fn place(app: &AppHandle, view: &Webview, rect: Rect, viewport: Viewport, visible: bool) -> Result<()> {
    let window = app
        .get_window(WINDOW)
        .ok_or_else(|| Error::msg("fenêtre principale introuvable"))?;
    let scale = window.scale_factor().map_err(|e| Error::msg(e.to_string()))?;
    let size = window.inner_size().map_err(|e| Error::msg(e.to_string()))?;
    let logical = (size.width as f64 / scale, size.height as f64 / scale);
    match scale_rect(rect, logical, viewport) {
        Some((pos, size)) if visible => {
            set_rect(view, pos, size)?;
            let _ = view.show();
        }
        _ => {
            let _ = view.hide();
        }
    }
    Ok(())
}

/// Propriétaire demandé par l'appelant : la fenêtre (`global`) ou son onglet de projet.
fn owner_for(caller: &Webview, global: bool) -> Option<String> {
    (!global).then(|| caller.label().to_string())
}

/// Ouvre la page `id` sur le rectangle donné ; déjà ouverte (onglet global affiché par un autre
/// onglet de projet, page déplacée), elle est seulement replacée, sans être rechargée.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn web_open(
    id: String,
    url: String,
    rect: Rect,
    viewport: Viewport,
    visible: bool,
    global: bool,
    caller: Webview,
    app: AppHandle,
) -> Result<()> {
    let id = checked_id(&id)?.to_string();
    let url = parse_url(&url)?;
    let label = label_of(&id);
    if let Some(view) = app.get_webview(&label) {
        set_owner(&app, &id, owner_for(&caller, global));
        return place(&app, &view, rect, viewport, visible);
    }
    #[cfg(target_os = "linux")]
    if layer::broken() {
        return Err(Error::msg(LAYER_ERROR));
    }
    let window = app
        .get_window(WINDOW)
        .ok_or_else(|| Error::msg("fenêtre principale introuvable"))?;
    let (nav_app, nav_id) = (app.clone(), id.clone());
    let (load_app, load_id) = (app.clone(), id.clone());
    let (title_app, title_id) = (app.clone(), id.clone());
    let (open_app, open_label) = (app.clone(), label.clone());
    let mut builder = WebviewBuilder::new(&label, WebviewUrl::External(url))
        // Une navigation hors http(s) (file:, javascript:, schémas d'application) est bloquée.
        .on_navigation(move |u| {
            let ok = navigation_allowed(u);
            if ok {
                emit(
                    &nav_app,
                    Changed {
                        id: nav_id.clone(),
                        url: Some(u.to_string()),
                        title: None,
                        loading: Some(true),
                    },
                );
            }
            ok
        })
        // Une page ne peut ouvrir aucune fenêtre : http(s) est chargé dans la même vue, hors du
        // rappel (la vue est en train de le traiter).
        .on_new_window(move |url, _| {
            if let NewWindow::SameView(url) = new_window_decision(&url) {
                let (app, label) = (open_app.clone(), open_label.clone());
                tauri::async_runtime::spawn(async move {
                    if let Some(view) = app.get_webview(&label) {
                        let _ = view.navigate(url);
                    }
                });
            }
            NewWindowResponse::Deny
        })
        .on_page_load(move |_, payload| {
            emit(
                &load_app,
                Changed {
                    id: load_id.clone(),
                    url: Some(payload.url().to_string()),
                    title: None,
                    loading: Some(payload.event() == PageLoadEvent::Started),
                },
            );
        })
        .on_document_title_changed(move |_, title| {
            emit(
                &title_app,
                Changed {
                    id: title_id.clone(),
                    url: None,
                    title: Some(title),
                    loading: None,
                },
            );
        });
    // Sous Windows aussi : WebView2 veut un dossier de données distinct pour chaque environnement
    // aux options différentes (doc de wry, `WebContext`), et celui de l'interface a le sien. Sans
    // ce dossier, la page partagerait le profil de l'interface : on refuse plutôt.
    let dir = data_dir(&app).ok_or_else(|| Error::msg("dossier des pages web introuvable"))?;
    builder = builder.data_directory(dir);
    let size = window.inner_size().map_err(|e| Error::msg(e.to_string()))?;
    set_owner(&app, &id, owner_for(&caller, global));
    let view = window
        .add_child(builder, LogicalPosition::new(0.0, 0.0), size)
        .map_err(|e| {
            forget(&app, &id);
            Error::msg(format!("page web : {e}"))
        })?;
    // Sous Linux, wry l'a empilée dans la boîte de la fenêtre : on la pose dans la couche des
    // pages, avant toute répartition (même tour de la boucle GTK). Sinon, elle est refermée
    // plutôt que de repousser l'interface.
    #[cfg(target_os = "linux")]
    {
        let name = label.clone();
        if on_gtk(&view, move |w| layer::adopt_page(w, &name)) != Some(true) {
            eprintln!("[ideuh] page web {id} : couche GTK introuvable, page refermée");
            let _ = view.close();
            forget(&app, &id);
            return Err(Error::msg(LAYER_ERROR));
        }
    }
    place(&app, &view, rect, viewport, visible)
}

fn forget(app: &AppHandle, id: &str) {
    app.state::<WebOwners>().0.lock().unwrap().remove(id);
}

/// Déplace, redimensionne, affiche ou masque la page `id` (zone suivie par l'interface) ; son
/// propriétaire suit son emplacement (`global` : onglet de la fenêtre).
#[tauri::command]
pub fn web_bounds(
    id: String,
    rect: Rect,
    viewport: Viewport,
    visible: bool,
    global: bool,
    caller: Webview,
    app: AppHandle,
) -> Result<()> {
    let id = checked_id(&id)?;
    match app.get_webview(&label_of(id)) {
        Some(view) => {
            set_owner(&app, id, owner_for(&caller, global));
            place(&app, &view, rect, viewport, visible)
        }
        None => Ok(()),
    }
}

/// Retour, avant, rechargement, ou nouvelle adresse (`go`, http et https seulement).
#[tauri::command]
pub fn web_nav(id: String, action: String, url: Option<String>, app: AppHandle) -> Result<()> {
    let Some(view) = app.get_webview(&label_of(checked_id(&id)?)) else {
        return Err(Error::msg("page web fermée"));
    };
    match action.as_str() {
        "back" => view.eval("history.back()"),
        "forward" => view.eval("history.forward()"),
        "reload" => view.reload(),
        "go" => view.navigate(parse_url(url.as_deref().unwrap_or_default())?),
        other => return Err(Error::msg(format!("action inconnue : {other}"))),
    }
    .map_err(|e| Error::msg(e.to_string()))
}

#[tauri::command]
pub fn web_close(id: String, app: AppHandle) -> Result<()> {
    close(&app, checked_id(&id)?);
    Ok(())
}

/// Ferme la vue d'une page (onglet global fermé, page fermée par l'interface).
pub fn close(app: &AppHandle, id: &str) {
    forget(app, id);
    if let Some(view) = app.get_webview(&label_of(id)) {
        let _ = view.close();
    }
}

/// Ferme les pages d'un onglet de projet (onglet fermé ou interface rechargée). Les onglets
/// globaux restent.
pub fn close_for_tab(app: &AppHandle, tab: &str) {
    for id in pages_where(app, |_, owner| owner == Some(tab), true) {
        if let Some(view) = app.get_webview(&label_of(&id)) {
            let _ = view.close();
        }
    }
}

/// Masque les pages d'un onglet qui passe en arrière-plan (celles de l'onglet activé sont
/// réaffichées par son interface).
pub fn hide_for_tab(app: &AppHandle, tab: &str) {
    hide(app, pages_where(app, |_, owner| owner == Some(tab), false));
}

/// Masque les onglets globaux, sauf `except` (celui qui s'affiche, posé par l'interface).
pub fn hide_global(app: &AppHandle, except: Option<&str>) {
    hide(
        app,
        pages_where(app, |id, owner| owner.is_none() && Some(id) != except, false),
    );
}

fn hide(app: &AppHandle, ids: Vec<String>) {
    for id in ids {
        if let Some(view) = app.get_webview(&label_of(&id)) {
            let _ = view.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_http_and_https() {
        assert!(parse_url("https://example.com/a?b=1#c").is_ok());
        assert!(parse_url("  http://localhost:3000  ").is_ok());
        for bad in [
            "",
            "example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<b>x</b>",
            "ftp://example.com",
            "ideuh://localhost/index.html",
            "https://",
            "https://user:pw@example.com",
            "mailto:a@b.c",
        ] {
            assert!(parse_url(bad).is_err(), "{bad} devrait être refusée");
        }
    }

    #[test]
    fn new_windows_open_in_the_same_view_or_are_denied() {
        let decide = |raw: &str| new_window_decision(&Url::parse(raw).unwrap());
        assert_eq!(
            decide("https://example.com/a?b=1"),
            NewWindow::SameView(Url::parse("https://example.com/a?b=1").unwrap())
        );
        assert!(matches!(decide("http://localhost:3000/"), NewWindow::SameView(_)));
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "about:blank",
            "ideuh://localhost/index.html",
            "mailto:a@b.c",
            "https://user:pw@example.com/",
        ] {
            assert_eq!(decide(bad), NewWindow::Deny, "{bad}");
        }
    }

    #[test]
    fn navigation_stays_on_the_web() {
        let allowed = |raw: &str| navigation_allowed(&Url::parse(raw).unwrap());
        assert!(allowed("https://example.com/a"));
        assert!(allowed("http://localhost:3000/"));
        assert!(allowed("about:blank"));
        for bad in [
            "about:config",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "ideuh://localhost/index.html",
            "tauri://localhost/",
            "mailto:a@b.c",
            "https://user:mdp@example.com/",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn page_ids_are_safe_view_names() {
        assert!(checked_id("page-1_a").is_ok());
        for bad in ["", "a b", "a/b", "../x", "é"] {
            assert!(checked_id(bad).is_err(), "{bad}");
        }
        // Le nom de la vue ne dépend plus de l'onglet : une page déplacée garde sa vue.
        assert_eq!(label_of("p1a2b3"), "web-p1a2b3");
    }

    #[test]
    fn rect_follows_interface_zoom() {
        let rect = Rect {
            x: 100.0,
            y: 40.0,
            width: 400.0,
            height: 300.0,
        };
        let same = Viewport {
            width: 1000.0,
            height: 800.0,
        };
        let (pos, size) = scale_rect(rect, (1000.0, 800.0), same).unwrap();
        assert_eq!((pos.x, pos.y, size.width, size.height), (100.0, 40.0, 400.0, 300.0));
        // Interface zoomée à 125 % : la page mesure 800 pixels CSS pour 1000 logiques.
        let zoomed = Viewport {
            width: 800.0,
            height: 640.0,
        };
        let (pos, size) = scale_rect(rect, (1000.0, 800.0), zoomed).unwrap();
        assert_eq!((pos.x, pos.y, size.width, size.height), (125.0, 50.0, 500.0, 375.0));
        // Zone vide ou page sans taille : la vue se masque.
        let empty = Rect { width: 0.0, ..rect };
        assert!(scale_rect(empty, (1000.0, 800.0), same).is_none());
        assert!(
            scale_rect(
                rect,
                (1000.0, 800.0),
                Viewport {
                    width: 0.0,
                    height: 0.0
                }
            )
            .is_none()
        );
    }
}

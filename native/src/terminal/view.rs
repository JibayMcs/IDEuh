//! La vue d'un terminal : clavier, souris, sélection, presse-papiers, recherche et saisie de texte.
//! Le dessin est dans [`super::element`].

use std::io::Write;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, viewport_to_point};
use gpui::{
    Bounds, ClipboardItem, Context, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString, Styled,
    Subscription, Task, UTF16Selection, Window, div, px, rgb,
};
use gpui_component::Theme;
use ideuh_core::clipboard::{self, ClipboardData};
use ideuh_core::core::executor;
use smol::channel::Receiver;

use super::colors::{self, Palette};
use super::element::{self, Geometry, wants_mouse};
use super::links::{FileRef, Link, Target};
use super::search::Search;
use super::session::{self, Ended, GridSize, Msg, Prepared, Session, Setup};
use super::{CONTEXT, bench, keys, links, mouse};
use crate::i18n::{t, t_with};

/// Un signal de focus envoyé pendant que le programme démarre reviendrait en écho : le terminal
/// n'est pas encore en mode brut (« ^[[I » affiché en haut de Claude).
const FOCUS_REPORT_DELAY: Duration = Duration::from_millis(1500);
/// Attente du premier affichage avant de lancer un programme sans lui.
const UNSEEN_DELAY: Duration = Duration::from_millis(500);
/// Attente maximale de la fin du programme remplacé : un peu plus que ce que le cœur met à forcer
/// son arrêt (`ideuh_core::pty`).
const REPLACED_MAX: Duration = Duration::from_secs(6);
/// Taille d'un terminal lancé sans être affiché ; la vraie est donnée à son premier affichage.
const UNSEEN_SIZE: GridSize = GridSize {
    columns: 80,
    lines: 24,
    cell_width: 8,
    cell_height: 16,
};

/// Crée la session, à la première image puis à chaque relance.
pub type Start = Box<dyn Fn(Setup) -> anyhow::Result<(Session, Receiver<Msg>)>>;

/// Apparence d'un terminal, tirée des réglages.
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    /// Police à chasse fixe ; celle du thème par défaut.
    pub font_family: Option<SharedString>,
    /// Taille en pixels ; celle du thème par défaut.
    pub font_size: Option<f32>,
    pub scrollback: usize,
    /// Couleurs claires avec le thème clair ; toujours sombres sinon (prototype).
    pub follow_theme: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font_family: None,
            font_size: None,
            scrollback: session::SCROLLBACK,
            follow_theme: false,
        }
    }
}

/// Ce que le terminal demande à qui l'héberge.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalEvent {
    /// Le programme est lancé, ou relancé.
    Started,
    /// Une conversation repart, avec ces options.
    Prepared(Prepared),
    /// Le programme est terminé, ou n'a pas pu être lancé.
    Stopped,
    Bell,
    OpenUrl(String),
    OpenFile {
        path: PathBuf,
        /// Ligne et colonne à partir de 1.
        position: (u32, u32),
    },
}

impl EventEmitter<TerminalEvent> for TerminalView {}

pub struct TerminalView {
    pub(super) focus: FocusHandle,
    start: Start,
    pub(super) style: Style,
    /// Dans l'application : presse-papiers riche du cœur, liens et menu confiés à l'hôte.
    embedded: bool,
    /// Dossiers où chercher les fichiers des liens, après le dossier courant du programme.
    dirs: Vec<PathBuf>,
    pub(super) session: Option<Session>,
    /// Programme remplacé par celui-ci, qui attend sa fin pour démarrer.
    replaced: Option<Ended>,
    started_at: Instant,
    /// Le lancement a échoué.
    error: Option<String>,
    /// Le programme est terminé, avec son code.
    exited: Option<Option<u32>>,
    /// Texte en cours de composition (touche morte, IME).
    pub(super) marked: Option<String>,
    pub(super) geometry: Geometry,
    selecting: bool,
    /// Bouton dont l'appui a été rapporté au programme.
    pressed: Option<u8>,
    mouse_cell: (usize, usize),
    /// Reste de défilement inférieur à une ligne.
    scroll: Pixels,
    pub(super) search: Option<Search>,
    /// Dernier fichier cherché pour un lien : le survol ne relit pas le disque à chaque image.
    resolved: Option<(FileRef, Option<PathBuf>)>,
    pub(super) bench: Option<bench::Bench>,
    /// Écoute de la session et clôture des mises à jour synchronisées.
    tasks: Vec<Task<()>>,
    subscriptions: Vec<Subscription>,
}

impl TerminalView {
    pub fn new(start: Start, style: Style, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            start,
            style,
            embedded: false,
            dirs: Vec::new(),
            session: None,
            replaced: None,
            started_at: Instant::now(),
            error: None,
            exited: None,
            marked: None,
            geometry: Geometry::default(),
            selecting: false,
            pressed: None,
            mouse_cell: (0, 0),
            scroll: px(0.),
            search: None,
            resolved: None,
            bench: None,
            tasks: Vec::new(),
            subscriptions: Vec::new(),
        }
    }

    /// Terminal du volet de l'application ; `dirs` : où chercher les fichiers des liens.
    pub fn embedded(
        start: Start,
        style: Style,
        dirs: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            embedded: true,
            dirs,
            ..Self::new(start, style, cx)
        }
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// Le programme tourne.
    pub fn is_running(&self) -> bool {
        self.session.is_some() && self.error.is_none() && self.exited.is_none()
    }

    /// Le programme est terminé, ou n'a pas pu être lancé. Faux avant le premier affichage.
    pub fn is_stopped(&self) -> bool {
        self.error.is_some() || self.exited.is_some()
    }

    /// Arrête le programme, ou l'empêche de démarrer s'il n'est pas encore lancé. L'affichage
    /// reste, et Entrée relance.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.is_stopped() {
            return;
        }
        match &self.session {
            Some(session) => session.kill(),
            None => {
                self.exited = Some(None);
                cx.emit(TerminalEvent::Stopped);
                cx.notify();
            }
        }
    }

    /// Arrête le programme, qui va être remplacé ; rend de quoi attendre sa fin réelle.
    pub fn retire(&mut self, cx: &mut Context<Self>) -> Option<Ended> {
        if self.is_stopped() && self.replaced.is_none() {
            return None;
        }
        self.stop(cx);
        match &self.session {
            Some(session) => session.ended(),
            // Pas encore lancé : celui qu'il attendait tourne peut-être toujours.
            None => self.replaced.clone(),
        }
    }

    pub fn set_style(&mut self, style: Style, cx: &mut Context<Self>) {
        if self.style != style {
            if let Some(session) = &self.session {
                session.set_scrollback(style.scrollback);
            }
            self.style = style;
            cx.notify();
        }
    }

    pub(super) fn light(&self, cx: &gpui::App) -> bool {
        self.style.follow_theme && !Theme::global(cx).mode.is_dark()
    }

    fn palette(&self, cx: &gpui::App) -> &'static Palette {
        colors::palette(self.light(cx))
    }

    /// Lance le programme à la première image, quand la taille de la grille est connue.
    pub(super) fn ensure_session(
        &mut self,
        size: GridSize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Arrêté avant d'avoir été lancé : il attend une relance.
        if self.session.is_some() || self.is_stopped() || self.replaced.is_some() {
            return;
        }
        let setup = Setup {
            size,
            scrollback: self.style.scrollback,
            light: self.light(cx),
        };
        let (session, messages) = match (self.start)(setup) {
            Ok(spawned) => spawned,
            Err(error) => {
                if self.bench.is_some() {
                    eprintln!("bench_terminal : {error:#}");
                    std::process::exit(1);
                }
                self.error = Some(format!("{error:#}"));
                cx.emit(TerminalEvent::Stopped);
                return;
            }
        };
        self.session = Some(session);
        self.started_at = Instant::now();
        self.exited = None;
        cx.emit(TerminalEvent::Started);

        self.tasks = vec![cx.spawn(async move |this, cx| {
            while let Ok(message) = messages.recv().await {
                if this
                    .update(cx, |view, cx| view.on_message(message, cx))
                    .is_err()
                {
                    break;
                }
            }
        })];
        if self.subscriptions.is_empty() {
            let focus = self.focus.clone();
            self.subscriptions = vec![
                cx.on_focus(&focus, window, |view, _, cx| view.focus_changed(true, cx)),
                cx.on_blur(&focus, window, |view, _, cx| view.focus_changed(false, cx)),
            ];
        }
        if self.bench.is_some() {
            cx.background_executor()
                .spawn(async {
                    smol::Timer::after(Duration::from_secs(120)).await;
                    eprintln!("bench_terminal : pas de fin après 120 s");
                    std::process::exit(1);
                })
                .detach();
        }
    }

    /// Lance le programme même s'il n'est pas affiché : projet en arrière-plan, fenêtre réduite.
    /// `replaced` : programme à la place duquel il démarre, une fois celui-ci fini.
    pub fn start_unseen(
        &mut self,
        replaced: Option<Ended>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replaced = replaced.clone();
        cx.spawn_in(window, async move |this, cx| {
            if let Some(ended) = replaced {
                let late = cx.background_executor().timer(REPLACED_MAX);
                // Le canal se ferme à la fin du programme.
                let ended = async {
                    let _ = ended.recv().await;
                };
                smol::future::or(ended, late).await;
                let _ = this.update(cx, |view, cx| {
                    view.replaced = None;
                    cx.notify();
                });
            }
            cx.background_executor().timer(UNSEEN_DELAY).await;
            // L'onglet a pu être fermé entre-temps.
            let _ = this.update_in(cx, |view, window, cx| {
                view.ensure_session(UNSEEN_SIZE, window, cx)
            });
        })
        .detach();
    }

    fn on_message(&mut self, message: Msg, cx: &mut Context<Self>) {
        match message {
            Msg::Wake => cx.notify(),
            Msg::Sync(deadline) => self.close_sync_later(deadline, cx),
            Msg::Title(title, at, bytes) => {
                if let Some(bench) = &mut self.bench
                    && bench.title(&title, at, bytes)
                {
                    cx.notify();
                    self.finish_bench(cx);
                }
            }
            Msg::Clipboard(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Msg::Bell => cx.emit(TerminalEvent::Bell),
            Msg::Prepared(prepared) => cx.emit(TerminalEvent::Prepared(prepared)),
            Msg::Exited(code) => {
                self.exited = Some(code);
                cx.emit(TerminalEvent::Stopped);
                cx.notify();
            }
            Msg::Failed(error) => {
                self.error = Some(error);
                cx.emit(TerminalEvent::Stopped);
                cx.notify();
            }
        }
    }

    /// Un programme qui ouvre une mise à jour synchronisée sans la fermer ne doit pas figer
    /// l'affichage.
    fn close_sync_later(&mut self, deadline: Instant, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            smol::Timer::at(deadline).await;
            // La vue peut avoir disparu entre temps.
            let _ = this.update(cx, |view, cx| {
                let Some(session) = &view.session else { return };
                let mut emulator = session.emulator.lock();
                let session::Emulator { term, parser, .. } = &mut *emulator;
                let expired = parser
                    .sync_timeout()
                    .sync_timeout()
                    .is_some_and(|t| t <= Instant::now());
                if expired {
                    parser.stop_sync(term);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Imprime les mesures après avoir laissé la dernière image se dessiner, puis quitte.
    fn finish_bench(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(200)).await;
            // La vue peut avoir disparu si la fenêtre a été fermée.
            let _ = this.update(cx, |view, cx| {
                if let Some(bench) = &view.bench {
                    let mut stdout = std::io::stdout();
                    let _ = write!(stdout, "{}", bench.report());
                    let _ = stdout.flush();
                }
                view.session = None;
                cx.quit();
            });
        })
        .detach();
    }

    fn mode(&self) -> TermMode {
        self.session
            .as_ref()
            .map_or(TermMode::NONE, |s| *s.emulator.lock().term.mode())
    }

    /// Envoie une saisie de l'utilisateur : revient en bas et efface la sélection.
    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        {
            let mut emulator = session.emulator.lock();
            emulator.term.selection = None;
            emulator.term.scroll_display(Scroll::Bottom);
        }
        session.write(bytes);
        cx.notify();
    }

    pub fn selection_text(&self) -> Option<String> {
        let text = self
            .session
            .as_ref()?
            .emulator
            .lock()
            .term
            .selection_to_string()?;
        (!text.is_empty()).then_some(text)
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Colle un texte, encadré si le programme le demande.
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            let bytes = keys::paste(text, self.mode());
            self.send(bytes, cx);
        }
    }

    fn paste_item(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        if let Some(text) = item.and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    /// Colle le presse-papiers. Dans l'application, des fichiers copiés ou une image sont collés
    /// par leur chemin (Claude Code joint alors l'image au message).
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if !self.embedded {
            let item = cx.read_from_clipboard();
            self.paste_item(item, cx);
            return;
        }
        let reading = executor::spawn_blocking(clipboard::read);
        cx.spawn(async move |this, cx| {
            let data = reading.await;
            let _ = this.update(cx, |view, cx| match data {
                Ok(Ok(data)) => view.paste_text(&to_insert(data), cx),
                // Presse-papiers du système illisible : celui de gpui, pour le texte.
                _ => {
                    let item = cx.read_from_clipboard();
                    view.paste_item(item, cx);
                }
            });
        })
        .detach();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.select_all();
            cx.notify();
        }
    }

    /// Efface l'historique et l'écran, sauf la ligne du curseur.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.clear();
            cx.notify();
        }
    }

    /// Cherche `text` à partir du bas de l'écran, vers le haut ; vide, la recherche s'arrête. Faux
    /// si rien n'est trouvé.
    pub fn search(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.search = Search::new(text);
        cx.notify();
        self.go(Direction::Left, false)
    }

    /// Occurrence plus ancienne, ou plus récente. Faux s'il n'y en a aucune.
    pub fn search_again(&mut self, older: bool, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let direction = if older {
            Direction::Left
        } else {
            Direction::Right
        };
        self.go(direction, true)
    }

    fn go(&mut self, direction: Direction, again: bool) -> bool {
        match (&mut self.search, &self.session) {
            (Some(search), Some(session)) => {
                search.go(&mut session.emulator.lock().term, direction, again)
            }
            _ => false,
        }
    }

    /// Lien sous une position de la fenêtre. Un fichier n'est un lien que s'il existe.
    pub(super) fn link_under(&mut self, position: Point<Pixels>) -> Option<Link> {
        let (point, _) = self.grid_point(position)?;
        let session = self.session.as_ref()?;
        let link = links::link_at(&session.emulator.lock().term, point)?;
        if let Target::File(file) = &link.target {
            self.resolve(file)?;
        }
        Some(link)
    }

    fn resolve(&mut self, file: &FileRef) -> Option<PathBuf> {
        if !self.embedded {
            return None;
        }
        if let Some((known, path)) = &self.resolved
            && known == file
        {
            return path.clone();
        }
        let mut dirs: Vec<PathBuf> = self.session.iter().filter_map(|s| s.cwd()).collect();
        dirs.extend(self.dirs.iter().cloned());
        let path = file.resolve(&dirs);
        self.resolved = Some((file.clone(), path.clone()));
        path
    }

    fn open_link(&mut self, link: Link, cx: &mut Context<Self>) {
        match link.target {
            Target::Url(url) if self.embedded => cx.emit(TerminalEvent::OpenUrl(url)),
            Target::Url(url) => cx.open_url(&url),
            Target::File(file) => {
                // Le fichier a pu apparaître ou disparaître depuis le survol.
                self.resolved = None;
                if let Some(path) = self.resolve(&file) {
                    let position = (file.line, file.column.unwrap_or(1));
                    cx.emit(TerminalEvent::OpenFile { path, position });
                }
            }
        }
    }

    fn scroll_history(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.emulator.lock().term.scroll_display(scroll);
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Pendant la mesure, rien de ce qui est tapé ne doit la perturber.
        if self.bench.is_some() {
            return;
        }
        let key = &event.keystroke;
        let m = key.modifiers;
        let name = key.key.as_str();

        if (self.exited.is_some() || self.error.is_some()) && name == "enter" {
            self.session = None;
            self.error = None;
            self.exited = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }

        let ctrl_shift = m.control && m.shift && !m.alt;
        // Sous Windows, les raccourcis habituels du système s'ajoutent.
        let windows = cfg!(windows) && m.control && !m.alt && !m.shift;
        let copy = (ctrl_shift && name == "c")
            || (m.control && !m.shift && name == "insert")
            || (windows && name == "c" && self.selection_text().is_some());
        let paste = (ctrl_shift && name == "v")
            || (m.shift && !m.control && name == "insert")
            || (windows && name == "v");
        let history =
            m.shift && !m.control && !m.alt && !self.mode().contains(TermMode::ALT_SCREEN);

        if copy {
            self.copy(cx);
        } else if paste {
            self.paste(cx);
        } else if history && name == "pageup" {
            self.scroll_history(Scroll::PageUp, cx);
        } else if history && name == "pagedown" {
            self.scroll_history(Scroll::PageDown, cx);
        } else if event.prefer_character_input {
            // AltGr sous Windows : c'est du texte, il arrive par la saisie.
            return;
        } else if let Some(bytes) = keys::encode(key, self.mode()) {
            self.send(bytes, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let report = {
                let mut emulator = session.emulator.lock();
                emulator.term.is_focused = focused;
                emulator.term.mode().contains(TermMode::FOCUS_IN_OUT)
            };
            if report && self.started_at.elapsed() >= FOCUS_REPORT_DELAY {
                session.write(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
        }
        cx.notify();
    }

    /// Rapporte un événement de souris au programme.
    fn report(&self, button: u8, pressed: bool, event_modifiers: gpui::Modifiers) {
        let (column, line) = self.mouse_cell;
        if let Some(session) = &self.session
            && let Some(bytes) =
                mouse::report(button, pressed, column, line, event_modifiers, self.mode())
        {
            session.write(bytes);
        }
    }

    /// Point de la grille (historique compris) sous le pointeur.
    fn grid_point(&self, position: Point<Pixels>) -> Option<(GridPoint, Side)> {
        let session = self.session.as_ref()?;
        let (column, line, right) = self.geometry.cell_at(position);
        let offset = session.emulator.lock().term.grid().display_offset();
        let point = viewport_to_point(offset, GridPoint::new(line, Column(column)));
        Some((point, if right { Side::Right } else { Side::Left }))
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if self.bench.is_some() {
            return;
        }
        let Some((point, side)) = self.grid_point(event.position) else {
            return;
        };
        let (column, line, _) = self.geometry.cell_at(event.position);
        self.mouse_cell = (column, line);

        if event.button == MouseButton::Left
            && event.modifiers.secondary(cx)
            && let Some(link) = self.link_under(event.position)
        {
            self.open_link(link, cx);
            return;
        }
        if wants_mouse(self.mode(), event.modifiers.shift) {
            if let Some(button) = mouse::button_code(event.button) {
                self.pressed = Some(button);
                self.report(button, true, event.modifiers);
            }
            return;
        }
        match event.button {
            MouseButton::Left => {
                let kind = match event.click_count {
                    2 => SelectionType::Semantic,
                    3 => SelectionType::Lines,
                    _ => SelectionType::Simple,
                };
                if let Some(session) = &self.session {
                    session.emulator.lock().term.selection =
                        Some(Selection::new(kind, point, side));
                }
                self.selecting = true;
                cx.notify();
            }
            // Clic milieu : sélection primaire, propre à X11 et Wayland.
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            MouseButton::Middle => {
                let item = cx.read_from_primary();
                self.paste_item(item, cx);
            }
            // Dans l'application, le clic droit ouvre le menu du volet.
            MouseButton::Right if self.embedded => {}
            // Clic droit : copie la sélection, sinon colle (comme Windows Terminal).
            MouseButton::Right => {
                if self.selection_text().is_some() {
                    self.copy(cx);
                    if let Some(session) = &self.session {
                        session.emulator.lock().term.selection = None;
                    }
                    cx.notify();
                } else {
                    self.paste(cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        if self.bench.is_some() {
            return;
        }
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            // Sortir par le haut ou le bas fait défiler l'historique.
            if event.position.y < self.geometry.origin.y {
                self.scroll_history(Scroll::Delta(1), cx);
            } else if event.position.y
                > self.geometry.origin.y + self.geometry.line_height * self.geometry.lines as f32
            {
                self.scroll_history(Scroll::Delta(-1), cx);
            }
            if let Some((point, side)) = self.grid_point(event.position)
                && let Some(session) = &self.session
                && let Some(selection) = &mut session.emulator.lock().term.selection
            {
                selection.update(point, side);
            }
            cx.notify();
            return;
        }

        let (column, line, _) = self.geometry.cell_at(event.position);
        let moved = self.mouse_cell != (column, line);
        self.mouse_cell = (column, line);
        if !moved {
            return;
        }
        // Survol d'un lien avec Ctrl (Cmd sous macOS).
        if inside {
            cx.notify();
        }
        let mode = self.mode();
        if !wants_mouse(mode, event.modifiers.shift) {
            return;
        }
        match self.pressed {
            Some(button) if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
                self.report(button + mouse::MOTION, true, event.modifiers);
            }
            None if inside && mode.contains(TermMode::MOUSE_MOTION) => {
                self.report(mouse::NO_BUTTON + mouse::MOTION, true, event.modifiers);
            }
            _ => {}
        }
    }

    pub(super) fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(button) = self.pressed
            && mouse::button_code(event.button) == Some(button)
        {
            self.pressed = None;
            self.report(button, false, event.modifiers);
        }
        if event.button == MouseButton::Left && std::mem::take(&mut self.selecting) {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            if let Some(text) = self.selection_text() {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
            cx.notify();
        }
    }

    pub(super) fn scroll_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line_height = self.geometry.line_height;
        if self.bench.is_some() || line_height <= px(0.) {
            return;
        }
        self.scroll += event.delta.pixel_delta(line_height).y;
        let lines = (self.scroll / line_height) as i32;
        if lines == 0 {
            return;
        }
        self.scroll -= line_height * lines as f32;

        let mode = self.mode();
        let count = lines.unsigned_abs().min(50);
        if wants_mouse(mode, event.modifiers.shift) {
            let (column, line, _) = self.geometry.cell_at(event.position);
            self.mouse_cell = (column, line);
            let button = if lines > 0 {
                mouse::WHEEL_UP
            } else {
                mouse::WHEEL_DOWN
            };
            for _ in 0..count {
                self.report(button, true, event.modifiers);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !event.modifiers.shift
        {
            // Écran secondaire sans souris (`less`, `man`) : la molette fait les flèches.
            let key = gpui::Keystroke {
                key: if lines > 0 { "up" } else { "down" }.into(),
                ..Default::default()
            };
            if let Some(session) = &self.session
                && let Some(bytes) = keys::encode(&key, mode)
            {
                session.write(bytes.repeat(count as usize));
            }
        } else {
            self.scroll_history(Scroll::Delta(lines), cx);
        }
    }

    /// Texte du terminal, historique compris.
    #[cfg(all(test, unix))]
    pub(crate) fn contents(&self) -> String {
        self.session.as_ref().map_or_else(String::new, |session| {
            let emulator = session.emulator.lock();
            let term = &emulator.term;
            term.bounds_to_string(
                GridPoint::new(term.topmost_line(), Column(0)),
                GridPoint::new(term.bottommost_line(), term.last_column()),
            )
        })
    }

    /// Milieu de la première cellule d'une ligne affichée qui commence par `text`.
    #[cfg(all(test, unix))]
    pub(crate) fn position_of(&self, text: &str) -> Option<Point<Pixels>> {
        let session = self.session.as_ref()?;
        let emulator = session.emulator.lock();
        let term = &emulator.term;
        let line = (0..term.screen_lines()).find(|&line| {
            let start = viewport_to_point(
                term.grid().display_offset(),
                GridPoint::new(line, Column(0)),
            );
            let end = GridPoint::new(start.line, term.last_column());
            term.bounds_to_string(start, end).starts_with(text)
        })?;
        let g = self.geometry;
        Some(gpui::point(
            g.origin.x + g.cell_width * 0.5,
            g.origin.y + g.line_height * (line as f32 + 0.5),
        ))
    }

    /// Bandeau affiché quand le programme est terminé ou n'a pas pu démarrer.
    fn status(&self) -> Option<SharedString> {
        if let Some(error) = &self.error {
            return Some(format!("{error} {}", t("terminal.retry")).into());
        }
        Some(match self.exited? {
            Some(code) => t_with("terminal.exitedCode", &[("code", &code.to_string())]),
            None => t("terminal.exited"),
        })
    }
}

/// Texte collé pour un contenu du presse-papiers, comme `readClipboardForInsert` dans la version
/// Tauri.
fn to_insert(data: ClipboardData) -> String {
    match data {
        ClipboardData::Files { paths, .. } => {
            let quoted: Vec<String> = paths.iter().map(|path| shell_quote(path)).collect();
            quoted.join(" ")
        }
        ClipboardData::Image { path } => shell_quote(&path),
        ClipboardData::Text { text } => text,
        ClipboardData::Empty => String::new(),
    }
}

/// Chemin utilisable tel quel dans un shell.
fn shell_quote(path: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !path.is_empty() && path.chars().all(plain) {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette(cx);
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(rgb(palette.background))
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            .child(element::grid(cx.entity()))
            .children(self.status().map(|status| {
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .px_2()
                    .py_1()
                    .bg(rgb(palette.selection))
                    .text_color(rgb(palette.foreground))
                    .child(status)
            }))
    }
}

/// Saisie de texte de gpui : accents, touches mortes, compose, AltGr et IME.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        if !text.is_empty() && self.bench.is_none() {
            self.send(text.as_bytes().to_vec(), cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_owned());
        cx.notify();
    }

    /// Place la fenêtre de l'IME près du curseur.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let session = self.session.as_ref()?;
        let emulator = session.emulator.lock();
        let grid = emulator.term.grid();
        let cursor = grid.cursor.point;
        let line = (cursor.line.0 + grid.display_offset() as i32).max(0) as usize;
        let column = cursor.column.0.min(emulator.term.columns() - 1);
        let g = self.geometry;
        Some(Bounds::new(
            gpui::point(
                g.origin.x + g.cell_width * column as f32,
                g.origin.y + g.line_height * line as f32,
            ),
            gpui::size(g.cell_width, g.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_images_are_pasted_as_quoted_paths() {
        let files = ClipboardData::Files {
            paths: vec!["/p/a.rs".into(), "/p/l'été 1.png".into()],
            cut: false,
        };
        assert_eq!(to_insert(files), "/p/a.rs '/p/l'\\''été 1.png'");
        let image = ClipboardData::Image {
            path: "/tmp/i.png".into(),
        };
        assert_eq!(to_insert(image), "/tmp/i.png");
        assert_eq!(to_insert(ClipboardData::Empty), "");
    }
}

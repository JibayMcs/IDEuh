//! Volet Terminal : un shell (ou `--term-cmd`, par exemple Claude Code) dans un pseudo-terminal,
//! émulé par alacritty_terminal et dessiné par gpui. Voir `results/terminal.md`.

mod bench;
mod colors;
mod element;
mod keys;
mod links;
mod mouse;
mod session;

use std::io::Write;
use std::ops::Range;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, viewport_to_point};
use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, EntityInputHandler, FocusHandle,
    InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NoAction, ParentElement, Pixels, Point, Render, ScrollEvent,
    Styled, Subscription, Task, UTF16Selection, Window, div, px, rgb,
};
use portable_pty::CommandBuilder;

use crate::shell::Pane;
use element::{Geometry, wants_mouse};
use session::{GridSize, Msg, Session};

const CONTEXT: &str = "Terminal";

/// Options de ligne de commande du volet.
#[derive(Debug, Default)]
struct Options {
    command: Option<String>,
    bench: bool,
}

static OPTIONS: OnceLock<Options> = OnceLock::new();
static REQUESTED: OnceLock<bool> = OnceLock::new();

pub const USAGE: &str = "[--term-cmd <commande>] [--bench-terminal]";

/// Consomme les options du volet ; rend les arguments restants. À appeler une fois, au début.
pub fn take_options(args: impl Iterator<Item = String>) -> Result<Vec<String>, String> {
    let mut options = Options::default();
    let mut rest = Vec::new();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--term-cmd" => {
                options.command = Some(args.next().ok_or("--term-cmd attend une commande")?);
            }
            "--bench-terminal" => options.bench = true,
            // Programme lancé dans le terminal pendant la mesure : émet et s'arrête.
            bench::EMIT_OPTION => std::process::exit(i32::from(bench::emit().is_err())),
            _ => rest.push(arg),
        }
    }
    let _ = REQUESTED.set(options.bench || options.command.is_some());
    let _ = OPTIONS.set(options);
    Ok(rest)
}

/// Vrai si les options demandent d'ouvrir directement sur le terminal.
pub fn requested() -> bool {
    REQUESTED.get().copied().unwrap_or(false)
}

fn options() -> &'static Options {
    OPTIONS.get_or_init(Options::default)
}

/// Commande à lancer dans le pseudo-terminal.
fn command() -> anyhow::Result<CommandBuilder> {
    let options = options();
    if options.bench {
        let mut command = CommandBuilder::new(std::env::current_exe()?);
        command.arg(bench::EMIT_OPTION);
        return Ok(command);
    }
    let Some(line) = &options.command else {
        return Ok(CommandBuilder::new_default_prog());
    };
    // Lancée par le shell de l'utilisateur, avec son PATH.
    #[cfg(unix)]
    let mut command = {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut command = CommandBuilder::new(shell);
        command.args(["-ic", line]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        let mut command = CommandBuilder::new(shell);
        command.args(["/C", line]);
        command
    };
    // Le prototype ne doit jamais mettre à jour l'installation de Claude Code.
    command.env("DISABLE_AUTOUPDATER", "1");
    Ok(command)
}

/// Construit le volet. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(_window: &mut Window, cx: &mut App) -> Pane {
    // Ces raccourcis de la racine voleraient des touches au programme.
    cx.bind_keys(
        ["tab", "shift-tab", "ctrl-c"].map(|keys| KeyBinding::new(keys, NoAction, Some(CONTEXT))),
    );
    let focus = cx.focus_handle();
    let view = cx.new(|_| TerminalView {
        focus: focus.clone(),
        session: None,
        error: None,
        exited: None,
        marked: None,
        geometry: Geometry::default(),
        selecting: false,
        pressed: None,
        mouse_cell: (0, 0),
        scroll: px(0.),
        bench: options().bench.then(bench::Bench::default),
        tasks: Vec::new(),
        subscriptions: Vec::new(),
    });
    Pane {
        view: view.into(),
        focus,
    }
}

pub struct TerminalView {
    focus: FocusHandle,
    session: Option<Session>,
    /// Le lancement a échoué.
    error: Option<String>,
    /// Le programme est terminé, avec son code.
    exited: Option<Option<u32>>,
    /// Texte en cours de composition (touche morte, IME).
    marked: Option<String>,
    geometry: Geometry,
    selecting: bool,
    /// Bouton dont l'appui a été rapporté au programme.
    pressed: Option<u8>,
    mouse_cell: (usize, usize),
    /// Reste de défilement inférieur à une ligne.
    scroll: Pixels,
    bench: Option<bench::Bench>,
    /// Écoute de la session et clôture des mises à jour synchronisées.
    tasks: Vec<Task<()>>,
    subscriptions: Vec<Subscription>,
}

impl TerminalView {
    /// Lance le programme à la première image, quand la taille de la grille est connue.
    fn ensure_session(&mut self, size: GridSize, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() || self.error.is_some() {
            return;
        }
        let spawned = command().and_then(|command| Session::spawn(command, size));
        let (session, messages) = match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                if self.bench.is_some() {
                    eprintln!("bench_terminal : {error:#}");
                    std::process::exit(1);
                }
                self.error = Some(format!("{error:#}"));
                return;
            }
        };
        self.session = Some(session);
        self.exited = None;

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
            Msg::Exited(code) => {
                self.exited = Some(code);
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
                let session::Emulator { term, parser } = &mut *emulator;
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

    fn selection_text(&self) -> Option<String> {
        let text = self
            .session
            .as_ref()?
            .emulator
            .lock()
            .term
            .selection_to_string()?;
        (!text.is_empty()).then_some(text)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_item(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        if let Some(text) = item.and_then(|item| item.text()) {
            let bytes = keys::paste(&text, self.mode());
            self.send(bytes, cx);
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
            let item = cx.read_from_clipboard();
            self.paste_item(item, cx);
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
            if report {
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

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.bench.is_some() {
            return;
        }
        let Some((point, side)) = self.grid_point(event.position) else {
            return;
        };
        let (column, line, _) = self.geometry.cell_at(event.position);
        self.mouse_cell = (column, line);

        if event.button == MouseButton::Left && event.modifiers.secondary(cx) {
            let link = self
                .session
                .as_ref()
                .and_then(|s| links::link_at(&s.emulator.lock().term, point));
            if let Some(link) = link {
                cx.open_url(&link.url);
                return;
            }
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
            // Clic droit : copie la sélection, sinon colle (comme Windows Terminal).
            MouseButton::Right => {
                if self.selection_text().is_some() {
                    self.copy(cx);
                    if let Some(session) = &self.session {
                        session.emulator.lock().term.selection = None;
                    }
                    cx.notify();
                } else {
                    let item = cx.read_from_clipboard();
                    self.paste_item(item, cx);
                }
            }
            _ => {}
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, inside: bool, cx: &mut Context<Self>) {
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

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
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

    fn scroll_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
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

    /// Bandeau affiché quand le programme est terminé ou n'a pas pu démarrer.
    fn status(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(format!("{error} (Entrée pour réessayer)"));
        }
        let code = self.exited?;
        let code = code.map_or_else(String::new, |c| format!(" (code {c})"));
        Some(format!("Programme terminé{code}. Entrée pour relancer."))
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(rgb(colors::BACKGROUND))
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
                    .bg(rgb(colors::SELECTION))
                    .text_color(rgb(colors::FOREGROUND))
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

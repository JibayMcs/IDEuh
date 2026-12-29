//! Un programme dans un pseudo-terminal, relié à l'émulateur d'alacritty. D'où vient le
//! pseudo-terminal est l'affaire de [`Pty`] : le cœur d'IDEuh ([`super::hosted`]) ou, pour le
//! prototype, portable-pty directement ([`super::local`]). La sortie arrive en octets bruts par
//! [`Feed`], depuis le fil de lecture : l'émulateur décode l'UTF-8 lui-même.

use std::cell::Cell as StdCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{ClearMode, Handler, Processor, Rgb};
use portable_pty::PtySize;
use smol::channel::{Receiver, Sender};

use super::colors;

/// Historique, comme le réglage par défaut de la version Tauri.
pub const SCROLLBACK: usize = 10_000;
/// Plafond en octets des cellules de l'historique. Chaque ligne occupe toute la largeur de la
/// grille, même vide : sans ce plafond, une fenêtre large multiplie la mémoire du terminal.
const SCROLLBACK_BYTES: usize = 32 * 1024 * 1024;

/// Nombre de lignes d'historique gardées pour une grille de `columns` colonnes, sur les `wanted`
/// demandées. Les rares cellules à contenu annexe (accents combinants, liens) ne sont pas comptées.
fn scrollback_lines(columns: u16, wanted: usize) -> usize {
    let line = usize::from(columns.max(1)) * size_of::<Cell>();
    (SCROLLBACK_BYTES / line).min(wanted)
}

fn config(columns: u16, scrollback: usize) -> Config {
    Config {
        scrolling_history: scrollback_lines(columns, scrollback),
        ..Config::default()
    }
}

/// Ce que la session signale à l'interface.
pub enum Msg {
    /// Nouvelle sortie à afficher. Un seul message tant qu'elle n'a pas été dessinée.
    Wake,
    /// Une mise à jour synchronisée est ouverte : à clore de force passé ce délai.
    Sync(Instant),
    /// Titre demandé par le programme, avec l'instant où il a été analysé et le nombre d'octets
    /// lus à ce moment.
    Title(String, Instant, u64),
    /// Copie demandée par le programme (OSC 52).
    Clipboard(String),
    /// Cloche (`\a`).
    Bell,
    /// La commande d'une conversation vient d'être redemandée au cœur : ce qui a été retenu.
    Prepared(Prepared),
    Exited(Option<u32>),
    /// Le programme n'a pas pu être lancé.
    Failed(String),
}

/// Options avec lesquelles une conversation repart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// Sans demande de permissions.
    pub bypass: bool,
    /// Options de Claude des réglages.
    pub options: Vec<String>,
}

/// Fin d'un programme : le canal ne transporte rien, il se ferme quand le programme est fini.
pub type Ended = Receiver<()>;

/// Taille de la grille en cellules et d'une cellule en pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub columns: u16,
    pub lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl GridSize {
    pub fn pty(self) -> PtySize {
        PtySize {
            rows: self.lines,
            cols: self.columns,
            pixel_width: self.columns.saturating_mul(self.cell_width),
            pixel_height: self.lines.saturating_mul(self.cell_height),
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.lines)
    }

    fn columns(&self) -> usize {
        usize::from(self.columns)
    }
}

/// Le programme, vu de l'interface. Aucune méthode ne bloque ni n'échoue : un programme parti est
/// signalé à part ([`Msg::Exited`]).
pub trait Pty: Send + Sync {
    /// Octets tapés, dans l'ordre des appels.
    fn write(&self, bytes: Vec<u8>);
    fn resize(&self, size: GridSize);
    fn kill(&self);
    /// Fin réelle du programme, qui peut survivre un moment à [`Self::kill`] ; `None` : inconnue.
    fn ended(&self) -> Option<Ended> {
        None
    }
    /// Dossier courant du programme, si le système le dit.
    fn cwd(&self) -> Option<PathBuf> {
        None
    }
}

/// Ce qu'il faut pour créer une session.
#[derive(Debug, Clone, Copy)]
pub struct Setup {
    pub size: GridSize,
    /// Lignes d'historique demandées.
    pub scrollback: usize,
    pub light: bool,
}

/// État lu par le fil de lecture quand le programme interroge le terminal.
struct Shared {
    size: Mutex<GridSize>,
    light: AtomicBool,
    bytes_read: AtomicU64,
}

/// Reçoit les demandes de l'émulateur (réponses aux requêtes du programme, titre, copie).
#[derive(Clone)]
pub struct Listener {
    pty: Arc<dyn Pty>,
    ui: Sender<Msg>,
    shared: Arc<Shared>,
}

impl Listener {
    fn reply(&self, text: String) {
        self.pty.write(text.into_bytes());
    }

    fn tell(&self, message: Msg) {
        // Un échec signifie que la vue n'est plus là : rien à faire.
        let _ = self.ui.try_send(message);
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => self.reply(text),
            Event::ColorRequest(index, format) => {
                let palette = colors::palette(self.shared.light.load(Ordering::Relaxed));
                let rgb = colors::default_rgb(index, palette);
                self.reply(format(Rgb {
                    r: (rgb >> 16) as u8,
                    g: (rgb >> 8) as u8,
                    b: rgb as u8,
                }));
            }
            Event::TextAreaSizeRequest(format) => {
                if let Ok(size) = self.shared.size.lock() {
                    self.reply(format(WindowSize {
                        num_lines: size.lines,
                        num_cols: size.columns,
                        cell_width: size.cell_width,
                        cell_height: size.cell_height,
                    }));
                }
            }
            Event::Title(title) => {
                let bytes = self.shared.bytes_read.load(Ordering::Relaxed);
                self.tell(Msg::Title(title, Instant::now(), bytes));
            }
            Event::ClipboardStore(_, text) => self.tell(Msg::Clipboard(text)),
            Event::Bell => self.tell(Msg::Bell),
            _ => {}
        }
    }
}

/// L'émulateur et son analyseur de séquences, protégés ensemble.
pub struct Emulator {
    pub term: Term<Listener>,
    pub parser: Processor,
    /// Début d'un caractère UTF-8 dont la suite n'est pas encore lue.
    partial: Vec<u8>,
}

impl Emulator {
    /// Analyse de la sortie, en ne donnant à vte que des caractères entiers : quand il complète
    /// lui-même un caractère coupé entre deux lectures, vte 0.15 peut perdre celui qui suit.
    fn advance(&mut self, bytes: &[u8]) {
        let joined;
        let bytes = if self.partial.is_empty() {
            bytes
        } else {
            joined = [&std::mem::take(&mut self.partial), bytes].concat();
            &joined
        };
        let (whole, partial) = bytes.split_at(bytes.len() - partial_utf8(bytes));
        self.partial.extend_from_slice(partial);
        self.parser.advance(&mut self.term, whole);
    }
}

/// Nombre d'octets, en fin de `bytes`, qui commencent un caractère sans le finir.
fn partial_utf8(bytes: &[u8]) -> usize {
    let tail = &bytes[bytes.len().saturating_sub(3)..];
    let Some(lead) = tail.iter().rposition(|&byte| byte >= 0xC0) else {
        return 0;
    };
    match std::str::from_utf8(&tail[lead..]) {
        Err(error) if error.error_len().is_none() => tail.len() - lead,
        _ => 0,
    }
}

/// Entrée de la sortie du programme, à appeler depuis le fil qui la lit.
pub struct Feed {
    emulator: Arc<FairMutex<Emulator>>,
    dirty: Arc<AtomicBool>,
    ui: Sender<Msg>,
    shared: Arc<Shared>,
}

impl Feed {
    /// Donne de la sortie à l'émulateur ; faux si plus personne ne la regarde.
    pub fn output(&self, bytes: &[u8]) -> bool {
        let read = bytes.len() as u64;
        self.shared.bytes_read.fetch_add(read, Ordering::Relaxed);
        let deadline = {
            let mut emulator = self.emulator.lock();
            emulator.advance(bytes);
            emulator.parser.sync_timeout().sync_timeout()
        };
        if let Some(deadline) = deadline {
            let _ = self.ui.try_send(Msg::Sync(deadline));
        }
        if !self.dirty.swap(true, Ordering::AcqRel) {
            return self.ui.try_send(Msg::Wake).is_ok();
        }
        !self.ui.is_closed()
    }

    pub fn tell(&self, message: Msg) {
        let _ = self.ui.try_send(message);
    }
}

pub struct Session {
    pub emulator: Arc<FairMutex<Emulator>>,
    /// Levé par le fil de lecture, baissé par l'interface quand elle dessine.
    pub dirty: Arc<AtomicBool>,
    shared: Arc<Shared>,
    scrollback: StdCell<usize>,
    pty: Arc<dyn Pty>,
}

impl Session {
    /// Émulateur prêt à recevoir la sortie de `pty` par [`Feed`].
    pub fn new(pty: Arc<dyn Pty>, setup: Setup) -> (Self, Feed, Receiver<Msg>) {
        let Setup {
            size,
            scrollback,
            light,
        } = setup;
        let (ui, messages) = smol::channel::unbounded();
        let shared = Arc::new(Shared {
            size: Mutex::new(size),
            light: AtomicBool::new(light),
            bytes_read: AtomicU64::new(0),
        });
        let listener = Listener {
            pty: pty.clone(),
            ui: ui.clone(),
            shared: shared.clone(),
        };
        let emulator = Arc::new(FairMutex::new(Emulator {
            term: Term::new(config(size.columns, scrollback), &size, listener),
            parser: Processor::new(),
            partial: Vec::new(),
        }));
        let dirty = Arc::new(AtomicBool::new(false));
        let feed = Feed {
            emulator: emulator.clone(),
            dirty: dirty.clone(),
            ui,
            shared: shared.clone(),
        };
        let session = Self {
            emulator,
            dirty,
            shared,
            scrollback: StdCell::new(scrollback),
            pty,
        };
        (session, feed, messages)
    }

    pub fn write(&self, bytes: Vec<u8>) {
        self.pty.write(bytes);
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        self.pty.cwd()
    }

    /// Couleurs annoncées au programme qui les demande.
    pub fn set_light(&self, light: bool) {
        self.shared.light.store(light, Ordering::Relaxed);
    }

    /// Arrête le programme ; sa fin arrive par les messages de la session.
    pub fn kill(&self) {
        self.pty.kill();
    }

    pub fn ended(&self) -> Option<Ended> {
        self.pty.ended()
    }

    pub fn set_scrollback(&self, lines: usize) {
        if self.scrollback.replace(lines) != lines {
            let mut emulator = self.emulator.lock();
            let columns = u16::try_from(emulator.term.columns()).unwrap_or(u16::MAX);
            emulator.term.set_options(config(columns, lines));
        }
    }

    pub fn resize(&self, size: GridSize) {
        {
            let Ok(mut current) = self.shared.size.lock() else {
                return;
            };
            if *current == size {
                return;
            }
            *current = size;
        }
        {
            let mut emulator = self.emulator.lock();
            let config = config(size.columns, self.scrollback.get());
            // Le plafond est posé avant l'élargissement et après le rétrécissement : la grille
            // ne dépasse ainsi jamais le budget, et un rétrécissement ne perd rien.
            let widening = usize::from(size.columns) > emulator.term.columns();
            if widening {
                emulator.term.set_options(config.clone());
            }
            emulator.term.resize(size);
            if !widening {
                emulator.term.set_options(config);
            }
        }
        self.pty.resize(size);
    }

    /// Sélectionne tout, historique compris.
    pub fn select_all(&self) {
        let mut emulator = self.emulator.lock();
        let term = &mut emulator.term;
        let start = Point::new(term.topmost_line(), Column(0));
        let end = Point::new(term.bottommost_line(), term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        term.selection = Some(selection);
    }

    /// Efface l'historique et ce qui précède la ligne du curseur, qui passe en haut : l'invite
    /// reste, comme avec xterm. Un programme plein écran garde son affichage.
    pub fn clear(&self) {
        let mut emulator = self.emulator.lock();
        let term = &mut emulator.term;
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        term.selection = None;
        let above = usize::try_from(term.grid().cursor.point.line.0).unwrap_or(0);
        term.scroll_up(above);
        term.move_up(above);
        term.clear_screen(ClearMode::Saved);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.pty.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;

    impl Pty for Nothing {
        fn write(&self, _: Vec<u8>) {}
        fn resize(&self, _: GridSize) {}
        fn kill(&self) {}
    }

    /// Le texte affiché ne dépend pas de la façon dont la sortie est découpée.
    #[test]
    fn characters_survive_any_split() {
        let text = "été 🦀 漢字 à";
        let shown = |cut: usize, step: usize| {
            let setup = Setup {
                size: GridSize {
                    columns: 40,
                    lines: 2,
                    cell_width: 8,
                    cell_height: 16,
                },
                scrollback: 0,
                light: false,
            };
            let (session, feed, _messages) = Session::new(Arc::new(Nothing), setup);
            let (first, rest) = text.as_bytes().split_at(cut);
            feed.output(first);
            for part in rest.chunks(step) {
                feed.output(part);
            }
            let emulator = session.emulator.lock();
            let end = Point::new(emulator.term.topmost_line(), Column(39));
            let start = Point::new(end.line, Column(0));
            emulator.term.bounds_to_string(start, end)
        };
        for cut in 0..text.len() {
            for step in [1, 2, 3, 5, text.len()] {
                assert_eq!(
                    shown(cut, step).trim_end(),
                    text,
                    "coupé à {cut} par {step}"
                );
            }
        }
        // Un octet invalide n'est pas retenu.
        assert_eq!(partial_utf8(b"a\xff"), 0);
        assert_eq!(partial_utf8(b"a\xf0\x9f"), 2);
    }
}

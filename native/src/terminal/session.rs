//! Un programme dans un pseudo-terminal (portable-pty) relié à l'émulateur d'alacritty.
//!
//! Trois fils : lecture (alimente l'émulateur), écriture (garde l'ordre des frappes sans jamais
//! bloquer l'interface) et attente de la fin du programme (sous ConPTY, la lecture ne se
//! termine pas d'elle-même).

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Config;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use anyhow::{Context as _, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use smol::channel::{Receiver, Sender};

use super::colors;

/// Historique, comme le réglage par défaut de la version Tauri.
const SCROLLBACK: usize = 10_000;
/// Plafond en octets des cellules de l'historique. Chaque ligne occupe toute la largeur de la
/// grille, même vide : sans ce plafond, une fenêtre large multiplie la mémoire du terminal.
const SCROLLBACK_BYTES: usize = 32 * 1024 * 1024;

/// Nombre de lignes d'historique gardées pour une grille de `columns` colonnes. Les rares
/// cellules à contenu annexe (accents combinants, liens) ne sont pas comptées.
fn scrollback_lines(columns: u16) -> usize {
    let line = usize::from(columns.max(1)) * size_of::<Cell>();
    (SCROLLBACK_BYTES / line).min(SCROLLBACK)
}

fn config(columns: u16) -> Config {
    Config {
        scrolling_history: scrollback_lines(columns),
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
    Exited(Option<u32>),
}

/// Taille de la grille en cellules et d'une cellule en pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub columns: u16,
    pub lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl GridSize {
    fn pty(self) -> PtySize {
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

/// Reçoit les demandes de l'émulateur (réponses aux requêtes du programme, titre, copie).
#[derive(Clone)]
pub struct Listener {
    input: mpsc::Sender<Vec<u8>>,
    ui: Sender<Msg>,
    size: Arc<Mutex<GridSize>>,
    bytes_read: Arc<AtomicU64>,
}

impl Listener {
    fn reply(&self, text: String) {
        // Un échec signifie que le programme est parti : rien à faire.
        let _ = self.input.send(text.into_bytes());
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => self.reply(text),
            Event::ColorRequest(index, format) => {
                let rgb = colors::default_rgb(index);
                self.reply(format(Rgb {
                    r: (rgb >> 16) as u8,
                    g: (rgb >> 8) as u8,
                    b: rgb as u8,
                }));
            }
            Event::TextAreaSizeRequest(format) => {
                if let Ok(size) = self.size.lock() {
                    self.reply(format(WindowSize {
                        num_lines: size.lines,
                        num_cols: size.columns,
                        cell_width: size.cell_width,
                        cell_height: size.cell_height,
                    }));
                }
            }
            Event::Title(title) => {
                let bytes = self.bytes_read.load(Ordering::Relaxed);
                let _ = self.ui.try_send(Msg::Title(title, Instant::now(), bytes));
            }
            Event::ClipboardStore(_, text) => {
                let _ = self.ui.try_send(Msg::Clipboard(text));
            }
            _ => {}
        }
    }
}

/// L'émulateur et son analyseur de séquences, protégés ensemble.
pub struct Emulator {
    pub term: Term<Listener>,
    pub parser: Processor,
}

pub struct Session {
    pub emulator: Arc<FairMutex<Emulator>>,
    /// Levé par le fil de lecture, baissé par l'interface quand elle dessine.
    pub dirty: Arc<AtomicBool>,
    size: Arc<Mutex<GridSize>>,
    input: mpsc::Sender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl Session {
    pub fn spawn(mut command: CommandBuilder, size: GridSize) -> Result<(Self, Receiver<Msg>)> {
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "ideuh");
        if let Ok(cwd) = std::env::current_dir() {
            command.cwd(cwd);
        }

        let pair = native_pty_system()
            .openpty(size.pty())
            .context("ouverture du pseudo-terminal")?;
        let mut child = pair
            .slave
            .spawn_command(command)
            .context("lancement impossible")?;
        // Sans cela la lecture ne verrait jamais la fin du programme.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let killer = child.clone_killer();

        let (input, input_rx) = mpsc::channel::<Vec<u8>>();
        let (ui, ui_rx) = smol::channel::unbounded();
        let shared_size = Arc::new(Mutex::new(size));
        let bytes_read = Arc::new(AtomicU64::new(0));
        let listener = Listener {
            input: input.clone(),
            ui: ui.clone(),
            size: shared_size.clone(),
            bytes_read: bytes_read.clone(),
        };
        let emulator = Arc::new(FairMutex::new(Emulator {
            term: Term::new(config(size.columns), &size, listener),
            parser: Processor::new(),
        }));
        let dirty = Arc::new(AtomicBool::new(false));

        std::thread::Builder::new()
            .name("pty-entree".into())
            .spawn(move || {
                for data in input_rx {
                    if writer
                        .write_all(&data)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        {
            let (emulator, dirty, ui) = (emulator.clone(), dirty.clone(), ui.clone());
            std::thread::Builder::new()
                .name("pty-sortie".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        let n = match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        };
                        bytes_read.fetch_add(n as u64, Ordering::Relaxed);
                        let deadline = {
                            let mut emulator = emulator.lock();
                            let Emulator { term, parser } = &mut *emulator;
                            parser.advance(term, &buf[..n]);
                            parser.sync_timeout().sync_timeout()
                        };
                        if let Some(deadline) = deadline {
                            let _ = ui.try_send(Msg::Sync(deadline));
                        }
                        if !dirty.swap(true, Ordering::AcqRel) && ui.try_send(Msg::Wake).is_err() {
                            break;
                        }
                    }
                })?;
        }

        std::thread::Builder::new()
            .name("pty-attente".into())
            .spawn(move || {
                let code = child.wait().ok().map(|status| status.exit_code());
                let _ = ui.try_send(Msg::Exited(code));
            })?;

        let session = Self {
            emulator,
            dirty,
            size: shared_size,
            input,
            master: pair.master,
            killer,
        };
        Ok((session, ui_rx))
    }

    pub fn write(&self, bytes: Vec<u8>) {
        // Un échec signifie que le programme est parti : la fin est signalée à part.
        let _ = self.input.send(bytes);
    }

    pub fn resize(&self, size: GridSize) {
        {
            let Ok(mut current) = self.size.lock() else {
                return;
            };
            if *current == size {
                return;
            }
            *current = size;
        }
        {
            let mut emulator = self.emulator.lock();
            // Le plafond est posé avant l'élargissement et après le rétrécissement : la grille
            // ne dépasse ainsi jamais le budget, et un rétrécissement ne perd rien.
            let widening = usize::from(size.columns) > emulator.term.columns();
            if widening {
                emulator.term.set_options(config(size.columns));
            }
            emulator.term.resize(size);
            if !widening {
                emulator.term.set_options(config(size.columns));
            }
        }
        // Échoue seulement si le programme est déjà parti.
        let _ = self.master.resize(size.pty());
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Échoue si le programme est déjà terminé.
        let _ = self.killer.kill();
    }
}

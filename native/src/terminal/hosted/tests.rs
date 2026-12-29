//! De vrais programmes dans un pseudo-terminal du cœur, jusqu'à la grille de l'émulateur.

use std::time::Duration;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
#[cfg(unix)]
use alacritty_terminal::{
    index::Line,
    term::{Term, TermMode, cell::Flags},
    vte::ansi::{Color, NamedColor, Rgb},
};
use ideuh_core::core::AppPaths;
use ideuh_core::settings::{Settings, SettingsState};
use tempfile::TempDir;

use super::*;
use crate::terminal::session::SCROLLBACK;

struct Bench {
    dir: TempDir,
    core: Core,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        // Aucun projet ouvert : seul le bypass autorise ce dossier.
        settings.security.bypass_permissions = true;
        if cfg!(unix) {
            settings.terminal.shell = "/bin/sh".into();
        }
        let paths = AppPaths::under(dir.path());
        let (core, _) = crate::app::core(paths, SettingsState::new(settings));
        Self { dir, core }
    }

    fn cwd(&self) -> String {
        self.dir.path().to_string_lossy().into_owned()
    }

    fn start(&self, launch: Launch) -> (Session, Receiver<Msg>) {
        let setup = Setup {
            size: size(60, 12),
            scrollback: SCROLLBACK,
            light: false,
        };
        spawn(&self.core, &WorkspaceId::tab(1), launch, setup)
    }

    fn run(&self, program: &str, args: &[&str]) -> (Session, Receiver<Msg>) {
        self.start(Launch::Command {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            cwd: self.cwd(),
            // Le test ne met jamais à jour l'installation de Claude Code.
            env: vec![("DISABLE_AUTOUPDATER".into(), "1".into())],
        })
    }
}

fn size(columns: u16, lines: u16) -> GridSize {
    GridSize {
        columns,
        lines,
        cell_width: 8,
        cell_height: 16,
    }
}

/// Messages reçus jusqu'à celui que `last` reconnaît.
fn until(messages: &Receiver<Msg>, last: impl Fn(&Msg) -> bool) -> Vec<Msg> {
    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let next = smol::block_on(smol::future::or(
            async { messages.recv().await.ok() },
            async {
                smol::Timer::at(deadline).await;
                None
            },
        ));
        let message = next.expect("message attendu du terminal");
        let done = last(&message);
        seen.push(message);
        if done {
            return seen;
        }
    }
}

/// Code de sortie du programme, une fois toute sa sortie analysée.
fn exit(messages: &Receiver<Msg>) -> Option<u32> {
    match until(messages, |m| matches!(m, Msg::Exited(_) | Msg::Failed(_))).pop() {
        Some(Msg::Exited(code)) => code,
        Some(Msg::Failed(error)) => panic!("lancement impossible : {error}"),
        _ => unreachable!(),
    }
}

/// Texte de la grille, historique compris.
fn text(session: &Session) -> String {
    let emulator = session.emulator.lock();
    let term = &emulator.term;
    term.bounds_to_string(
        Point::new(term.topmost_line(), Column(0)),
        Point::new(term.bottommost_line(), term.last_column()),
    )
}

/// Attend que la grille réponde à `check`.
#[cfg(unix)]
fn shown(session: &Session, what: &str, check: impl Fn(&str) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !check(&text(session)) {
        assert!(
            std::time::Instant::now() < deadline,
            "{what} : {}",
            text(session)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn find<T>(term: &Term<T>, wanted: char) -> Point {
    let cells = term.grid().display_iter();
    let found = cells.into_iter().find(|cell| cell.c == wanted);
    found.unwrap_or_else(|| panic!("{wanted} absent")).point
}

#[cfg(unix)]
#[test]
fn accents_emojis_and_colors_reach_the_grid() {
    let bench = Bench::new();
    // « é » et l'emoji sont coupés en deux écritures : l'émulateur recolle les octets.
    let script = r"printf 'déjà \303'; sleep 0.1; printf '\251t\303\251\r\n'
printf '\360\237'; sleep 0.1; printf '\246\200|e\314\201|\346\274\242\r\n'
printf '\033[31mR\033[38;2;1;2;3mV\033[1;48;5;196mB\033[0m\a'; exit 3";
    let (session, messages) = bench.run("/bin/sh", &["-c", script]);
    let seen = until(&messages, |m| matches!(m, Msg::Exited(_)));
    assert!(matches!(seen.last(), Some(Msg::Exited(Some(3)))));
    assert!(seen.iter().any(|m| matches!(m, Msg::Bell)), "cloche");

    let shown = text(&session);
    assert!(shown.contains("déjà été"), "{shown}");
    let emulator = session.emulator.lock();
    let term = &emulator.term;
    let cell = |c: char| term.grid()[find(term, c)].clone();
    for wide in ['🦀', '漢'] {
        assert!(cell(wide).flags.contains(Flags::WIDE_CHAR), "{wide}");
    }
    // L'accent combinant reste avec sa lettre, sur une seule cellule.
    let combined = &term.grid()[Line(1)][Column(3)];
    assert_eq!(
        (combined.c, combined.zerowidth()),
        ('e', Some(&['\u{301}'][..]))
    );
    assert_eq!(cell('R').fg, Color::Named(NamedColor::Red));
    assert_eq!(cell('V').fg, Color::Spec(Rgb { r: 1, g: 2, b: 3 }));
    assert_eq!(cell('B').bg, Color::Indexed(196));
    assert!(cell('B').flags.contains(Flags::BOLD));
}

/// Claude Code tel qu'il est installé ; sans lui, le test ne vérifie rien.
#[test]
fn claude_prints_its_version() {
    let found = std::env::var_os("PATH").is_some_and(|path| {
        let name = format!("claude{}", std::env::consts::EXE_SUFFIX);
        std::env::split_paths(&path).any(|dir| dir.join(&name).is_file())
    });
    if !found || cfg!(windows) {
        eprintln!("ignoré : `claude` absent, ou sortie sans fin sous ConPTY");
        return;
    }
    let bench = Bench::new();
    let (session, messages) = bench.run("claude", &["--version"]);
    assert_eq!(exit(&messages), Some(0), "{}", text(&session));
    let shown = text(&session);
    assert!(shown.contains("Claude Code"), "{shown}");
    assert!(shown.chars().any(|c| c.is_ascii_digit()), "{shown}");
}

/// Un shell reçoit les frappes (même avant d'être lancé), la taille et le collage, dit où il est,
/// et s'arrête avec sa session.
#[cfg(unix)]
#[test]
fn a_shell_types_resizes_and_stops_with_its_session() {
    let bench = Bench::new();
    let (session, _messages) = bench.start(Launch::Shell { cwd: bench.cwd() });
    session.write("echo saisie-$((40 + 2))-été\r".as_bytes().to_vec());
    session.resize(size(100, 30));
    shown(&session, "écho", |text| text.contains("saisie-42-été"));
    session.write(b"stty size; mkdir -p sous; cd sous; echo pret-$((1 + 1))\r".to_vec());
    shown(&session, "taille", |text| {
        text.contains("30 100") && text.contains("pret-2")
    });
    if cfg!(target_os = "linux") {
        assert!(session.cwd().unwrap().ends_with("sous"));
    }
    // Collage encadré, demandé par le programme.
    assert!(!bracketed(&session));
    session.write(b"printf '\\033[?2004h'\r".to_vec());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !bracketed(&session) {
        assert!(std::time::Instant::now() < deadline, "collage encadré");
        std::thread::sleep(Duration::from_millis(10));
    }

    let owner = WorkspaceId::tab(1);
    let running = || (0..4).any(|id| bench.core.pty.write(id, String::new()).is_ok());
    assert!(running());
    assert!(bench.core.pty.busy(&owner).is_empty(), "un shell au repos");
    drop(session);
    assert!(!running(), "programme encore suivi après la fermeture");
}

#[cfg(unix)]
fn bracketed(session: &Session) -> bool {
    let emulator = session.emulator.lock();
    emulator.term.mode().contains(TermMode::BRACKETED_PASTE)
}

#[test]
fn a_program_that_cannot_start_says_why() {
    let bench = Bench::new();
    let (_session, messages) = bench.run("programme-qui-n-existe-pas", &[]);
    let seen = until(&messages, |m| matches!(m, Msg::Exited(_) | Msg::Failed(_)));
    match seen.last() {
        Some(Msg::Failed(error)) => assert!(error.contains("programme-qui"), "{error}"),
        _ => panic!("échec attendu"),
    }
}

#[cfg(unix)]
#[test]
fn clearing_keeps_the_prompt_and_selecting_all_takes_the_history() {
    let bench = Bench::new();
    let script =
        "for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16; do echo ligne-$i; done; printf invite";
    let (session, messages) = bench.run("/bin/sh", &["-c", script]);
    exit(&messages);
    session.select_all();
    let selected = session.emulator.lock().term.selection_to_string().unwrap();
    assert!(selected.starts_with("ligne-1\n") && selected.trim_end().ends_with("invite"));
    session.clear();
    assert_eq!(text(&session).trim(), "invite");
    let emulator = session.emulator.lock();
    assert_eq!(emulator.term.grid().history_size(), 0);
    assert_eq!(
        emulator.term.grid().cursor.point,
        Point::new(Line(0), Column(6))
    );
}

#[cfg(unix)]
#[test]
fn search_walks_the_history_and_wraps_around() {
    use crate::terminal::search::Search;
    use alacritty_terminal::index::Direction;

    let bench = Bench::new();
    let script = "for i in 1 2 3; do echo \"cible.$i\"; seq 20; done; echo cibleX";
    let (session, messages) = bench.run("/bin/sh", &["-c", script]);
    exit(&messages);
    let mut emulator = session.emulator.lock();
    let term = &mut emulator.term;
    // Texte littéral (le point n'est pas un joker), casse ignorée sans majuscule.
    let mut search = Search::new("cible.").unwrap();
    let mut found = Vec::new();
    for again in [false, true, true, true] {
        assert!(search.go(term, Direction::Left, again));
        let line = term
            .selection
            .as_ref()
            .unwrap()
            .to_range(term)
            .unwrap()
            .start
            .line;
        let row = term.bounds_to_string(
            Point::new(line, Column(0)),
            Point::new(line, term.last_column()),
        );
        found.push(row.trim().to_string());
        assert_eq!(search.visible(term).len(), 1);
    }
    assert_eq!(found, ["cible.3", "cible.2", "cible.1", "cible.3"]);
    assert!(search.go(term, Direction::Right, true));
    assert!(term.grid().display_offset() > 0, "retour au début");
    assert!(Search::new("CIBLE.").is_some_and(|mut s| !s.go(term, Direction::Left, false)));
    assert!(Search::new("").is_none());
}

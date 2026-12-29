//! Le débogage dans la fenêtre d'un projet sans affichage : points d'arrêt dans la marge, et une
//! session complète avec CodeLLDB quand la boîte à outils l'a déjà installé.

#[cfg(unix)]
mod closing;
#[cfg(unix)]
mod running;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
use gpui_component::Root;
use gpui_component::dock::DockPlacement;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::dap_session::{ConsoleKind, DebugStatus};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{local_store, toolchain};

use super::variables::Row;
use super::{DebugView, Layer};
use crate::app::{self, AppState};
use crate::editor::EditorView;
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::workspace::WorkspaceView;

struct Bench {
    _base: tempfile::TempDir,
    root: PathBuf,
    core: Core,
    project: Entity<WorkspaceView>,
    debug: Entity<DebugView>,
    editor: Entity<EditorView>,
}

#[track_caller]
fn wait<T>(
    cx: &mut VisualTestContext,
    what: &str,
    mut check: impl FnMut(&mut VisualTestContext) -> Option<T>,
) -> T {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if let Some(value) = check(cx) {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "attente : {what}"
        );
        cx.executor().advance_clock(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Un projet ouvert, avec `files` et les points d'arrêt `saved` déjà enregistrés.
fn open<'a>(
    files: &[(&str, &str)],
    saved: &[(&str, &[u32])],
    cx: &'a mut TestAppContext,
) -> (Bench, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    for (name, content) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let root = root.canonical().unwrap();
    let mut settings = Settings::default();
    settings.analysis.index = false;
    if cfg!(unix) {
        settings.terminal.shell = "/bin/sh".into();
    }
    let (core, requests) = app::core(AppPaths::under(base.path()), SettingsState::new(settings));
    let saved = saved.iter().map(|(name, lines)| {
        let lines: &[u32] = lines;
        (root.join(name).slash(), lines.to_vec())
    });
    let store = core.paths.data_dir().unwrap().join(local_store::FILE);
    local_store::save_breakpoints(&store, &root.slash(), &saved.collect()).unwrap();

    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        ui::init(&state, cx);
        state
    });
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let slot = slot.clone();
        move |window, cx| {
            let view = cx.new(|cx| MainWindow::new(state, window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let main: Entity<MainWindow> = slot.borrow_mut().take().unwrap();
    let id = ideuh_core::tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&id))
    });
    let (debug, editor) = project.read_with(cx, |p, _| (p.debug().clone(), p.editor().clone()));
    wait(cx, "points d'arrêt lus", |cx| {
        debug.read_with(cx, |d, _| d.project.is_some().then_some(()))
    });
    let bench = Bench {
        _base: base,
        root,
        core,
        project,
        debug,
        editor,
    };
    (bench, cx)
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.core.dap.kill_all();
        self.core.pty.kill_all();
    }
}

impl Bench {
    fn show(&self, name: &str, line: u32, cx: &mut VisualTestContext) {
        let path = self.root.join(name);
        self.editor.update_in(cx, |e, window, cx| {
            e.open_at(path.clone(), Some((line, 1).into()), window, cx);
        });
        wait(cx, name, |cx| {
            self.editor.read_with(cx, |e, _| e.state(&path).map(|_| ()))
        });
    }

    /// Lignes marquées dans la marge.
    fn marks(&self, name: &str, layer: Layer, cx: &mut VisualTestContext) -> Vec<u32> {
        let marks = self
            .editor
            .read_with(cx, |e, _| e.marks(&self.root.join(name), layer));
        marks.iter().map(|mark| mark.line).collect()
    }

    /// Attend que le fichier commun avec la version Tauri donne ces points d'arrêt.
    #[track_caller]
    fn saved(&self, name: &str, lines: &[u32], cx: &mut VisualTestContext) {
        let store = self.core.paths.data_dir().unwrap().join(local_store::FILE);
        let (root, path) = (self.root.slash(), self.root.join(name).slash());
        wait(cx, &format!("{lines:?} enregistrés"), |_| {
            let store = local_store::read(&store).unwrap().unwrap();
            let files = &store.breakpoints[&root];
            (files.get(&path).map_or(&[][..], Vec::as_slice) == lines).then_some(())
        });
    }

    #[track_caller]
    fn stopped_at(&self, line: u32, cx: &mut VisualTestContext) {
        wait(cx, &format!("arrêt ligne {line}"), |cx| {
            self.debug.read_with(cx, |d, _| {
                let at = d.state.current.as_ref().map(|(_, line)| *line);
                let loaded = d.rows.iter().any(|row| matches!(row, Row::Variable { .. }));
                (d.state.status == DebugStatus::Stopped && at == Some(line) && loaded).then_some(())
            })
        });
    }

    fn console(&self, kind: ConsoleKind, text: &str, cx: &mut VisualTestContext) -> bool {
        self.debug.read_with(cx, |d, _| {
            let mut lines = (0..).map_while(|index| d.console.get(index));
            lines.any(|(k, t)| *k == kind && t.contains(text))
        })
    }
}

#[gpui::test]
fn breakpoints_live_in_the_margin_and_are_saved(cx: &mut TestAppContext) {
    let files = [("a.rs", "un\ndeux\ntrois\nquatre\n"), ("b.rs", "un\n")];
    let (bench, cx) = open(&files, &[("a.rs", &[2])], cx);
    assert_eq!(bench.marks("a.rs", Layer::Breakpoints, cx), [2]);

    // F9 à la ligne du curseur.
    bench.show("a.rs", 4, cx);
    cx.simulate_keystrokes("f9");
    assert_eq!(bench.marks("a.rs", Layer::Breakpoints, cx), [2, 4]);
    bench.saved("a.rs", &[2, 4], cx);

    // Clic dans la marge, à côté du numéro de la ligne 2.
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    let row = wait(cx, "ligne dessinée", |cx| {
        state.read_with(cx, |s, _| s.row_bounds(1))
    });
    for x in 0..80 {
        let at = point(row.left() + px(x as f32), row.center().y);
        cx.simulate_click(at, Modifiers::default());
        if bench.marks("a.rs", Layer::Breakpoints, cx) == [4] {
            break;
        }
    }
    assert_eq!(bench.marks("a.rs", Layer::Breakpoints, cx), [4]);
    bench.saved("a.rs", &[4], cx);

    // Une ligne de plus : le point d'arrêt suit, et n'est enregistré qu'avec le fichier.
    let path = bench.root.join("a.rs").slash();
    bench.show("a.rs", 1, cx);
    cx.simulate_keystrokes("enter");
    let lines = |cx: &mut VisualTestContext| {
        bench
            .debug
            .read_with(cx, |d, _| d.breakpoints.lines(&path).to_vec())
    };
    assert_eq!(lines(cx), [5]);
    bench.saved("a.rs", &[4], cx);
    cx.simulate_keystrokes("ctrl-s");
    bench.saved("a.rs", &[5], cx);

    // Onglet fermé : la marque reste à la ligne enregistrée.
    cx.simulate_keystrokes("enter");
    assert_eq!(lines(cx), [6]);
    cx.simulate_keystrokes("ctrl-z ctrl-w");
    let closed = bench.editor.read_with(cx, |e, _| e.path().is_none());
    assert!(closed);
    assert_eq!(bench.marks("a.rs", Layer::Breakpoints, cx), [5]);

    // Tout retirer, fichiers fermés compris.
    let other = bench.root.join("b.rs").slash();
    bench.debug.update(cx, |d, cx| {
        d.toggle_breakpoint(&other, 1, cx);
        d.clear_breakpoints(cx);
    });
    bench.saved("a.rs", &[], cx);
    bench.saved("b.rs", &[], cx);
    assert!(bench.marks("a.rs", Layer::Breakpoints, cx).is_empty());
}

/// Avant la lecture, la marge est vide : un clic y pose un point d'arrêt, il n'en retire jamais.
#[gpui::test]
fn clicks_made_before_the_reading_only_add(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\ndeux\ntrois\n")], &[("a.rs", &[2])], cx);
    let path = bench.root.join("a.rs").slash();
    bench.debug.update_in(cx, |d, window, cx| {
        d.project = None;
        d.toggle_breakpoint(&path, 2, cx);
        d.toggle_breakpoint(&path, 3, cx);
        d.open(window, cx);
    });
    wait(cx, "points d'arrêt relus", |cx| {
        bench
            .debug
            .read_with(cx, |d, _| d.project.is_some().then_some(()))
    });
    assert_eq!(bench.marks("a.rs", Layer::Breakpoints, cx), [2, 3]);
    bench.saved("a.rs", &[2, 3], cx);
}

#[gpui::test]
fn a_program_that_cannot_be_debugged_is_refused(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("Makefile", "tout:\n\ttrue\n")], &[], cx);
    cx.simulate_keystrokes("f5");
    wait(cx, "configurations lues", |cx| {
        bench
            .debug
            .read_with(cx, |d, _| d.configs.selected().map(|_| ()))
    });
    use gpui_component::WindowExt;
    let shown = cx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(shown, 1);
    // Rien n'a démarré : les pas à pas laissent leur raccourci libre.
    bench.debug.read_with(cx, |d, _| {
        assert_eq!(d.state.status, DebugStatus::Idle);
    });
    let steps = cx.update(|window, cx| window.is_action_available(&super::StepOver, cx));
    assert!(!steps);
}

const PROGRAM: &str = "\
struct Point {
    x: i32,
}

fn double(point: &Point) -> i32 {
    let twice = point.x * 2;
    twice
}

fn main() {
    let point = Point { x: 21 };
    let result = double(&point);
    println!(\"resultat {result}\");
}
";

/// Avec le vrai CodeLLDB, s'il est installé : le test ne télécharge rien.
#[gpui::test]
fn a_rust_program_is_debugged_with_codelldb(cx: &mut TestAppContext) {
    let status = toolchain::debugger_status();
    if !status.iter().any(|s| s.id == "codelldb" && s.installed) {
        eprintln!("CodeLLDB n'est pas installé : test ignoré");
        return;
    }
    let manifest = "[package]\nname = \"essai\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let run = "[[config]]\nid = \"essai\"\nname = \"essai\"\n\
               command = \"cargo run --target-dir cible\"\n";
    let files = [
        ("Cargo.toml", manifest),
        ("src/main.rs", PROGRAM),
        (".ideuh/run.toml", run),
    ];
    let (bench, cx) = open(&files, &[("src/main.rs", &[12])], cx);
    let main = "src/main.rs";

    // F5 lit les configurations puis lance ; le panneau s'affiche.
    cx.simulate_keystrokes("f5");
    bench.stopped_at(12, cx);
    assert_eq!(bench.marks(main, Layer::Debug, cx), [12]);
    let shown = bench
        .editor
        .read_with(cx, |e, _| e.path().map(PathBuf::from));
    assert_eq!(shown, Some(bench.root.join(main)));
    let dock = bench.project.read_with(cx, |p, _| p.dock().clone());
    assert!(dock.read_with(cx, |d, _| d.is_dock_open(DockPlacement::Bottom)));
    assert!(bench.debug.read_with(cx, |d, _| d.active));

    // La structure se déplie, puis se replie.
    let point = |cx: &mut VisualTestContext| {
        bench.debug.read_with(cx, |d, _| {
            let named = |row: &Row| matches!(row, Row::Variable { variable, .. } if variable.name == "point");
            d.rows.iter().position(named).expect("variable `point`")
        })
    };
    let field = |cx: &mut VisualTestContext| {
        bench.debug.read_with(cx, |d, _| {
            d.rows.iter().any(|row| matches!(
                row,
                Row::Variable { variable, depth: 1, .. } if variable.name == "x" && variable.value == "21"
            ))
        })
    };
    let index = point(cx);
    bench.debug.read_with(cx, |d, _| d.toggle_row(index));
    wait(cx, "champ de la structure", |cx| field(cx).then_some(()));
    bench.debug.read_with(cx, |d, _| d.toggle_row(index));
    wait(cx, "structure repliée", |cx| (!field(cx)).then_some(()));

    // Évaluation dans la console.
    bench.debug.update_in(cx, |d, window, cx| {
        let input = d.input.clone();
        input.update(cx, |input, cx| input.set_value("point.x + 1", window, cx));
        d.evaluate(window, cx);
    });
    wait(cx, "évaluation", |cx| {
        bench.console(ConsoleKind::Result, "22", cx).then_some(())
    });

    // Pas entrant, retour à l'appelant par la pile, pas sortant puis principal.
    cx.simulate_keystrokes("f11");
    bench.stopped_at(6, cx);
    let caller = bench.debug.read_with(cx, |d, _| {
        assert!(d.state.frames[0].name.contains("double"));
        d.state.frames[1].id
    });
    bench.debug.read_with(cx, |d, _| d.select_frame(caller));
    bench.stopped_at(12, cx);
    cx.simulate_keystrokes("shift-f11");
    wait(cx, "sorti de la fonction", |cx| {
        bench.debug.read_with(cx, |d, _| {
            let frame = d.state.frames.first()?;
            (d.state.status == DebugStatus::Stopped && frame.name.contains("main")).then_some(())
        })
    });
    bench.stopped_at(12, cx);
    cx.simulate_keystrokes("f10");
    bench.stopped_at(13, cx);

    // Relancer revient au point d'arrêt ; F5 continue jusqu'à la fin.
    cx.simulate_keystrokes("ctrl-shift-f5");
    bench.stopped_at(12, cx);
    cx.simulate_keystrokes("f5");
    let idle = |cx: &mut VisualTestContext| {
        bench.debug.read_with(cx, |d, _| {
            (d.state.status == DebugStatus::Idle).then_some(())
        })
    };
    wait(cx, "programme terminé", idle);
    assert!(bench.console(ConsoleKind::Out, "resultat 42", cx));
    assert!(bench.marks(main, Layer::Debug, cx).is_empty());

    // Arrêter un programme en pause.
    cx.simulate_keystrokes("f5");
    bench.stopped_at(12, cx);
    cx.simulate_keystrokes("shift-f5");
    wait(cx, "session arrêtée", idle);
}

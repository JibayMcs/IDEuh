//! L'éditeur de bout en bout, dans la fenêtre d'un projet sans affichage : onglets, disque,
//! fermeture protégée, session, recherche, positions et marges.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
use gpui_component::Root;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::local_store::{self, EditorTabs};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};

use super::{Annotation, EditorEvent, EditorView, GutterArea, Layer, LineMark, Target};
use crate::app::{self, AppState, CloseTarget};
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::workspace::WorkspaceView;

struct Bench {
    _base: tempfile::TempDir,
    project: Entity<WorkspaceView>,
    root: PathBuf,
    core: Core,
    state: Entity<AppState>,
    editor: Entity<EditorView>,
}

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
            start.elapsed() < Duration::from_secs(30),
            "attente : {what}"
        );
        cx.executor().advance_clock(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Un projet ouvert, avec `files` et les onglets `tabs` laissés par la session précédente.
fn open<'a>(
    files: &[(&str, &str)],
    tabs: &[&str],
    active: Option<&str>,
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
    let at = |name: &&str| root.join(name).slash();
    let session = EditorTabs {
        files: tabs.iter().map(at).collect(),
        active: active.map(|name| at(&name)),
    };
    local_store::save_editor_tabs(&core, &root.to_string_lossy(), &session).unwrap();

    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        ui::init(&state, cx);
        state
    });
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let (state, slot) = (state.clone(), slot.clone());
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
    let editor = project.read_with(cx, |p, _| p.editor().clone());
    wait(cx, "session lue", |cx| {
        editor.read_with(cx, |e, _| e.restored.then_some(()))
    });
    let bench = Bench {
        _base: base,
        project,
        root,
        core,
        state,
        editor,
    };
    (bench, cx)
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.core.pty.kill_all();
    }
}

impl Bench {
    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Ouvre un fichier et attend son texte.
    fn show(&self, name: &str, target: Option<Target>, cx: &mut VisualTestContext) {
        let path = self.at(name);
        self.editor.update_in(cx, |e, window, cx| {
            e.open_at(path, target, window, cx);
        });
        self.loaded(name, cx);
    }

    fn loaded(&self, name: &str, cx: &mut VisualTestContext) {
        wait(cx, name, |cx| {
            self.editor
                .read_with(cx, |e, _| e.state(&self.at(name)).map(|_| ()))
        });
    }

    fn text(&self, name: &str, cx: &mut VisualTestContext) -> String {
        self.editor.read_with(cx, |e, cx| {
            let state = e.state(&self.at(name)).expect("fichier lu");
            state.read(cx).text().to_string()
        })
    }

    /// Onglets, dans l'ordre : `*` pour un fichier modifié, crochets pour celui affiché.
    fn tabs(&self, cx: &mut VisualTestContext) -> String {
        self.editor.read_with(cx, |e, _| {
            let names = e.paths().map(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                let name = format!("{name}{}", if e.is_dirty(path) { "*" } else { "" });
                match e.path() == Some(path) {
                    true => format!("[{name}]"),
                    false => name,
                }
            });
            names.collect::<Vec<_>>().join(" ")
        })
    }

    fn cursor(&self, cx: &mut VisualTestContext) -> (u32, u32) {
        self.editor.read_with(cx, |e, cx| {
            let at = e.active_state().unwrap().read(cx).cursor_position();
            (at.line + 1, at.character + 1)
        })
    }
}

/// Répond à la confirmation affichée, et attend que l'éditeur en ait tenu compte.
fn answer(bench: &Bench, label: &str, cx: &mut VisualTestContext) {
    wait(cx, "question", |cx| {
        cx.update(|window, _| window.has_active_prompt())
            .then_some(())
    });
    let asking = |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, _| e.asking);
    let asked = asking(cx);
    // Perdre des modifications n'est pas le choix par défaut : il faut aller sur l'accord.
    cx.simulate_keystrokes(if label == "common.actions.cancel" {
        "escape"
    } else {
        "tab enter"
    });
    wait(cx, "réponse reçue", |cx| {
        (asked.is_none() || asking(cx) != asked).then_some(())
    });
}

#[gpui::test]
fn files_live_in_tabs(cx: &mut TestAppContext) {
    let files = [("a.rs", "un\n"), ("b.rs", "deux\n"), ("c.rs", "trois\n")];
    // `absent.rs` a disparu depuis la dernière session.
    let restored = ["a.rs", "absent.rs", "b.rs"];
    let (bench, cx) = open(&files, &restored, Some("b.rs"), cx);
    assert_eq!(bench.tabs(cx), "a.rs [b.rs]");
    bench.loaded("b.rs", cx);
    // Un onglet restauré n'est lu que lorsqu'on va le voir.
    let read = bench
        .editor
        .read_with(cx, |e, _| e.state(&bench.at("a.rs")).is_some());
    assert!(!read);

    bench.show("c.rs", None, cx);
    bench.show("a.rs", None, cx);
    assert_eq!(bench.tabs(cx), "[a.rs] b.rs c.rs");
    // Le focus a suivi : la frappe va au fichier affiché, et l'annuler le rend intact.
    cx.simulate_input("x");
    assert_eq!(bench.tabs(cx), "[a.rs*] b.rs c.rs");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(bench.tabs(cx), "[a.rs] b.rs c.rs");
    cx.simulate_input("x");
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "enregistré", |cx| {
        (bench.tabs(cx) == "[a.rs] b.rs c.rs").then_some(())
    });
    assert_eq!(std::fs::read_to_string(bench.at("a.rs")).unwrap(), "xun\n");

    // Ordre et fermeture : la session suit.
    bench.editor.update(cx, |e, cx| {
        e.tabs.reorder(0, 2);
        e.changed(cx);
    });
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(bench.tabs(cx), "b.rs [c.rs]");
    let root = bench.root.to_string_lossy().into_owned();
    wait(cx, "session enregistrée", |_| {
        let session = local_store::editor_tabs(&bench.core, &root).unwrap();
        let wanted = EditorTabs {
            files: vec![bench.at("b.rs").slash(), bench.at("c.rs").slash()],
            active: Some(bench.at("c.rs").slash()),
        };
        (session == wanted).then_some(())
    });

    // Renommé, modifications comprises ; puis supprimé.
    bench.loaded("c.rs", cx);
    cx.simulate_input("y");
    let (old, new) = (bench.at("c.rs"), bench.at("d.env"));
    std::fs::rename(&old, &new).unwrap();
    bench.editor.update_in(cx, |e, window, cx| {
        e.renamed(&old, &new, window, cx);
    });
    assert_eq!(bench.tabs(cx), "b.rs [d.env*]");
    assert_eq!(bench.text("d.env", cx), "ytrois\n");
    bench
        .editor
        .update_in(cx, |e, window, cx| e.renamed(&new, &old, window, cx));
    // La coloration change de sorte ; le texte et le focus restent.
    cx.simulate_input("z");
    assert_eq!(bench.text("c.rs", cx), "yztrois\n");
    // Supprimé alors que modifié : l'onglet reste, marqué (voir la suite).
    bench
        .editor
        .update_in(cx, |e, window, cx| e.removed(&old, window, cx));
    assert_eq!(bench.tabs(cx), "b.rs [c.rs*]");
    assert!(bench.editor.read_with(cx, |e, _| e.is_gone(&old)));
}

/// Un fichier supprimé ne ferme jamais un onglet modifié sans demander ; « Enregistrer » le
/// recrée.
#[gpui::test]
fn a_deleted_file_with_changes_stays_open(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\n"), ("b.rs", "deux\n")], &[], None, cx);
    bench.show("a.rs", None, cx);
    cx.simulate_input("x");
    bench.show("b.rs", None, cx);
    assert_eq!(bench.tabs(cx), "a.rs* [b.rs]");
    let (a, b) = (bench.at("a.rs"), bench.at("b.rs"));
    std::fs::remove_file(&a).unwrap();
    std::fs::remove_file(&b).unwrap();
    bench.editor.update_in(cx, |e, window, cx| {
        e.removed(&a, window, cx);
        e.removed(&b, window, cx);
    });
    // Le fichier intact se ferme ; celui qui a des modifications reste, marqué.
    assert_eq!(bench.tabs(cx), "[a.rs*]");
    assert!(bench.editor.read_with(cx, |e, _| e.is_gone(&a)));

    // Fermer demande confirmation : annulé, l'onglet reste.
    cx.simulate_keystrokes("ctrl-w");
    answer(&bench, "common.actions.cancel", cx);
    assert_eq!(bench.tabs(cx), "[a.rs*]");

    // Enregistrer le recrée, avec le texte de l'éditeur.
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "recréé", |_| a.exists().then_some(()));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "xun\n");
    wait(cx, "plus supprimé", |cx| {
        (!bench.editor.read_with(cx, |e, _| e.is_gone(&a))).then_some(())
    });
    assert_eq!(bench.tabs(cx), "[a.rs]");
}

#[gpui::test]
fn unsaved_files_are_not_closed_without_asking(cx: &mut TestAppContext) {
    let files = [("a.rs", "un\n"), ("b.rs", "deux\n"), ("c.rs", "trois\n")];
    let (bench, cx) = open(&files, &[], None, cx);
    for name in ["a.rs", "b.rs", "c.rs"] {
        bench.show(name, None, cx);
        if name != "b.rs" {
            cx.simulate_input("x");
        }
    }
    assert_eq!(bench.tabs(cx), "a.rs* b.rs [c.rs*]");
    cx.simulate_keystrokes("ctrl-w");
    answer(&bench, "common.actions.cancel", cx);
    assert_eq!(bench.tabs(cx), "a.rs* b.rs [c.rs*]");

    // Fermer l'onglet du projet les protège aussi.
    let id = bench.state.read_with(cx, |s, _| s.tabs().active.clone());
    bench.state.update(cx, |s, cx| {
        s.request_close(CloseTarget::Tab(id.clone()), cx)
    });
    answer(&bench, "common.actions.cancel", cx);
    assert!(bench.state.read_with(cx, |s, _| s.workspace(&id).is_some()));

    // Tout fermer : les fichiers enregistrés partent, les autres demandent un par un.
    let ids = bench
        .editor
        .read_with(cx, |e, _| e.tabs.iter().map(|tab| tab.id).collect());
    bench
        .editor
        .update_in(cx, |e, window, cx| e.close(ids, window, cx));
    assert_eq!(bench.tabs(cx), "a.rs* [c.rs*]");
    answer(&bench, "common.actions.cancel", cx);
    answer(&bench, "editor.unsaved.ok", cx);
    assert_eq!(bench.tabs(cx), "[a.rs*]");
    assert_eq!(
        std::fs::read_to_string(bench.at("c.rs")).unwrap(),
        "trois\n"
    );

    bench.state.update(cx, |s, cx| {
        s.request_close(CloseTarget::Tab(id.clone()), cx)
    });
    answer(&bench, "editor.unsaved.ok", cx);
    wait(cx, "projet fermé", |cx| {
        bench
            .state
            .read_with(cx, |s, _| s.workspace(&id).is_none())
            .then_some(())
    });
}

#[gpui::test]
fn the_disk_is_followed_until_there_is_a_conflict(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\ndeux\ntrois\n")], &[], None, cx);
    bench.show("a.rs", Some((3, 2).into()), cx);
    let path = bench.at("a.rs");
    let conflict =
        |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, _| e.has_conflict(&path));
    // Écrit par un autre programme : rechargé, le curseur reste sur son texte.
    // En une fois : une lecture ne tombe pas entre le fichier vidé et le fichier écrit.
    let draft = bench.root.with_file_name("brouillon");
    let write = |content: &str| {
        std::fs::write(&draft, content).unwrap();
        std::fs::rename(&draft, &path).unwrap();
    };
    write("zéro\nun\ndeux\ntrois\n");
    wait(cx, "rechargé", |cx| {
        bench.text("a.rs", cx).starts_with("zéro").then_some(())
    });
    assert_eq!(bench.tabs(cx), "[a.rs]");
    assert_eq!(bench.cursor(cx), (4, 2));

    // Modifié des deux côtés : garder, puis enregistrer.
    cx.simulate_input("X");
    write("disque\n");
    wait(cx, "conflit", |cx| conflict(cx).then_some(()));
    assert_eq!(bench.text("a.rs", cx), "zéro\nun\ndeux\ntXrois\n");
    bench.editor.update(cx, |e, cx| e.keep(&path, cx));
    assert!(!conflict(cx));
    assert_eq!(bench.tabs(cx), "[a.rs*]");

    // Une autre version : recharger, ce que l'annulation défait.
    write("autre\n");
    wait(cx, "second conflit", |cx| conflict(cx).then_some(()));
    bench
        .editor
        .update_in(cx, |e, window, cx| e.reload(&path, window, cx));
    wait(cx, "disque repris", |cx| {
        (bench.text("a.rs", cx) == "autre\n").then_some(())
    });
    assert!(!conflict(cx));
    assert_eq!(bench.tabs(cx), "[a.rs]");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(bench.text("a.rs", cx), "zéro\nun\ndeux\ntXrois\n");
    assert_eq!(bench.tabs(cx), "[a.rs*]");

    // Supprimé : le tampon reste, l'enregistrer recrée le fichier.
    std::fs::remove_file(&path).unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "recréé", |_| path.exists().then_some(()));
}

#[gpui::test]
fn text_is_found_replaced_and_reached(cx: &mut TestAppContext) {
    let long: String = (1..=300).map(|line| format!("ligne {line}\n")).collect();
    let files = [("a.txt", "chat 😀 chat\nchien\n"), ("b.txt", &long)];
    let (bench, cx) = open(&files, &[], None, cx);
    bench.show("a.txt", None, cx);

    // Ctrl+F puis la saisie ; Ctrl+H pour remplacer.
    cx.simulate_keystrokes("ctrl-f");
    cx.run_until_parked();
    cx.simulate_input("chat");
    cx.run_until_parked();
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    let query = |cx: &mut VisualTestContext| {
        state.read_with(cx, |s, _| s.search_session().query.to_string())
    };
    assert_eq!(query(cx), "chat");
    assert_eq!(bench.tabs(cx), "[a.txt]");
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();
    assert!(state.read_with(cx, |s, _| s.search_session().replace_mode));
    let replaced = state.update_in(cx, |s, window, cx| {
        s.replace_all_search_matches("lion", window, cx)
    });
    assert_eq!(replaced, 2);
    assert_eq!(bench.text("a.txt", cx), "lion 😀 lion\nchien\n");
    assert_eq!(bench.tabs(cx), "[a.txt*]");

    // Une position venue de la recherche compte en unités UTF-16.
    let target = Target {
        start: (1, 9),
        end: Some((1, 13)),
        ..(1, 9).into()
    };
    bench.show("a.txt", Some(target), cx);
    let selected = state.read_with(cx, |s, _| s.selected_text().to_string());
    assert_eq!(selected, "lion");

    // Ouvert loin dans un fichier jamais affiché : la ligne est à l'écran.
    bench.show("b.txt", Some((200, 3).into()), cx);
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    let visible = |line: usize, cx: &mut VisualTestContext| {
        wait(cx, "ligne à l'écran", |cx| {
            cx.update(|window, _| window.refresh());
            let rows = state.read_with(cx, |s, _| s.visible_row_range());
            rows.filter(|rows| rows.contains(&(line - 1))).map(|_| ())
        })
    };
    visible(200, cx);
    assert_eq!(bench.cursor(cx), (200, 3));

    // Ctrl+G : une saisie invalide ne ferme pas la barre, Échap rend le focus au texte.
    let asking = |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, _| e.going.is_some());
    cx.simulate_keystrokes("ctrl-g");
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter");
    assert!(asking(cx));
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("20:4");
    cx.simulate_keystrokes("enter");
    assert!(!asking(cx));
    assert_eq!(bench.cursor(cx), (20, 4));
    visible(20, cx);
    cx.simulate_keystrokes("ctrl-g escape");
    assert!(!asking(cx));
    cx.simulate_input("é");
    assert!(bench.text("b.txt", cx).contains("ligéne 20"));
}

#[gpui::test]
fn marks_are_drawn_clicked_and_follow_the_text(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\ndeux\ntrois\n")], &[], None, cx);
    let path = bench.at("a.rs");
    let color = gpui::red();
    // Dépôt lu d'abord : ensuite, les marges Git ne comparent plus qu'à l'ouverture du fichier.
    wait(cx, "dépôt lu", |cx| {
        let read = bench
            .project
            .read_with(cx, |p, cx| p.changes().read(cx).git().read(cx).is_read());
        read.then_some(())
    });
    // Posées avant l'ouverture : l'onglet les montre.
    // Pas la couche des points d'arrêt : le panneau de débogage la tient, un clic les retire.
    let strip = || LineMark::new(3).strip(color).background(color);
    bench.editor.update(cx, |e, cx| {
        let mark = LineMark::new(2).icon("icons/circle.svg", color);
        e.set_marks(&path, Layer::Debug, vec![mark], cx);
        e.set_marks(&path, Layer::Git, vec![strip()], cx);
    });
    let events: Rc<RefCell<Vec<EditorEvent>>> = Rc::default();
    let _heard = cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&bench.editor, move |_, event: &EditorEvent, _| {
            events.borrow_mut().push(event.clone())
        })
    });
    bench.show("a.rs", Some((1, 1).into()), cx);
    cx.run_until_parked();
    assert!(
        events
            .borrow()
            .contains(&EditorEvent::Loaded { path: path.clone() })
    );
    // La couche Git est aux marges : la comparaison à HEAD, sur un autre fil, la vide hors dépôt.
    // On attend qu'elle soit passée pour reposer la marque.
    wait(cx, "marges Git", |cx| {
        let marks = bench
            .editor
            .read_with(cx, |e, _| e.marks(&path, Layer::Git));
        marks.is_empty().then_some(())
    });
    bench.editor.update(cx, |e, cx| {
        e.set_marks(&path, Layer::Git, vec![strip()], cx)
    });

    let line = |path: &Path, layer, cx: &mut VisualTestContext| {
        bench
            .editor
            .read_with(cx, |e, _| e.marks(path, layer)[0].line)
    };
    cx.simulate_keystrokes("enter");
    assert_eq!(line(&path, Layer::Debug, cx), 3);
    assert_eq!(line(&path, Layer::Git, cx), 4);
    let moved = EditorEvent::MarksMoved {
        path: path.clone(),
        layer: Layer::Debug,
    };
    assert!(events.borrow().contains(&moved));

    // Clics : la colonne des icônes, puis celle des annotations.
    bench.editor.update(cx, |e, cx| {
        let note = Annotation {
            line: 3,
            text: "Ada, hier".into(),
            color,
        };
        e.set_annotations(&path, vec![note], cx);
    });
    cx.run_until_parked();
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    let row = state
        .read_with(cx, |s, _| s.row_bounds(2))
        .expect("ligne dessinée");
    let y = row.center().y;
    let click = |x, cx: &mut VisualTestContext| {
        events.borrow_mut().clear();
        cx.simulate_click(point(x, y), Modifiers::default());
        events.borrow().iter().find_map(|event| match event {
            EditorEvent::GutterClicked { line, area, .. } => Some((*line, *area)),
            _ => None,
        })
    };
    assert_eq!(
        click(row.left() - px(10.), cx),
        Some((3, GutterArea::Annotations))
    );
    let icons = (0..80).find_map(|x| click(row.left() + px(x as f32), cx));
    assert_eq!(icons, Some((3, GutterArea::Icons)));
    // Dans le texte : un simple clic.
    assert_eq!(click(row.left() + px(200.), cx), None);

    // Fermé puis rouvert : les marques sont toujours là.
    cx.simulate_keystrokes("ctrl-z ctrl-w");
    assert_eq!(bench.tabs(cx), "");
    assert_eq!(line(&path, Layer::Debug, cx), 2);
}

/// Au-delà du seuil, rien n'est analysé (`large.rs`).
#[gpui::test]
fn a_ten_megabyte_file_opens_without_analysis(cx: &mut TestAppContext) {
    let line = "fn ligne() -> usize { 0 } // ligne du banc des gros fichiers\n";
    let content = line.repeat(10_000_000 / line.len());
    let (bench, cx) = open(&[("gros.rs", &content)], &[], None, cx);
    bench.show("gros.rs", None, cx);
    let large = |cx: &mut VisualTestContext| {
        bench
            .editor
            .read_with(cx, |e, _| e.is_large(&bench.at("gros.rs")))
    };
    assert!(large(cx));
    cx.simulate_input("let x = ");
    cx.run_until_parked();
    assert_eq!(bench.text("gros.rs", cx).len(), content.len() + 8);
}

/// Juste sous le seuil, un fichier dont l'arbre a un niveau par ligne s'ouvre et se modifie sur un
/// fil à petite pile, puis un collage le fait passer au-dessus.
#[test]
fn the_deepest_file_is_edited_with_a_small_stack() {
    let run = || {
        let dispatcher = gpui::TestDispatcher::new(0);
        let mut cx = TestAppContext::build(dispatcher, None);
        deepest_file(&mut cx);
        cx.executor().forbid_parking();
        cx.quit();
    };
    let small = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
    small.spawn(run).unwrap().join().unwrap();
}

fn deepest_file(cx: &mut TestAppContext) {
    let half = super::large::MAX_LINES / 2 - 2;
    let content = "[\n".repeat(half) + &"]\n".repeat(half);
    let (bench, cx) = open(&[("a.json", &content)], &[], None, cx);
    bench.show("a.json", None, cx);
    let state = bench.editor.read_with(cx, |e, _| {
        assert!(!e.is_large(&bench.at("a.json")));
        e.active_state().unwrap().clone()
    });
    // Le temps que l'analyse en arrière-plan rende ses plis.
    let folds = |cx: &mut VisualTestContext| {
        state.update_in(cx, |state, window, cx| {
            state.set_selected_range(0..0, cx);
            state.focus(window, cx);
        });
        cx.simulate_keystrokes("ctrl-shift-[");
        state.read_with(cx, |state, _| state.visible_row_range().unwrap().len())
    };
    for _ in 0..30 {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
    }
    folds(cx);
    cx.simulate_input("[");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert!(bench.text("a.json", cx).starts_with('['));

    // Un collage le rend gros : plus d'analyse ni de plis.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("[\n".repeat(10)));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    cx.run_until_parked();
    bench
        .editor
        .read_with(cx, |e, _| assert!(e.is_large(&bench.at("a.json"))));
    cx.simulate_input("{");
    cx.run_until_parked();
}

/// Un fichier supprimé hors de l'application, que seul le disque annonce.
#[gpui::test]
fn a_file_deleted_elsewhere_is_noticed(cx: &mut TestAppContext) {
    let files = [("a.rs", "un\n"), ("b.rs", "deux\n"), ("c.rs", "trois\n")];
    let (bench, cx) = open(&files, &[], None, cx);
    for name in ["a.rs", "b.rs", "c.rs"] {
        bench.show(name, None, cx);
    }
    cx.simulate_input("x");
    assert_eq!(bench.tabs(cx), "a.rs b.rs [c.rs*]");
    let changed = |names: &[&str], cx: &mut VisualTestContext| {
        let paths: Vec<String> = names.iter().map(|name| bench.at(name).slash()).collect();
        bench
            .editor
            .update_in(cx, |e, window, cx| e.disk_changed(&paths, window, cx));
    };
    // Supprimé puis aussitôt recréé, comme le font certains outils : l'onglet reste.
    std::fs::remove_file(bench.at("a.rs")).unwrap();
    changed(&["a.rs"], cx);
    std::fs::write(bench.at("a.rs"), "nouveau\n").unwrap();
    wait(cx, "relu", |cx| {
        (bench.text("a.rs", cx) == "nouveau\n").then_some(())
    });

    std::fs::remove_file(bench.at("b.rs")).unwrap();
    std::fs::remove_file(bench.at("c.rs")).unwrap();
    changed(&["b.rs", "c.rs"], cx);
    let c = bench.at("c.rs");
    wait(cx, "suppression vue", |cx| {
        bench
            .editor
            .read_with(cx, |e, _| e.is_gone(&c))
            .then_some(())
    });
    wait(cx, "onglet intact fermé", |cx| {
        (bench.tabs(cx) == "a.rs [c.rs*]").then_some(())
    });
    assert_eq!(bench.text("c.rs", cx), "xtrois\n");
}

/// Un second Ctrl+S pendant une écriture qui échoue est une nouvelle demande.
#[cfg(unix)]
#[gpui::test]
fn saving_again_during_a_failed_write_is_not_lost(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("d/a.rs", "un\n")], &[], None, cx);
    bench.show("d/a.rs", None, cx);
    cx.simulate_input("x");
    let (dir, aside) = (bench.at("d"), bench.at("e"));
    // Le dossier manque : l'écriture échoue.
    std::fs::rename(&dir, &aside).unwrap();
    std::fs::write(&dir, "").unwrap();
    let path = bench.at("d/a.rs");
    bench.editor.update_in(cx, |e, window, cx| {
        e.save(window, cx);
        e.save(window, cx);
    });
    // La première écriture est finie, la seconde pas encore partie : elle attend le fil principal.
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(&aside, &dir).unwrap();
    wait(cx, "enregistré", |cx| {
        (!bench.editor.read_with(cx, |e, _| e.is_dirty(&path))).then_some(())
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "xun\n");
}

/// Un fichier renommé pendant son écriture ne laisse rien à son ancien nom.
#[gpui::test]
fn a_rename_during_a_write_leaves_no_orphan(cx: &mut TestAppContext) {
    let (bench, cx) = open(&[("a.rs", "un\n")], &[], None, cx);
    bench.show("a.rs", None, cx);
    cx.simulate_input("x");
    let (old, new) = (bench.at("a.rs"), bench.at("b.rs"));
    std::fs::rename(&old, &new).unwrap();
    bench.editor.update_in(cx, |e, window, cx| {
        // L'écriture vise l'ancien nom : elle recrée le fichier.
        e.save(window, cx);
        e.renamed(&old, &new, window, cx);
    });
    wait(cx, "enregistré sous le nouveau nom", |cx| {
        (!bench.editor.read_with(cx, |e, _| e.is_dirty(&new)) && !old.exists()).then_some(())
    });
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "xun\n");
    assert_eq!(bench.tabs(cx), "[b.rs]");
}

/// Le nom repris était celui d'un onglet resté ouvert : ce que sa fermeture efface n'est pas au
/// fichier renommé.
#[gpui::test]
fn a_renamed_file_keeps_its_marks(cx: &mut TestAppContext) {
    let files = [("a.rs", "un\ndeux\n"), ("b.env", "A=1\n")];
    let (bench, cx) = open(&files, &[], None, cx);
    bench.show("b.env", None, cx);
    bench.show("a.rs", None, cx);
    let (a, b) = (bench.at("a.rs"), bench.at("b.env"));
    bench.editor.update(cx, |e, cx| {
        let mark = |line| vec![LineMark::new(line).background(gpui::red())];
        e.set_marks(&a, Layer::Conflicts, mark(2), cx);
        e.set_marks(&b, Layer::Conflicts, mark(1), cx);
    });
    let id = bench
        .editor
        .read_with(cx, |e, _| e.state(&a).unwrap().entity_id());
    // Comme une fonction qui efface les siennes en apprenant la fermeture.
    let _events = cx.update(|_, cx| {
        cx.subscribe(&bench.editor, |editor, event: &EditorEvent, cx| {
            if let EditorEvent::Closed { path } = event {
                editor.update(cx, |e, cx| {
                    e.set_marks(path, Layer::Conflicts, Vec::new(), cx)
                });
            }
        })
    });
    cx.simulate_input("x");
    bench
        .editor
        .update_in(cx, |e, window, cx| e.renamed(&a, &b, window, cx));
    cx.run_until_parked();
    assert_eq!(bench.tabs(cx), "[b.env*]");
    bench.editor.read_with(cx, |e, _| {
        assert_eq!(e.marks(&b, Layer::Conflicts)[0].line, 2);
        assert!(e.marks(&a, Layer::Conflicts).is_empty());
        // Le langage a changé, pas l'éditeur : son historique d'annulation reste.
        assert_eq!(e.state(&b).unwrap().entity_id(), id);
    });
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(bench.text("b.env", cx), "un\ndeux\n");
}

/// Une image et un binaire remplacent « binaire » par leur vue ; un SVG se montre en image et en
/// texte.
#[gpui::test]
fn images_and_other_files_have_their_view(cx: &mut TestAppContext) {
    use crate::ui::media::{MediaKind, MediaView};

    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"/>"#;
    let (bench, cx) = open(&[("a.txt", "un\n"), ("logo.svg", svg)], &[], None, cx);
    let png = |width, height| {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([9, 9, 9, 255]));
        image.save(bench.at("grande.png")).unwrap();
    };
    png(3000, 200);
    std::fs::write(bench.at("film.mp4"), [0_u8; 64]).unwrap();
    let show = |name: &str, target: Option<Target>, cx: &mut VisualTestContext| {
        let path = bench.at(name);
        bench
            .editor
            .update_in(cx, |e, window, cx| e.open_at(path, target, window, cx));
    };
    let media =
        |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, _| e.active_media().cloned());
    let size = |cx: &mut VisualTestContext| match media(cx)? {
        MediaView::Image(view) => view.read_with(cx, |v, _| v.size()),
        MediaView::Card(_) => None,
    };

    show("grande.png", None, cx);
    wait(cx, "image lue", |cx| {
        (size(cx)? == (3000, 200)).then_some(())
    });
    let Some(MediaView::Image(view)) = media(cx) else {
        panic!("visionneuse attendue");
    };
    let zoom = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.viewport().placed().zoom);
    let fitted = zoom(cx);
    assert!(fitted < 1.);
    // Le focus a suivi : les touches vont à la visionneuse.
    cx.simulate_keystrokes("1");
    assert_eq!(zoom(cx), 1.);
    // Glisser déplace, la molette zoome autour du pointeur.
    let x = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.viewport().placed().x);
    let (before, center) = (x(cx), view.read_with(cx, |v, _| v.area().center()));
    let to = center + point(px(-30.), px(0.));
    let button = gpui::MouseButton::Left;
    cx.simulate_mouse_down(center, button, Modifiers::none());
    cx.simulate_mouse_move(to, button, Modifiers::none());
    cx.simulate_mouse_up(to, button, Modifiers::none());
    assert_eq!(x(cx), before - 30.);
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(100.))),
        ..Default::default()
    });
    assert!(zoom(cx) > 1.1);
    cx.simulate_keystrokes("0");
    assert_eq!(zoom(cx), fitted);

    // Changée sur le disque : relue, dans la même vue.
    png(50, 60);
    let changed = [bench.at("grande.png").slash()];
    bench
        .editor
        .update_in(cx, |e, window, cx| e.disk_changed(&changed, window, cx));
    wait(cx, "image relue", |cx| {
        (size(cx)? == (50, 60)).then_some(())
    });

    show("film.mp4", None, cx);
    wait(cx, "carte", |cx| match media(cx)? {
        MediaView::Card(card) => {
            assert_eq!(card.read_with(cx, |c, _| c.kind()), MediaKind::Video);
            Some(())
        }
        MediaView::Image(_) => None,
    });

    // Un SVG : l'image d'abord, le texte si on y cherche une ligne.
    show("logo.svg", None, cx);
    wait(cx, "aperçu", |cx| (size(cx)? == (40, 20)).then_some(()));
    show("logo.svg", Some((1, 2).into()), cx);
    assert!(media(cx).is_none());
    cx.simulate_input("x");
    assert_eq!(bench.tabs(cx), "grande.png film.mp4 [logo.svg*]");
    // L'aperçu suit le texte modifié.
    let edited = svg.replace("40", "70");
    bench.editor.update_in(cx, |e, window, cx| {
        e.replace_text(&bench.at("logo.svg"), &edited, window, cx);
        e.show_source(false, window, cx);
    });
    wait(cx, "aperçu modifié", |cx| {
        (size(cx)? == (70, 20)).then_some(())
    });

    show("a.txt", None, cx);
    bench.loaded("a.txt", cx);
    assert!(media(cx).is_none());
}

/// Un fichier Markdown : les trois modes par les commandes, le mode retenu, le défilement suivi, la
/// frappe et les liens.
#[gpui::test]
fn markdown_files_have_a_preview(cx: &mut TestAppContext) {
    use crate::ui::commands::{FindInFile, MarkdownPreview, MarkdownSource, MarkdownSplit};
    use crate::ui::markdown::{Mode, Preview};

    let text: String = (0..300).map(|i| format!("Paragraphe {i}\n\n")).collect();
    let files = [
        ("doc.md", text.as_str()),
        ("sous/b.md", "# B\n"),
        ("a.rs", ""),
    ];
    let (bench, cx) = open(&files, &[], None, cx);
    let mode = |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, cx| e.markdown_mode(cx));
    let available = |action: &dyn gpui::Action, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.is_action_available(action, cx))
    };
    let preview = |cx: &mut VisualTestContext| -> Entity<Preview> {
        let preview = bench.editor.read_with(cx, |e, _| e.preview().cloned());
        preview.expect("aperçu créé")
    };
    let saved = |wanted: Mode, cx: &mut VisualTestContext| {
        wait(cx, "mode retenu", |_| {
            (local_store::markdown_mode(&bench.core).unwrap() == Some(wanted)).then_some(())
        });
    };

    bench.show("a.rs", None, cx);
    assert!(!available(&MarkdownSplit, cx));
    bench.show("doc.md", None, cx);
    assert_eq!(mode(cx), Mode::Source);
    assert!(available(&MarkdownSplit, cx));

    // Côte à côte : la frappe arrive dans l'aperçu.
    cx.dispatch_action(MarkdownSplit);
    saved(Mode::Split, cx);
    assert_eq!(mode(cx), Mode::Split);
    cx.simulate_input("# Titre ");
    wait(cx, "aperçu à jour", |cx| {
        let preview = preview(cx);
        let first: Option<String> = preview.read_with(cx, |p, _| {
            p.document().blocks.first()?.source.to_string().into()
        });
        (first == Some("# Titre Paragraphe 0".to_string())).then_some(())
    });

    // L'aperçu suit la source, puis la source suit l'aperçu.
    let height = bench.editor.read_with(cx, |e, _| e.options.line_height);
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    state.update(cx, |s, cx| {
        s.set_scroll_y_f64(-f64::from(height) * 200., cx)
    });
    let shown = preview(cx);
    wait(cx, "l'aperçu suit", |cx| {
        cx.update(|window, _| window.refresh());
        let line = shown.read_with(cx, |p, _| p.top_line())?;
        ((line - 200.).abs() < 1.).then_some(())
    });
    bench
        .editor
        .update(cx, |e, cx| e.lead(super::markdown::Leader::Preview, cx));
    shown.update(cx, |p, cx| p.scroll_to_line(100., cx));
    wait(cx, "la source suit", |cx| {
        cx.update(|window, _| window.refresh());
        let y = state.read_with(cx, |s, _| s.scroll_y_f64());
        ((y / f64::from(height) + 100.).abs() < 1.).then_some(())
    });

    // Aperçu seul : l'éditeur n'est plus dessiné, enregistrer reste possible.
    cx.dispatch_action(MarkdownPreview);
    saved(Mode::Preview, cx);
    assert!(!available(&FindInFile, cx));
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "enregistré", |cx| {
        (!bench.tabs(cx).contains('*')).then_some(())
    });
    bench.show("doc.md", Some((401, 1).into()), cx);
    wait(cx, "ligne montrée", |cx| {
        cx.update(|window, _| window.refresh());
        let line = shown.read_with(cx, |p, _| p.top_line())?;
        ((line - 400.).abs() < 1.).then_some(())
    });

    // Un lien relatif ouvre un onglet ; hors du projet, rien.
    shown.update(cx, |p, cx| p.follow("../dehors.md", cx));
    cx.run_until_parked();
    assert_eq!(bench.tabs(cx), "a.rs [doc.md]");
    shown.update(cx, |p, cx| p.follow("sous/b.md#b", cx));
    wait(cx, "lien ouvert", |cx| {
        (bench.tabs(cx) == "a.rs doc.md [b.md]").then_some(())
    });
    bench.loaded("sous/b.md", cx);

    // Retour à la source : la frappe y revient.
    cx.dispatch_action(MarkdownSource);
    saved(Mode::Source, cx);
    cx.simulate_input("x");
    assert_eq!(bench.text("sous/b.md", cx), "x# B\n");
}

/// La ligne du haut passe d'une présentation à l'autre, dans les deux sens, y compris pour un texte
/// modifié entre-temps et un onglet caché pendant le changement.
#[gpui::test]
fn the_reading_position_follows_the_markdown_mode(cx: &mut TestAppContext) {
    use crate::ui::commands::{MarkdownPreview, MarkdownSource, MarkdownSplit};
    use crate::ui::markdown;

    let text: String = (0..300).map(|i| format!("Paragraphe {i}\n\n")).collect();
    let (bench, cx) = open(&[("doc.md", text.as_str()), ("a.rs", "")], &[], None, cx);
    bench.show("doc.md", None, cx);
    let height = f64::from(bench.editor.read_with(cx, |e, _| e.options.line_height));
    let state = bench
        .editor
        .read_with(cx, |e, _| e.active_state().unwrap().clone());
    let source = |cx: &mut VisualTestContext| {
        (-state.read_with(cx, |s, _| s.scroll_y_f64()) / height) as f32
    };
    let previewed = |cx: &mut VisualTestContext| {
        let preview = bench.editor.read_with(cx, |e, _| e.preview().cloned())?;
        preview.read_with(cx, |p, _| p.top_line())
    };
    let reaches = |what: &str,
                   wanted: f32,
                   line: &dyn Fn(&mut VisualTestContext) -> Option<f32>,
                   cx: &mut VisualTestContext| {
        wait(cx, what, |cx| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            ((line(cx)? - wanted).abs() < 1.).then_some(())
        });
    };
    let in_source = |cx: &mut VisualTestContext| Some(source(cx));

    state.update(cx, |s, cx| s.set_scroll_y_f64(-height * 200., cx));
    reaches("source défilée", 200., &in_source, cx);
    cx.dispatch_action(MarkdownPreview);
    reaches("source vers aperçu", 200., &previewed, cx);

    let preview = bench.editor.read_with(cx, |e, _| e.preview().cloned());
    let preview = preview.unwrap();
    preview.update(cx, |p, cx| p.scroll_to_line(100., cx));
    reaches("aperçu défilé", 100., &previewed, cx);
    cx.dispatch_action(MarkdownSource);
    reaches("aperçu vers source", 100., &in_source, cx);

    // La source a défilé et changé depuis : elle mène, bien que l'aperçu ait été seul avant.
    let longer = format!("{}{text}", "Ajout\n\n".repeat(20));
    bench.editor.update_in(cx, |e, window, cx| {
        e.replace_text(&bench.at("doc.md"), &longer, window, cx);
    });
    state.update(cx, |s, cx| s.set_scroll_y_f64(-height * 300., cx));
    reaches("source défilée", 300., &in_source, cx);
    cx.dispatch_action(MarkdownSplit);
    reaches("source vers côte à côte", 300., &previewed, cx);
    reaches("source en place", 300., &in_source, cx);

    // Changement fait depuis un autre onglet.
    bench.show("a.rs", None, cx);
    cx.update(|_, cx| markdown::set_mode(markdown::Mode::Preview, &bench.core, cx));
    bench.show("doc.md", None, cx);
    reaches("onglet retrouvé", 300., &previewed, cx);
}

/// La surveillance du disque annonce une image modifiée : l'aperçu la relit.
#[gpui::test]
fn a_changed_image_is_read_again_by_the_preview(cx: &mut TestAppContext) {
    use crate::ui::commands::MarkdownPreview;
    use ideuh_core::core::{CoreEvent, ProjectEvent};
    use ideuh_core::project::FsChanged;

    let (bench, cx) = open(&[("doc.md", "![vue](vue.png)\n")], &[], None, cx);
    let path = bench.at("vue.png");
    let draw = |width: u32| image::RgbaImage::new(width, 4).save(&path).unwrap();
    draw(10);
    bench.show("doc.md", None, cx);
    cx.dispatch_action(MarkdownPreview);
    let shows = |wanted: i32, cx: &mut VisualTestContext| {
        wait(cx, "image lue", |cx| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let preview = bench.editor.read_with(cx, |e, _| e.preview().cloned())?;
            let images = preview.read_with(cx, |p, _| p.images().clone());
            let width = images.read_with(cx, |i, _| i.width(&path))?;
            (width == Ok(wanted)).then_some(())
        });
    };
    shows(10, cx);
    draw(20);
    let event = CoreEvent::Project {
        root: bench.root.clone(),
        event: ProjectEvent::FsChanged(FsChanged {
            paths: vec![path.slash()],
            git: false,
            tasks: false,
        }),
    };
    let workspace = bench.editor.read_with(cx, |e, _| e.workspace.clone());
    workspace.update(cx, |_, cx| cx.emit(event));
    shows(20, cx);
}

/// L'en-tête d'un fichier au chemin long reste dans la fenêtre, avec sa bascule Markdown, et
/// l'aperçu d'un texte avec image suit le choix fait là.
#[gpui::test]
fn the_header_holds_a_long_path_and_the_markdown_switch(cx: &mut TestAppContext) {
    use crate::ui::markdown::Mode;

    let folder = "un-dossier-au-nom-vraiment-tres-long-pour-l-en-tete/".repeat(3);
    let path = format!("{folder}un-compte-rendu-au-nom-interminable-qui-deborde.md");
    let text = "# Titre\n\n![schéma](image.png)\n";
    let files = [(path.as_str(), text)];
    let (bench, cx) = open(&files, &[], None, cx);
    bench.show(&path, None, cx);
    let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} absent"))
    };
    let window = cx.update(|window, _| window.viewport_size());
    for selector in [
        "chemin-du-fichier",
        "markdown-source",
        "markdown-split",
        "markdown-preview",
    ] {
        let found = bounds(selector, cx);
        assert!(found.right() <= window.width, "{selector} : {found:?}");
        assert!(found.size.width > px(0.), "{selector}");
    }
    let split = bounds("markdown-split", cx);
    cx.simulate_click(split.center(), Modifiers::default());
    cx.run_until_parked();
    let mode = bench.editor.read_with(cx, |e, cx| e.markdown_mode(cx));
    assert_eq!(mode, Mode::Split);
    wait(cx, "aperçu avec image", |cx| {
        cx.update(|window, _| window.refresh());
        let preview = bench.editor.read_with(cx, |e, _| e.preview().cloned())?;
        let blocks = preview.read_with(cx, |p, _| p.document().blocks.len());
        (blocks == 2).then_some(())
    });
}

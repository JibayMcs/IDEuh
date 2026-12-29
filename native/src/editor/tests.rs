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
use crate::ui::i18n::t;
use crate::ui::main_window::MainWindow;

struct Bench {
    _base: tempfile::TempDir,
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
    wait(cx, "question", |cx| cx.has_pending_prompt().then_some(()));
    let asking = |cx: &mut VisualTestContext| bench.editor.read_with(cx, |e, _| e.asking);
    let asked = asking(cx);
    cx.simulate_prompt_answer(&t(label));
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
    // Posées avant l'ouverture : l'onglet les montre.
    // Pas la couche des points d'arrêt : le panneau de débogage la tient, un clic les retire.
    bench.editor.update(cx, |e, cx| {
        let mark = LineMark::new(2).icon("icons/circle.svg", color);
        e.set_marks(&path, Layer::Debug, vec![mark], cx);
        let strip = LineMark::new(3).strip(color).background(color);
        e.set_marks(&path, Layer::Git, vec![strip], cx);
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

/// Une instruction incomplète au milieu d'un fichier imbrique tout le reste dans l'arbre
/// syntaxique, et le calcul des plis s'y appelait une fois par niveau (`large.rs`).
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

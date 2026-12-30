//! Les raccourcis de bout en bout, dans une fenêtre sans affichage : frappes, palette, Ctrl+P,
//! recherche dans les fichiers et volets.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::dock::DockPlacement;
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::AppPaths;
use ideuh_core::platform::Canonicalize;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tabs;

use crate::app::commands::OpenFile;
use crate::app::{self, AppState, Status};
use crate::ui;
use crate::ui::i18n::{t, t_with};
use crate::ui::main_window::MainWindow;
use crate::ui::search::tests::restart_cancelled;

/// Dessine et fait tourner gpui jusqu'à ce que `check` réponde.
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
            start.elapsed() < Duration::from_secs(20),
            "attente : {what}"
        );
        cx.executor().advance_clock(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn shortcuts_drive_palette_quick_open_search_and_docks(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/alpha.rs"), "fn a() {}\n// aiguille\n").unwrap();
    std::fs::write(root.join("notes.md"), "rien\n").unwrap();
    let root = root.canonical().unwrap();
    let mut settings = Settings::default();
    // L'index écrirait son instantané dans le cache de l'utilisateur.
    settings.analysis.index = false;
    // Pas le shell de l'utilisateur, ni ses fichiers de démarrage.
    if cfg!(unix) {
        settings.terminal.shell = "/bin/sh".into();
    }
    let paths = AppPaths::under(base.path());
    let (core, requests) = app::core(paths, SettingsState::new(settings));

    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        // Jamais le fichier de l'utilisateur.
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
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
    let tools = main.read_with(cx, |main, _| main.tools());
    let picker = |cx: &mut VisualTestContext| tools.read_with(cx, |tools, _| tools.picker());

    // Sur l'accueil, Ctrl+P n'a rien à chercher ; la palette ne propose pas les volets.
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-p");
    assert!(picker(cx).is_none());
    cx.simulate_keystrokes("ctrl-shift-p");
    let palette = picker(cx).expect("palette");
    let labels = palette.read_with(cx, |p, _| p.labels());
    assert!(labels.iter().any(|id| id == "project.open"), "{labels:?}");
    assert!(!labels.iter().any(|id| id == "view.files"), "{labels:?}");
    cx.simulate_keystrokes("escape");
    assert!(picker(cx).is_none());

    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let workspace = wait(cx, "projet ouvert", |cx| {
        let workspace = state.read_with(cx, |s, _| s.workspace(&id).cloned())?;
        let ready = workspace.read_with(cx, |w, _| *w.status() == Status::Ready);
        ready.then_some(workspace)
    });
    let opened: Rc<RefCell<Vec<OpenFile>>> = Rc::default();
    let _subscription = cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&workspace, move |_, file: &OpenFile, _| {
            opened.borrow_mut().push(file.clone())
        })
    });
    let view = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&id))
    });

    // Alt+1 replie le volet des fichiers, puis le rouvre.
    let dock = view.read_with(cx, |view, _| view.dock().clone());
    let left = |cx: &mut VisualTestContext| {
        dock.read_with(cx, |dock, _| dock.is_dock_open(DockPlacement::Left))
    };
    assert!(left(cx));
    cx.simulate_keystrokes("alt-1");
    assert!(!left(cx));
    cx.simulate_keystrokes("alt-1");
    assert!(left(cx));

    // Ctrl+P : saisie, puis Entrée.
    cx.simulate_keystrokes("ctrl-p");
    let quick_open = picker(cx).expect("recherche de fichier");
    cx.simulate_input("alpha");
    wait(cx, "fichier trouvé", |cx| {
        (quick_open.read_with(cx, |p, _| p.labels()) == ["src/alpha.rs"]).then_some(())
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(picker(cx).is_none());
    assert_eq!(opened.borrow()[0].path, root.join("src/alpha.rs"));

    // La palette, au clavier : la commande choisie s'exécute.
    cx.simulate_keystrokes("ctrl-shift-p");
    let palette = picker(cx).expect("palette");
    let labels = palette.read_with(cx, |p, _| p.labels());
    let sends = |id: &String| id == "claude.sendActiveFile";
    assert!(labels.iter().any(sends), "{labels:?}");
    let name = t("claude.conversations.title");
    cx.simulate_input(&t_with("palette.cmd.showView", &[("view", &name)]));
    cx.simulate_keystrokes("down up enter");
    cx.run_until_parked();
    assert!(picker(cx).is_none());
    let right = dock.read_with(cx, |dock, _| dock.is_dock_open(DockPlacement::Right));
    assert!(right, "volet des conversations déplié par la palette");

    // Ctrl+Maj+F : résultats.
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
    let search = view.read_with(cx, |view, _| view.search().clone());
    cx.simulate_input("aiguille");
    wait(cx, "résultats", |cx| {
        restart_cancelled(&search, cx);
        search.read_with(cx, |s, _| {
            s.result().is_some_and(|r| r.total == 1).then_some(())
        })
    });
    // Un clic sur le résultat ouvre le fichier à sa ligne.
    let editor = view.read_with(cx, |view, _| view.editor().clone());
    cx.update(|_, cx| {
        let file = OpenFile {
            path: root.join("src/alpha.rs"),
            position: Some((2, 4)),
        };
        super::tools::open_file(&workspace, file, cx);
    });
    // Le fichier est lu hors du fil principal.
    let cursor = wait(cx, "fichier lu", |cx| {
        editor.read_with(cx, |editor, cx| {
            let state = editor.active_state()?.read(cx);
            Some(state.cursor_position())
        })
    });
    assert_eq!((cursor.line, cursor.character), (1, 3));
    // Le focus est dans l'éditeur : Ctrl+S enregistre, Ctrl+W referme le fichier, pas l'onglet.
    cx.simulate_input("x");
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "enregistré", |cx| {
        editor.read_with(cx, |e, _| !e.is_modified()).then_some(())
    });
    let saved = std::fs::read_to_string(root.join("src/alpha.rs")).unwrap();
    assert_eq!(saved, "fn a() {}\n// xaiguille\n");
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(editor.read_with(cx, |e, _| e.path().is_none()));
    assert!(state.read_with(cx, |s, _| s.workspace(&id).is_some()));

    // Échap quitte la recherche sans la replier.
    let searching = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            gpui::Focusable::focus_handle(search.read(cx), cx).contains_focused(window, cx)
        })
    };
    cx.simulate_keystrokes("ctrl-shift-f");
    assert!(searching(cx));
    cx.simulate_keystrokes("escape");
    assert!(!searching(cx));

    // Ctrl+, ouvre les réglages : le projet caché n'obéit plus, Ctrl+W les referme.
    let settings_open = |cx: &mut VisualTestContext| state.read_with(cx, |s, _| s.settings_open());
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    assert!(settings_open(cx));
    cx.simulate_keystrokes("ctrl-p");
    assert!(picker(cx).is_none());
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(!settings_open(cx));

    // Le focus est revenu : les raccourcis répondent toujours.
    cx.simulate_keystrokes("ctrl-shift-p");
    assert!(picker(cx).is_some());

    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

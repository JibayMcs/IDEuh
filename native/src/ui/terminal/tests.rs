//! Le volet de bout en bout dans une fenêtre sans affichage : onglets, persistance, saisie dans un
//! vrai shell, liens, recherche et sessions demandées par une autre vue.
#![cfg(unix)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::dock::DockPlacement;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::platform::Canonicalize;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{local_store, tabs};

use super::TerminalsPanel;
use crate::app::commands::OpenFile;
use crate::app::terminals::{SessionShown, TerminalCommand, TerminalRequest};
use crate::app::{self, AppState};
use crate::terminal::TerminalView;
use crate::ui;
use crate::ui::main_window::MainWindow;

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

fn labels(panel: &Entity<TerminalsPanel>, cx: &mut VisualTestContext) -> Vec<String> {
    panel.read_with(cx, |p, _| {
        (0..p.tabs.len()).map(|i| p.label(i).to_string()).collect()
    })
}

fn shown(panel: &Entity<TerminalsPanel>, cx: &mut VisualTestContext) -> Entity<TerminalView> {
    panel.read_with(cx, |p, _| p.tabs[p.active].view.clone())
}

/// Attend un texte dans le terminal affiché.
fn reads(panel: &Entity<TerminalsPanel>, text: &str, cx: &mut VisualTestContext) {
    let view = shown(panel, cx);
    wait(cx, text, |cx| {
        view.read_with(cx, |v, _| v.contents().contains(text).then_some(()))
    });
}

fn saved(core: &Core, root: &str, count: u32, cx: &mut VisualTestContext) {
    wait(cx, "nombre enregistré", |_| {
        (local_store::terminals(core, root).unwrap() == Some(count)).then_some(())
    });
}

#[gpui::test]
fn terminals_of_a_project(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.rs"), "un\ndeux\ntrois\n").unwrap();
    let root = root.canonical().unwrap();
    let name = root.to_string_lossy().into_owned();
    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
    let (core, requests) = app::core(AppPaths::under(base.path()), SettingsState::new(settings));
    // Session laissée par la version Tauri.
    local_store::save_terminals(&core, &name, 2).unwrap();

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
    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&id))
    });
    let panel = project.read_with(cx, |p, _| p.terminals().clone());
    wait(cx, "terminaux rouverts", |cx| {
        (labels(&panel, cx).len() == 2).then_some(())
    });
    assert_eq!(labels(&panel, cx), ["Terminal 1", "Terminal 2"]);

    // Saisie et accents : les touches vont au shell du terminal qui a le focus.
    panel.update_in(cx, |p, window, cx| p.focus_active(window, cx));
    cx.run_until_parked();
    cx.simulate_input("echo é$((1+1))ù");
    cx.simulate_keystrokes("enter");
    reads(&panel, "é2ù", cx);

    // Lien `chemin:ligne:colonne`, à Ctrl+clic, une fois le fichier trouvé dans le projet.
    let opened: Rc<RefCell<Vec<OpenFile>>> = Rc::default();
    let workspace = state.read_with(cx, |s, _| s.active().cloned()).unwrap();
    let _subscription = cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&workspace, move |_, file: &OpenFile, _| {
            opened.borrow_mut().push(file.clone())
        })
    });
    let view = shown(&panel, cx);
    cx.simulate_input("clear; echo src/a.rs:2:$((1+2)); echo absent.rs:1:1");
    cx.simulate_keystrokes("enter");
    reads(&panel, "\nabsent.rs:1:1", cx);
    let ctrl = cx.update(|_, cx| Modifiers::secondary_key(cx));
    for wanted in ["absent.rs:1:1", "src/a.rs:2:3"] {
        let at = view.read_with(cx, |v, _| v.position_of(wanted)).unwrap();
        cx.simulate_click(at, ctrl);
        cx.run_until_parked();
    }
    let file = OpenFile {
        path: root.join("src/a.rs"),
        position: Some((2, 3)),
    };
    assert_eq!(*opened.borrow(), [file]);

    // Recherche : la saisie sélectionne l'occurrence, Échap rend le focus au terminal.
    panel.update_in(cx, |p, window, cx| p.focus_active(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-alt-f");
    cx.simulate_input("ABSENT.rs");
    cx.run_until_parked();
    let missing = |cx: &mut VisualTestContext| {
        panel.read_with(cx, |p, _| p.search.as_ref().map(|s| s.missing))
    };
    assert_eq!(missing(cx), Some(true));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("absent.rs");
    cx.run_until_parked();
    assert_eq!(missing(cx), Some(false));
    let selected = view.read_with(cx, |v, _| v.selection_text());
    assert_eq!(selected.as_deref(), Some("absent.rs"));
    cx.simulate_keystrokes("escape");
    assert_eq!(missing(cx), None);

    // Nouveau terminal au clavier, volet replié : il se déplie. Renommage, ordre, fermeture.
    let dock = project.read_with(cx, |p, _| p.dock().clone());
    let open = |cx: &mut VisualTestContext| {
        dock.read_with(cx, |dock, _| dock.is_dock_open(DockPlacement::Bottom))
    };
    cx.simulate_keystrokes("alt-3");
    assert!(!open(cx));
    cx.simulate_keystrokes("ctrl-shift-t");
    cx.run_until_parked();
    assert!(open(cx));
    saved(&core, &name, 3, cx);
    panel.update_in(cx, |p, window, cx| p.start_rename(2, window, cx));
    cx.run_until_parked();
    cx.simulate_input("serveur");
    cx.simulate_keystrokes("enter");
    panel.update(cx, |p, cx| p.reorder(2, 0, cx));
    assert_eq!(labels(&panel, cx), ["serveur", "Terminal 2", "Terminal 3"]);
    assert_eq!(panel.read_with(cx, |p, _| p.active), 0);
    panel.update(cx, |p, cx| p.rename(0, " ", cx));
    assert_eq!(labels(&panel, cx)[0], "Terminal 1");
    panel.update_in(cx, |p, window, cx| p.close_others(0, window, cx));
    saved(&core, &name, 1, cx);

    // Session demandée par une autre vue : son onglet, son environnement, puis son remplacement.
    let run = |script: &str| {
        TerminalRequest::Run(TerminalCommand {
            title: "Conversation".into(),
            session: Some("s-1".into()),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: name.clone(),
            env: vec![("ESSAI".into(), "transmis".into())],
            bypass: false,
            replace: false,
        })
    };
    let ask = |request: TerminalRequest, cx: &mut VisualTestContext| {
        workspace.update(cx, |_, cx| cx.emit(request));
        cx.run_until_parked();
    };
    ask(run("echo env-$ESSAI; read fin"), cx);
    assert_eq!(labels(&panel, cx), ["Terminal 1", "Conversation"]);
    reads(&panel, "env-transmis", cx);
    panel.update_in(cx, |p, window, cx| p.activate(0, window, cx));
    // Encore ouverte : montrée, pas relancée.
    let running = panel.read_with(cx, |p, _| p.tabs[1].id);
    let titles: Rc<RefCell<Vec<SessionShown>>> = Rc::default();
    let _shown = cx.update(|_, cx| {
        let titles = titles.clone();
        cx.subscribe(&workspace, move |_, shown: &SessionShown, _| {
            titles.borrow_mut().push(shown.clone())
        })
    });
    ask(run("echo doublon"), cx);
    let expected = SessionShown {
        session: "s-1".into(),
        title: "Conversation".into(),
    };
    assert_eq!(titles.take(), [expected]);
    let state_of = |cx: &mut VisualTestContext| {
        panel.read_with(cx, |p, _| (p.active, p.tabs.len(), p.tabs[1].id))
    };
    assert_eq!(state_of(cx), (1, 2, running));
    cx.simulate_keystrokes("enter");
    let view = shown(&panel, cx);
    wait(cx, "fin de la session", |cx| {
        view.read_with(cx, |v, _| v.is_stopped().then_some(()))
    });
    ask(run("echo relance-$ESSAI"), cx);
    reads(&panel, "relance-transmis", cx);
    let (active, count, replaced) = state_of(cx);
    assert_eq!((active, count), (1, 2));
    assert_ne!(replaced, running);
    // Son texte arrive avant la fin du shell ; encore ouverte, elle serait montrée, pas relancée.
    let view = shown(&panel, cx);
    wait(cx, "fin de la relance", |cx| {
        view.read_with(cx, |v, _| v.is_stopped().then_some(()))
    });

    // Relancée alors qu'elle tourne : à sa place, avec son nom, sans changer l'onglet affiché.
    ask(run("echo encore; read fin"), cx);
    reads(&panel, "encore", cx);
    let running = state_of(cx).2;
    panel.update(cx, |p, cx| p.rename(1, "revue", cx));
    panel.update_in(cx, |p, window, cx| p.activate(0, window, cx));
    let TerminalRequest::Run(command) = run("echo bis; read fin") else {
        unreachable!()
    };
    let again = TerminalCommand {
        bypass: true,
        replace: true,
        ..command
    };
    ask(TerminalRequest::Run(again), cx);
    let (active, count, replaced) = state_of(cx);
    assert_eq!((active, count), (0, 2));
    assert_ne!(replaced, running);
    assert_eq!(labels(&panel, cx)[1], "revue");
    assert!(panel.read_with(cx, |p, _| p.tabs[1].bypass));
    panel.update_in(cx, |p, window, cx| p.activate(1, window, cx));
    reads(&panel, "bis", cx);
    // Seuls les simples shells reviendront à la réouverture.
    saved(&core, &name, 1, cx);

    // Projet en arrière-plan : la session démarre quand même, sans prendre le focus.
    tabs::open_folder(&core, None).unwrap();
    wait(cx, "autre onglet affiché", |cx| {
        state.read_with(cx, |s, _| (s.active() != Some(&workspace)).then_some(()))
    });
    let hidden = TerminalRequest::Run(TerminalCommand {
        title: "Reprise".into(),
        session: Some("s-2".into()),
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "echo cachée; read fin".into()],
        cwd: name.clone(),
        env: Vec::new(),
        bypass: false,
        replace: false,
    });
    ask(hidden, cx);
    reads(&panel, "cachée", cx);
    let focused = panel.update_in(cx, |p, window, cx| {
        p.focus_handle(cx).contains_focused(window, cx)
    });
    assert!(!focused);

    core.pty.kill_all();
}

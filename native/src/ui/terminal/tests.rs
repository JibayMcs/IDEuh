//! Le volet de bout en bout dans une fenêtre sans affichage : onglets, persistance, saisie dans un
//! vrai shell, liens, recherche et sessions demandées par une autre vue.
#![cfg(unix)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::dock::DockPlacement;
use ideuh_core::assistants::{AssistantRegistry, Declaration};
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::platform::Canonicalize;
use ideuh_core::run::RunConfig;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{local_store, tabs};

use super::{PasteInto, TerminalsPanel};
use crate::app::commands::OpenFile;
use crate::app::terminals::{SessionShown, TerminalCommand, TerminalRequest};
use crate::app::{self, AppState};
use crate::terminal::TerminalView;
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::workspace::{View, WorkspaceView};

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

/// Ouvre le projet `root` dans une vraie fenêtre principale ; `prepare` passe avant son ouverture.
fn open<'a>(
    settings: Settings,
    prepare: impl FnOnce(&Core),
    base: &Path,
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (
    Core,
    Entity<AppState>,
    Entity<WorkspaceView>,
    &'a mut VisualTestContext,
) {
    let (core, requests) = app::core(AppPaths::under(base), SettingsState::new(settings));
    prepare(&core);
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| {
            state.set_settings_file(base.join("settings.toml"))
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
    let id = tabs::open_folder(&core, Some(root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&id))
    });
    (core, state, project, cx)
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
    // Session laissée par la version Tauri.
    let earlier = |core: &Core| local_store::save_terminals(core, &name, 2).unwrap();
    let (core, state, project, cx) = open(settings, earlier, base.path(), &root, cx);
    let panel = project.read_with(cx, |p, _| p.terminals().clone());
    wait(cx, "terminaux rouverts", |cx| {
        (labels(&panel, cx).len() == 2).then_some(())
    });
    assert_eq!(labels(&panel, cx), ["Terminal 1", "Terminal 2"]);

    // Leur zone attend, repliée, à la première ouverture du projet.
    project.update_in(cx, |p, window, cx| p.show(View::Terminal, window, cx));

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

    // Texte collé dans une session : encadré quand son programme le demande, jamais validé.
    let framed = TerminalRequest::Run(TerminalCommand {
        title: "Collage".into(),
        session: Some("s-3".into()),
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "printf '\\033[?2004hpret'; read fin; echo validé".into(),
        ],
        cwd: name.clone(),
        env: Vec::new(),
        bypass: false,
        replace: false,
    });
    ask(framed, cx);
    reads(&panel, "pret", cx);
    let paste = PasteInto {
        session: "s-3".into(),
        text: "@a.rs\r\n".into(),
    };
    workspace.update(cx, |_, cx| cx.emit(paste));
    reads(&panel, "^[[200~@a.rs  ^[[201~", cx);
    let view = shown(&panel, cx);
    assert!(!view.read_with(cx, |v, _| v.contents().contains("validé")));

    core.pty.kill_all();
}

const AGENT: &str = "bbbbbbbb-0000-4000-8000-000000000001";

/// Entrée, dans le terminal d'une conversation terminée, redemande sa commande au cœur : le bypass
/// coupé entre-temps n'y est plus, et l'onglet comme le panneau des conversations le disent.
#[gpui::test]
fn a_finished_conversation_restarts_with_the_current_settings(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    let index = root.join(".ideuh/conversations");
    std::fs::create_dir_all(&index).unwrap();
    let session = format!(
        r#"{{"id":"{AGENT}","title":"Relancée","createdAt":"2026-01-09T00:00:00Z","engine":"agent-relance"}}"#
    );
    let index_text = format!(r#"{{"version":1,"sessions":[{session}]}}"#);
    std::fs::write(index.join("index.json"), index_text).unwrap();
    let root = root.canonical().unwrap();
    let agent = Declaration {
        id: "agent-relance".into(),
        name: "Agent relancé".into(),
        binary: "/bin/sh".into(),
        stream: "text".into(),
        command: vec!["{autonomy}".into(), "{prompt}".into()],
        interactive_command: vec![
            "-c".into(),
            "echo \"options[$*]\"".into(),
            "agent".into(),
            "{autonomy}".into(),
            "{prompt}".into(),
        ],
        bypass_args: vec!["--libre".into()],
        ..Default::default()
    };
    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
    settings.security.bypass_permissions = true;
    settings.assistants.custom = vec![agent.clone()];
    let (core, state, project, cx) = open(settings, |_| (), base.path(), &root, cx);
    let panel = project.read_with(cx, |p, _| p.terminals().clone());
    let conversations = project.read_with(cx, |p, _| p.conversations().clone());
    // Le registre est commun à tout le processus : un autre test peut l'avoir remplacé.
    let declare = || AssistantRegistry::shared().declare(std::slice::from_ref(&agent));
    let tab = |cx: &mut VisualTestContext| {
        panel.read_with(cx, |p, cx| {
            let tab = &p.tabs[p.of_session(AGENT)?];
            let view = tab.view.read(cx);
            Some((tab.bypass, view.is_stopped(), view.contents()))
        })
    };

    wait(cx, "session lancée en bypass", |cx| {
        if tab(cx).is_none() {
            declare();
            conversations.update_in(cx, |c, window, cx| c.open(AGENT.into(), window, cx));
        }
        tab(cx).filter(|(bypass, stopped, text)| {
            *bypass && *stopped && text.contains("options[--libre]")
        })
    });

    state.update(cx, |state, _| {
        state.update_settings(|settings| settings.security.bypass_permissions = false)
    });
    wait(cx, "bypass coupé", |_| {
        (!core.settings.get().security.bypass_permissions).then_some(())
    });
    panel.update_in(cx, |p, window, cx| p.focus_active(window, cx));
    wait(cx, "relance sans bypass", |cx| {
        let (bypass, stopped, text) = tab(cx)?;
        if stopped && !bypass && text.contains("options[]") {
            return Some(());
        }
        if stopped {
            declare();
            cx.simulate_keystrokes("enter");
        }
        None
    });
    conversations.update(cx, |c, cx| {
        assert!(!c.is_bypass(AGENT));
        assert!(c.outdated(cx).is_none());
    });
    core.pty.kill_all();
}

/// Une configuration relancée attend la fin réelle de l'exécution précédente, onglet affiché ou
/// non.
#[gpui::test]
fn a_relaunch_waits_for_the_end_of_the_previous_program(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();
    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
    let (core, _state, project, cx) = open(settings, |_| (), base.path(), &root, cx);
    let panel = project.read_with(cx, |p, _| p.terminals().clone());
    let script = "trap 'sleep 0.3; echo fin >> journal; exit' HUP; echo début >> journal
while :; do sleep 0.05; done
";
    std::fs::write(root.join("serveur.sh"), script).unwrap();
    let config = RunConfig {
        id: "serveur".into(),
        name: "Serveur".into(),
        command: "exec /bin/sh serveur.sh".into(),
        cwd: String::new(),
        env: Default::default(),
        kind: "saved".into(),
    };
    let journal = || std::fs::read_to_string(root.join("journal")).unwrap_or_default();
    let run = |cx: &mut VisualTestContext| {
        panel.update_in(cx, |p, window, cx| p.run_config(&config, window, cx));
    };
    run(cx);
    wait(cx, "premier départ", |_| {
        (journal() == "début\n").then_some(())
    });
    run(cx);
    // L'horloge simulée n'avance pas : seule la fin du programme peut lancer le suivant.
    let start = Instant::now();
    while journal() != "début\nfin\ndébut\n" {
        assert!(start.elapsed() < Duration::from_secs(30), "{}", journal());
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    core.pty.kill_all();
}

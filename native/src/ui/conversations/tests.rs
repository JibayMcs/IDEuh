//! Le panneau dans une fenêtre sans affichage, sur un projet temporaire : liste, reprise, état,
//! renommage et suppression. L'assistant est déclaré par le test : ceux de l'utilisateur ne sont
//! jamais lancés, ni leurs fichiers touchés.
#![cfg(unix)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
    VisualTestContext, point, px,
};
use gpui_component::{Root, WindowExt};
use ideuh_core::assistants::{AssistantId, AssistantRegistry, Declaration};
use ideuh_core::core::{AppPaths, CoreEvent};
use ideuh_core::hooks::HookEvent;
use ideuh_core::platform::Canonicalize;
use ideuh_core::pty::{self, SpawnRequest};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tabs;

use super::ConversationsView;
use super::files::Line;
use super::mention::Mention;
use super::row::State;
use crate::app::terminals::{TerminalCommand, TerminalRequest};
use crate::app::{self, AppState, Status};
use crate::terminal::Prepared;
use crate::ui;
use crate::ui::i18n::t;
use crate::ui::terminal::{PasteInto, SessionPrepared};

const AGENT: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const FIRST: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const SECOND: &str = "aaaaaaaa-0000-4000-8000-000000000003";
const EMPTY: &str = "aaaaaaaa-0000-4000-8000-000000000004";

/// Fait tourner gpui jusqu'à ce que `check` réponde.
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
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Le registre est commun à tout le processus : un autre test peut l'avoir vidé.
fn declare_agent() {
    AssistantRegistry::shared().declare(&[Declaration {
        id: "agent-de-test".into(),
        name: "Agent de test".into(),
        binary: "/bin/sh".into(),
        stream: "text".into(),
        command: vec!["{prompt}".into()],
        interactive_command: vec!["-c".into(), "sleep 60".into(), "{prompt}".into()],
        env: vec!["AGENT_DE_TEST=oui".into()],
        ..Default::default()
    }]);
}

/// Index des conversations du projet, de la plus récente à la plus ancienne.
fn write_index(root: &Path) {
    let entry = |id: &str, title: &str, day: u32, engine: &str| {
        format!(
            r#"{{"id":"{id}",{title}"createdAt":"2026-01-{day:02}T00:00:00Z","engine":"{engine}"}}"#
        )
    };
    let entries = [
        entry(AGENT, r#""title":"Déclarée","#, 9, "agent-de-test"),
        entry(FIRST, r#""title":"Première","#, 8, "claude"),
        entry(SECOND, r#""title":"Seconde","#, 7, "claude"),
        entry(EMPTY, "", 6, "claude"),
    ];
    let dir = root.join(".ideuh/conversations");
    std::fs::create_dir_all(&dir).unwrap();
    let index = format!(r#"{{"version":1,"sessions":[{}]}}"#, entries.join(","));
    std::fs::write(dir.join("index.json"), index).unwrap();
}

/// Frappe complète dans un dialogue : ses boutons répondent au relâchement de la touche.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    frame(cx);
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn titles(view: &Entity<ConversationsView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let visible = view.visible();
        visible.iter().map(|c| c.title.clone()).collect()
    })
}

#[gpui::test]
fn lists_resumes_renames_and_deletes(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();
    write_index(&root);
    declare_agent();
    let mut settings = Settings::default();
    // L'index écrirait son instantané dans le cache de l'utilisateur.
    settings.analysis.index = false;
    // Une mention sans session ouverte crée une conversation : jamais avec le vrai Claude.
    settings.assistants.conversations = AssistantId::stored("agent-de-test").unwrap();
    let (core, requests) = app::core(AppPaths::under(base.path()), SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
        ui::init(&state, cx);
        state
    });
    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let start = Instant::now();
    let workspace = loop {
        cx.run_until_parked();
        let workspace = state.read_with(cx, |s, _| s.workspace(&id).cloned());
        if let Some(workspace) = workspace
            && workspace.read_with(cx, |w, _| *w.status() == Status::Ready)
        {
            break workspace;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "projet ouvert");
        std::thread::sleep(Duration::from_millis(10));
    };
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let (workspace, slot) = (workspace.clone(), slot.clone());
        move |window, cx| {
            let view = cx.new(|cx| ConversationsView::new(workspace, window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let view: Entity<ConversationsView> = slot.borrow_mut().take().unwrap();
    let asked: Rc<RefCell<Vec<TerminalRequest>>> = Rc::default();
    let _subscription = cx.update(|_, cx| {
        let asked = asked.clone();
        cx.subscribe(&workspace, move |_, request: &TerminalRequest, _| {
            asked.borrow_mut().push(request.clone())
        })
    });
    let state_of = |id: &str, cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.state_of(id));

    // Jamais utilisée : masquée.
    wait(cx, "liste", |cx| {
        (titles(&view, cx) == ["Déclarée", "Première", "Seconde"]).then_some(())
    });
    assert!(!view.read_with(cx, |v, _| v.has_session()));
    assert_eq!(state_of(AGENT, cx), State::Closed);

    // Reprise : la commande de l'assistant part au volet terminal, rattachée à la session.
    let command: TerminalCommand = wait(cx, "commande de reprise", |cx| {
        declare_agent();
        view.update_in(cx, |v, window, cx| v.open(AGENT.into(), window, cx));
        asked.borrow_mut().pop().map(|request| match request {
            TerminalRequest::Run(command) => command,
            other => panic!("{other:?}"),
        })
    });
    assert_eq!(command.title, "Déclarée");
    assert_eq!(command.session.as_deref(), Some(AGENT));
    assert_eq!(command.program, "/bin/sh");
    assert_eq!(Path::new(&command.cwd), root);
    let declared = ("AGENT_DE_TEST".to_string(), "oui".to_string());
    assert!(command.env.contains(&declared), "{:?}", command.env);
    assert_eq!(state_of(AGENT, cx), State::Starting);

    // Le terminal ouvert, la session se montre et ne se relance pas.
    let (output, _events) = mpsc::channel();
    let spawned = SpawnRequest {
        program: Some(command.program),
        args: command.args,
        cwd: command.cwd,
        cols: 80,
        rows: 24,
        env: command.env,
        shell_command: None,
    };
    let terminal = pty::spawn(&core, spawned, Arc::new(output), &id).unwrap();
    wait(cx, "session ouverte", |cx| {
        view.read_with(cx, |v, _| v.open.contains_key(AGENT) && v.has_session())
            .then_some(())
    });
    asked.borrow_mut().clear();
    view.update_in(cx, |v, window, cx| v.open(AGENT.into(), window, cx));
    cx.run_until_parked();
    let show = TerminalRequest::Show {
        session: AGENT.into(),
    };
    assert_eq!(asked.take(), [show]);

    // La passation est réservée aux sessions Claude : la raison est donnée.
    assert_eq!(
        view.read_with(cx, |v, _| v.target()),
        Some(AGENT.to_string())
    );
    wait(cx, "blocage expliqué", |cx| {
        let blocked = view.read_with(cx, |v, _| v.handoff_blocked(AGENT));
        (blocked == Some(t("claude.handoff.blocked.notClaude"))).then_some(())
    });

    // Commandes slash : celles du plugin d'IDEuh puis les intégrées, filtrées à la saisie.
    let names = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| {
            let sheet = v.slash.as_ref().map(|(sheet, _)| sheet.read(cx));
            sheet.map(|s| s.names().into_iter().map(String::from).collect::<Vec<_>>())
        })
    };
    view.update_in(cx, |v, window, cx| v.toggle_slash(window, cx));
    frame(cx);
    wait(cx, "commandes du plugin", |cx| {
        names(cx)?
            .iter()
            .any(|n| n == "ideuh:handoff")
            .then_some(())
    });
    cx.simulate_input("compact");
    wait(cx, "filtre", |cx| {
        (names(cx)?.first().map(String::as_str) == Some("compact")).then_some(())
    });
    cx.simulate_keystrokes("escape");
    wait(cx, "liste refermée", |cx| {
        names(cx).is_none().then_some(())
    });

    // Les hooks donnent l'état ; ceux d'une session sans terminal n'y changent rien.
    let hook = |session: &str, event: &str| {
        core.emit(CoreEvent::ClaudeHook(HookEvent {
            session_id: session.into(),
            event: event.into(),
            message: (event == "Notification").then(|| "Permission ?".into()),
            notification_type: None,
        }))
    };
    for (event, expected) in [
        ("SessionStart", State::Ready),
        ("UserPromptSubmit", State::Working),
        ("Notification", State::Waiting),
        ("Stop", State::Done),
    ] {
        hook(AGENT, event);
        hook(FIRST, event);
        wait(cx, event, |cx| {
            (state_of(AGENT, cx) == expected).then_some(())
        });
        assert_eq!(state_of(FIRST, cx), State::Closed);
    }

    // Renommage au clavier : Échap abandonne, Entrée valide.
    for (key, expected) in [("escape", "Première"), ("enter", "Renommée")] {
        view.update_in(cx, |v, window, cx| v.start_rename(FIRST, window, cx));
        cx.run_until_parked();
        cx.simulate_input("Renommée");
        cx.simulate_keystrokes(key);
        wait(cx, "titre", |cx| {
            (titles(&view, cx).contains(&expected.to_string())).then_some(())
        });
        assert!(view.read_with(cx, |v, _| v.renaming.is_none()));
    }

    // La session ouverte ne se sélectionne pas.
    view.update_in(cx, |v, _, cx| {
        for id in [SECOND, AGENT, FIRST] {
            v.toggle_selected(id, cx);
        }
    });
    let selected = view.read_with(cx, |v, _| v.selected());
    assert_eq!(selected, [FIRST, SECOND]);

    // Rien ne part sans confirmation : Entrée, dans le dialogue, annule.
    let dialog = |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));
    let ask = |ids: &[String], cx: &mut VisualTestContext| {
        let ids = ids.to_vec();
        view.update_in(cx, |v, window, cx| v.confirm_delete(ids, window, cx));
        frame(cx);
        frame(cx);
        assert!(dialog(cx));
    };
    ask(&selected, cx);
    press(cx, "enter");
    assert!(!dialog(cx));
    assert_eq!(titles(&view, cx).len(), 3);

    // Confirmée, avec la session ouverte en plus : elle seule reste.
    let all = [AGENT, FIRST, SECOND].map(String::from);
    ask(&all, cx);
    press(cx, "tab");
    press(cx, "enter");
    wait(cx, "suppression", |cx| {
        (titles(&view, cx) == ["Déclarée"]).then_some(())
    });
    assert!(!dialog(cx));
    let index = std::fs::read_to_string(root.join(".ideuh/conversations/index.json")).unwrap();
    assert!(index.contains(AGENT) && index.contains(EMPTY), "{index}");
    assert!(!index.contains(FIRST) && !index.contains(SECOND), "{index}");

    // Une mention attend que l'assistant soit prêt, puis part au terminal, qui la colle.
    let pasted: Rc<RefCell<Vec<PasteInto>>> = Rc::default();
    let _pasted = cx.update(|_, cx| {
        let pasted = pasted.clone();
        cx.subscribe(&workspace, move |_, paste: &PasteInto, _| {
            pasted.borrow_mut().push(paste.clone())
        })
    });
    let mention = Mention {
        path: root.join("src/a.rs"),
        lines: Some((3, 7)),
    };
    let send = |cx: &mut VisualTestContext| {
        workspace.update(cx, |_, cx| cx.emit(mention.clone()));
        cx.run_until_parked();
    };
    let pending =
        |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.pending.values().next().cloned());
    send(cx);
    send(cx);
    let twice = "@src/a.rs#L3-7 @src/a.rs#L3-7 ";
    assert_eq!(pending(cx).as_deref(), Some(twice));
    // Une autorisation demandée entre-temps la retient : le texte y répondrait.
    hook(AGENT, "Notification");
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!(state_of(AGENT, cx), State::Waiting);
    assert_eq!(pending(cx).as_deref(), Some(twice));
    assert!(pasted.borrow().is_empty());
    // L'autorisation donnée, elle part.
    hook(AGENT, "PreToolUse");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!(pending(cx), None);
    let sent = PasteInto {
        session: AGENT.into(),
        text: twice.into(),
    };
    assert_eq!(pasted.take(), [sent]);
    // Prête, mais arrêtée sur une autorisation : retenue dès la demande.
    hook(AGENT, "Notification");
    cx.run_until_parked();
    send(cx);
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert!(pending(cx).is_some() && pasted.borrow().is_empty());
    hook(AGENT, "Stop");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!((pending(cx), pasted.take().len()), (None, 1));
    // Survolée, une conversation qui a des messages montre leur aperçu à côté de sa ligne.
    view.update(cx, |v, cx| {
        let agent = v.list.iter_mut().find(|c| c.id == AGENT).unwrap();
        agent.has_transcript = true;
        cx.notify();
    });
    frame(cx);
    let hovered = (20..300).step_by(10).any(|y| {
        cx.simulate_mouse_move(point(px(120.), px(y as f32)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        frame(cx);
        view.read_with(cx, |v, cx| v.preview.read(cx).shows(AGENT))
    });
    assert!(hovered);
    wait(cx, "aperçu lu", |cx| {
        let read = view.read_with(
            cx,
            |v, cx| matches!(&v.preview.read(cx).messages, Some(Ok(list)) if list.is_empty()),
        );
        read.then_some(())
    });
    frame(cx);

    // Dépliée, une conversation montre ses fichiers sous sa ligne ; ici, aucun.
    view.update(cx, |v, cx| v.toggle_files(AGENT, cx));
    let note = Line::Note(AGENT.into());
    let lines = view.read_with(cx, |v, _| v.lines());
    assert_eq!(lines, [Line::Conversation(0), note]);
    view.update(cx, |v, cx| v.toggle_files(AGENT, cx));

    // Réglages changés depuis le lancement : la session est à relancer, à la même place.
    assert!(view.update(cx, |v, cx| v.outdated(cx)).is_none());
    view.update(cx, |v, _| {
        v.launches.get_mut(AGENT).unwrap().bypass = true;
        assert!(v.is_bypass(AGENT));
    });
    let (reason, ids) = view.update(cx, |v, cx| v.outdated(cx)).unwrap();
    assert_eq!(reason, "claude.banner.bypassOff");
    frame(cx);
    asked.borrow_mut().clear();
    declare_agent();
    view.update_in(cx, |v, window, cx| v.relaunch(ids, window, cx));
    assert_eq!(state_of(AGENT, cx), State::Starting);
    let again = wait(cx, "relance", |_| asked.borrow_mut().pop());
    let TerminalRequest::Run(again) = again else {
        panic!("{again:?}")
    };
    assert!(again.replace && !again.bypass);
    assert_eq!(again.session.as_deref(), Some(AGENT));
    assert!(!view.read_with(cx, |v, _| v.is_bypass(AGENT)));

    // Repartie d'elle-même dans son terminal : ses options sont celles de ce départ.
    for bypass in [true, false] {
        let prepared = Prepared {
            bypass,
            options: Vec::new(),
        };
        let event = SessionPrepared {
            session: AGENT.into(),
            prepared,
        };
        workspace.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.is_bypass(AGENT)), bypass);
    }

    // Terminal fermé : la conversation se referme dans la liste.
    core.pty.kill(terminal);
    cx.executor().advance_clock(Duration::from_secs(11));
    wait(cx, "session fermée", |cx| {
        (state_of(AGENT, cx) == State::Closed).then_some(())
    });

    // Aucune session ouverte : la mention part dans une nouvelle conversation.
    let created: TerminalCommand = wait(cx, "nouvelle conversation", |cx| {
        declare_agent();
        if view.read_with(cx, |v, _| v.creating.is_none() && v.pending.is_empty()) {
            send(cx);
        }
        asked.borrow_mut().pop().map(|request| match request {
            TerminalRequest::Run(command) => command,
            other => panic!("{other:?}"),
        })
    });
    assert_eq!(created.program, "/bin/sh");
    let id = created.session.unwrap();
    assert_ne!(id, AGENT);
    assert_eq!(pending(cx).as_deref(), Some("@src/a.rs#L3-7 "));
    assert!(view.read_with(cx, |v, _| v.is_opening(&id)));

    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
    AssistantRegistry::shared().declare(&[]);
}

/// Le menu choisit l'assistant de cette conversation seulement : la préférence, commune à tous les
/// projets, ne bouge pas.
#[gpui::test]
fn choosing_an_assistant_once_is_not_a_preference(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();
    declare_agent();
    let mut settings = Settings::default();
    settings.analysis.index = false;
    let before = settings.assistants.conversations;
    let agent = AssistantId::stored("agent-de-test").unwrap();
    assert_ne!(before, agent);
    let (core, requests) = app::core(AppPaths::under(base.path()), SettingsState::new(settings));
    let file = base.path().join("settings.toml");
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| state.set_settings_file(file.clone()));
        ui::init(&state, cx);
        state
    });
    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let start = Instant::now();
    let workspace = loop {
        cx.run_until_parked();
        let workspace = state.read_with(cx, |s, _| s.workspace(&id).cloned());
        if let Some(workspace) = workspace
            && workspace.read_with(cx, |w, _| *w.status() == Status::Ready)
        {
            break workspace;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "projet ouvert");
        std::thread::sleep(Duration::from_millis(10));
    };
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let (workspace, slot) = (workspace.clone(), slot.clone());
        move |window, cx| {
            let view = cx.new(|cx| ConversationsView::new(workspace, window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let view: Entity<ConversationsView> = slot.borrow_mut().take().unwrap();
    let asked: Rc<RefCell<Vec<TerminalRequest>>> = Rc::default();
    let _subscription = cx.update(|_, cx| {
        let asked = asked.clone();
        cx.subscribe(&workspace, move |_, request: &TerminalRequest, _| {
            asked.borrow_mut().push(request.clone())
        })
    });
    declare_agent();
    view.update_in(cx, |v, window, cx| v.create(Some(agent), window, cx));
    let preferred = || core.settings.get().assistants.conversations;
    let request = wait(cx, "conversation lancée", |_| {
        assert_eq!(preferred(), before, "la préférence a changé");
        asked.borrow_mut().pop()
    });
    let TerminalRequest::Run(command) = request else {
        panic!("{request:?}")
    };
    assert_eq!(command.program, "/bin/sh", "l'assistant choisi");
    state.read_with(cx, |state, _| state.flush_settings());
    assert_eq!(preferred(), before);
    assert!(!file.exists(), "rien n'est écrit dans les réglages");
}

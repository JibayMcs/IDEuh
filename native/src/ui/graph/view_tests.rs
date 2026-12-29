//! Un graphe et le panneau Tâches dans une fenêtre sans affichage, sur un dépôt temporaire :
//! ouverture, édition enregistrée par le cœur, mise à jour par ses événements, fermeture.
#![cfg(unix)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
};
use gpui_component::Root;
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::{AppPaths, ProjectEvent};
use ideuh_core::graph_model::edit::{blank_node, editable};
use ideuh_core::orchestrator::store::{create_graph, graph_get, save_graph};
use ideuh_core::orchestrator::{GraphStatus, NodeKind, Planned};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{core::executor, tabs};

use super::state_tests::planned;
use crate::app::{self, AppState};
use crate::ui;
use crate::ui::main_window::MainWindow;

/// Fait tourner gpui jusqu'à ce que `check` réponde.
fn wait<T>(
    cx: &mut VisualTestContext,
    what: &str,
    mut check: impl FnMut(&mut VisualTestContext) -> Option<T>,
) -> T {
    let start = Instant::now();
    loop {
        // Les attentes avant enregistrement et relecture suivent l'horloge simulée.
        cx.executor().advance_clock(Duration::from_millis(500));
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

#[gpui::test]
fn a_graph_is_opened_edited_and_followed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonical().unwrap();
    let id = planned(&root).graph.id;

    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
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
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let (center, tasks) = project.read_with(cx, |p, _| (p.center().clone(), p.tasks().clone()));
    let stored = || -> Planned {
        let (core, root) = (core.clone(), root.slash());
        executor::block_on(async move { graph_get(&core, &root, id).await }).unwrap()
    };

    // Le panneau liste le graphe ; le cœur demande de l'ouvrir, comme le fait le MCP.
    wait(cx, "graphe dans la liste", |cx| {
        tasks.read_with(cx, |t, _| {
            let mut graphs = t.lists().shown_graphs();
            graphs.any(|g| g.id == id && g.nodes == 4).then_some(())
        })
    });
    tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
    let graph = wait(cx, "graphe ouvert", |cx| {
        let view = center.read_with(cx, |c, _| c.active().cloned())?;
        // Dessiné : la première image cadre le graphe.
        let drawn = view.read_with(cx, |v, _| v.board()?.camera());
        drawn.map(|_| view)
    });

    // Édition : le nœud ajouté est enregistré par le cœur.
    graph.update(cx, |view, cx| {
        view.set_editing(true, cx);
        view.add(NodeKind::Check, cx);
    });
    // Un nœud ajouté ailleurs, que la vue n'a pas encore lu, n'est pas effacé.
    let mut nodes = editable(&stored().graph.nodes);
    let elsewhere = blank_node(NodeKind::Check, "ailleurs", "Ailleurs", None, "");
    nodes.push(elsewhere);
    save_graph(&root, id, &nodes).unwrap();
    wait(cx, "nœud enregistré", |cx| {
        let nodes = stored().graph.nodes;
        let saved = ["n1", "ailleurs"].map(|id| nodes.iter().any(|n| n.id == id)) == [true; 2];
        (saved && graph.read_with(cx, |v, _| v.sync.idle())).then_some(())
    });

    // Une carte glissée à la souris garde sa place dans la base.
    let (from, area) = graph.read_with(cx, |view, _| {
        let board = view.board().unwrap();
        let card = board.cards().into_iter().find(|c| c.id == "d").unwrap();
        let center = (card.x + card.w / 2., card.y + 44.);
        (board.camera().unwrap().to_screen(center), view.area)
    });
    #[allow(clippy::cast_possible_truncation)]
    let from = area.origin + point(px(from.0 as f32), px(from.1 as f32));
    let before = stored().graph.nodes.iter().find(|n| n.id == "d").unwrap().y;
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let to = from + point(px(0.), px(60.));
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(
        graph.read_with(cx, |v, _| v.board().unwrap().selected().to_vec()),
        ["d"]
    );
    wait(cx, "position enregistrée", |_| {
        let y = stored().graph.nodes.iter().find(|n| n.id == "d")?.y;
        (y > before).then_some(())
    });

    // Changé ailleurs : l'événement du cœur met à jour le canevas, la vue reste où elle était.
    let camera = graph.read_with(cx, |v, _| v.board().unwrap().camera());
    let mut nodes = editable(&stored().graph.nodes);
    nodes[0].task.title = "Changé ailleurs".into();
    save_graph(&root, id, &nodes).unwrap();
    tabs::emit_project(&core, &root, ProjectEvent::GraphChanged { graph_id: id });
    wait(cx, "relecture", |cx| {
        graph.read_with(cx, |view, _| {
            let title = &view.board()?.node("a")?.title;
            (title == "Changé ailleurs").then_some(())
        })
    });
    assert_eq!(
        graph.read_with(cx, |v, _| v.board().unwrap().camera()),
        camera
    );

    // Renommé puis fermé aussitôt : rien n'est perdu. Le projet reste ouvert.
    cx.update(|window, cx| {
        graph.update(cx, |view, cx| {
            view.title
                .update(cx, |input, cx| input.set_value("Nouveau nom", window, cx));
        });
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(center.read_with(cx, |c, _| c.active().is_none()));
    assert!(state.read_with(cx, |s, _| s.workspace(&tab).is_some()));
    drop(graph);
    wait(cx, "titre enregistré", |_| {
        (stored().graph.title == "Nouveau nom").then_some(())
    });
    assert_eq!(stored().graph.status, GraphStatus::Draft);

    // Un second graphe apparaît dans le panneau sans rien demander.
    let other = create_graph(&root, "Autre", "", &[]).unwrap().graph.id;
    tabs::emit_project(&core, &root, ProjectEvent::GraphChanged { graph_id: other });
    wait(cx, "second graphe", |cx| {
        let count = tasks.read_with(cx, |t, _| t.lists().shown_graphs().count());
        (count == 2).then_some(())
    });

    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

//! Un graphe et le panneau Tâches dans une fenêtre sans affichage, sur un dépôt temporaire :
//! ouverture, édition enregistrée par le cœur, mise à jour par ses événements, fermeture.
#![cfg(unix)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use gpui_component::Root;
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::{AppPaths, ProjectEvent};
use ideuh_core::graph_model::edit::{blank_node, editable};
use ideuh_core::orchestrator::store::{
    create_graph, graph_get, save_graph, test_set_node, test_set_status,
};
use ideuh_core::orchestrator::{GraphStatus, NodeKind, NodeState, Planned, Risk};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::scheduler::pause_point;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{core::executor, tabs};

use super::GraphView;
use super::state_tests::planned;
use super::view::Look;
use crate::app::{self, AppState};
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::node::form::Pick;
use crate::ui::node::{NodePanel, PanelTab, Place};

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
        let card = board.cards().iter().find(|c| c.id == "d").unwrap();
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

    // La liste du panneau Tâches suit ce graphe, et se parcourt au clavier sans changer le zoom.
    let zoom = |cx: &mut VisualTestContext| {
        graph.read_with(cx, |v, _| v.board().unwrap().camera().unwrap().zoom)
    };
    let before = zoom(cx);
    for (key, selected) in [("home", "a"), ("down", "b"), ("up", "a"), ("end", "n1")] {
        let titles = cx.update(|window, cx| {
            tasks.update(cx, |tasks, cx| tasks.press_in_nodes(key, window, cx))
        });
        cx.run_until_parked();
        assert!(titles.len() == 6 && titles[0] == "a", "{titles:?}");
        let now = graph.read_with(cx, |v, _| v.board().unwrap().selected().to_vec());
        assert_eq!(now, [selected], "{key}");
    }
    assert_eq!(zoom(cx), before);
    // Entrée lit de près le nœud choisi, et rend le clavier au canevas.
    let titles = cx.update(|window, cx| {
        tasks.update(cx, |tasks, cx| tasks.press_in_nodes("enter", window, cx))
    });
    cx.run_until_parked();
    assert_eq!(titles.len(), 6);
    let on_canvas = cx.update(|window, cx| graph.read(cx).focus.is_focused(window));
    assert!(on_canvas);
    assert_eq!(
        graph.read_with(cx, |v, _| v.board().unwrap().selected().to_vec()),
        ["n1"]
    );
    cx.update(|window, cx| {
        tasks.update(cx, |tasks, cx| tasks.press_in_nodes("escape", window, cx));
    });
    assert!(graph.read_with(cx, |v, _| v.board().unwrap().selected().is_empty()));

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

/// Édition à chaud : en attente, abandonnée, refusée par le cœur, appliquée.
#[gpui::test]
fn a_running_graph_is_edited_through_the_banner(cx: &mut TestAppContext) {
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
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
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
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let center = project.read_with(cx, |p, _| p.center().clone());
    let stored = || -> Planned {
        let (core, root) = (core.clone(), root.slash());
        executor::block_on(async move { graph_get(&core, &root, id).await }).unwrap()
    };
    let has = |node: &str| stored().graph.nodes.iter().any(|n| n.id == node);
    let changed = || tabs::emit_project(&core, &root, ProjectEvent::GraphChanged { graph_id: id });
    tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
    let graph: Entity<GraphView> = wait(cx, "graphe ouvert", |cx| {
        let view = center.read_with(cx, |c, _| c.active().cloned())?;
        view.read_with(cx, |v, _| v.board()?.camera())?;
        Some(view)
    });
    let unapplied =
        |cx: &mut VisualTestContext| graph.read_with(cx, |v, _| v.board().unwrap().unapplied());
    let shows = |cx: &mut VisualTestContext, node: &str| {
        graph.read_with(cx, |v, _| v.board().unwrap().node(node).is_some())
    };

    let duplicate = |cx: &mut VisualTestContext| {
        graph.update(cx, |view, cx| {
            view.set_editing(true, cx);
            view.select(vec!["d".into()], cx);
            view.duplicate(cx);
        });
    };

    // Graphe repris sans que la vue le sache encore : le cœur retient l'enregistrement automatique,
    // même parti à la fermeture de l'onglet, et la modification attend « Appliquer ».
    test_set_status(&root, id, GraphStatus::Running).unwrap();
    duplicate(cx);
    assert!(!unapplied(cx));
    cx.update(|window, cx| {
        center.update(cx, |center, cx| assert!(center.close_active(window, cx)));
    });
    wait(cx, "enregistrement retenu", |cx| {
        graph.read_with(cx, |v, _| {
            (v.sync.idle() && v.board()?.unapplied()).then_some(())
        })
    });
    assert!(shows(cx, "n1") && !has("n1"));
    tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
    wait(cx, "retrouvé", |cx| {
        center.read_with(cx, |c, _| (c.active() == Some(&graph)).then_some(()))
    });
    graph.update(cx, |view, cx| view.discard_edits(cx));
    assert!(!unapplied(cx) && !shows(cx, "n1"));

    changed();
    wait(cx, "graphe en cours", |cx| {
        graph.read_with(cx, |v, _| {
            (v.board()?.graph().status == GraphStatus::Running).then_some(())
        })
    });

    // Le point de pause posé ailleurs est annoncé par son propre événement.
    let (other, target) = (core.clone(), root.slash());
    executor::block_on(async move {
        pause_point::graph_node_pause_after(&other, &target, id, "c".into(), true).await
    })
    .unwrap();
    wait(cx, "point de pause", |cx| {
        graph.read_with(cx, |v, _| v.board()?.node("c")?.pause_after.then_some(()))
    });

    // Une modification attend, sans être enregistrée.
    duplicate(cx);
    wait(cx, "en attente", |cx| {
        graph.read_with(cx, |v, _| v.sync.idle()).then_some(())
    });
    assert!(unapplied(cx) && shows(cx, "n1") && !has("n1"));

    // L'onglet fermé puis rouvert la retrouve.
    cx.update(|window, cx| {
        center.update(cx, |center, cx| assert!(center.close_active(window, cx)));
    });
    tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
    wait(cx, "rouvert", |cx| {
        center.read_with(cx, |c, _| (c.active() == Some(&graph)).then_some(()))
    });
    assert!(unapplied(cx) && shows(cx, "n1"));

    // Abandonner.
    graph.update(cx, |view, cx| view.discard_edits(cx));
    assert!(!unapplied(cx) && !shows(cx, "n1") && !has("n1"));

    // Refus du cœur : « a » démarre avant d'être supprimé. La modification reste à corriger.
    graph.update(cx, |view, cx| {
        view.set_editing(true, cx);
        view.change(|board| board.remove(&["a".into()]), cx);
    });
    test_set_node(&root, id, "a", NodeState::Running, None, None).unwrap();
    graph.update(cx, |view, cx| view.apply_edits(cx));
    wait(cx, "refus", |cx| {
        graph.read_with(cx, |v, _| {
            let back = v.board()?.node("a").is_some();
            (v.sync.idle() && back).then_some(())
        })
    });
    assert!(unapplied(cx) && has("a"));
    graph.update(cx, |view, cx| view.discard_edits(cx));

    // « Terminer » applique ce qui attend, puis referme l'édition.
    duplicate(cx);
    graph.update(cx, |view, cx| view.set_editing(false, cx));
    wait(cx, "appliqué", |cx| {
        graph.read_with(cx, |v, _| {
            let board = v.board()?;
            (!board.unapplied() && !board.editing()).then_some(())
        })
    });
    assert!(has("n1") && shows(cx, "n1"));

    // Fermeture pendant une écriture : rien n'est perdu, pas d'avertissement.
    graph.update(cx, |view, cx| {
        view.set_editing(true, cx);
        assert!(view.configure_for_test(cx));
        view.save(cx);
        assert!(view.sync.writing());
        assert!(view.configure_for_test(cx));
        assert!(view.flush(cx), "l'écriture en cours reprendra le reste");
    });
    wait(cx, "enregistré", |cx| {
        graph.read_with(cx, |v, _| v.sync.idle()).then_some(())
    });

    // Gestes du canevas au clavier et à la molette.
    cx.update(|window, cx| {
        let focus = graph.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    let selected = |cx: &mut VisualTestContext| {
        graph.read_with(cx, |v, _| v.board().unwrap().selected().len())
    };
    cx.simulate_keystrokes("ctrl-a");
    assert_eq!(selected(cx), 5);
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), 0);
    let camera = |cx: &mut VisualTestContext| {
        graph.read_with(cx, |v, _| v.board().unwrap().camera().unwrap())
    };
    let before = camera(cx);
    let at = graph.read_with(cx, |v, _| v.area.center());
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
        ..Default::default()
    });
    assert!(camera(cx).zoom < before.zoom);
    cx.simulate_keystrokes("f");
    assert!((camera(cx).zoom - before.zoom).abs() < 0.2);
    // L ramène à la taille de lecture ; - et + changent le zoom d'un cran, dans les deux sens.
    cx.simulate_keystrokes("l");
    assert!(graph.read_with(cx, |v, _| v.board().unwrap().is_reading()));
    let reading = camera(cx).zoom;
    cx.simulate_keystrokes("-");
    let smaller = camera(cx).zoom;
    assert!(smaller < reading, "{smaller} < {reading}");
    cx.simulate_keystrokes("=");
    assert!(camera(cx).zoom > smaller);

    // Formulaire : le nœud sélectionné en édition le montre, et son choix attend « Appliquer ».
    graph.update(cx, |view, cx| {
        view.set_editing(true, cx);
        view.select(vec!["d".into()], cx);
    });
    let form = wait(cx, "formulaire", |cx| {
        let panel = graph.read_with(cx, |v, _| v.panel().cloned())?;
        panel.read_with(cx, |p, _| {
            (p.node_id() == "d").then(|| p.form().cloned())?
        })
    });
    form.update(cx, |form, cx| form.pick(Pick::Risk(Risk::High), cx));
    cx.run_until_parked();
    assert!(unapplied(cx));
    let risk = |nodes: &[ideuh_core::orchestrator::GraphNode]| {
        nodes.iter().find(|n| n.id == "d").map(|n| n.risk)
    };
    assert_eq!(risk(&stored().graph.nodes), Some(Risk::Low));

    // Un nœud pas encore appliqué : hors du compteur, et sans point de pause.
    let total = stored().graph.nodes.len();
    graph.update(cx, |view, cx| view.add(NodeKind::Check, cx));
    cx.run_until_parked();
    graph.read_with(cx, |v, _| {
        let board = v.board().unwrap();
        assert_eq!(board.progress().total, total);
        assert!(!v.node_data("n2").unwrap().applied);
    });

    // Terminé pendant que des modifications attendent : plus rien à appliquer.
    test_set_status(&root, id, GraphStatus::Done).unwrap();
    changed();
    wait(cx, "terminé", |cx| {
        graph.read_with(cx, |v, _| {
            (v.board()?.graph().status == GraphStatus::Done).then_some(())
        })
    });
    graph.update(cx, |view, cx| view.apply_edits(cx));
    cx.run_until_parked();
    assert!(unapplied(cx) && shows(cx, "n2") && !has("n2"));
    graph.update(cx, |view, cx| view.discard_edits(cx));
    assert!(!unapplied(cx) && !shows(cx, "n2"));

    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Présentation gardée, export en image, panneau flottant puis dans sa propre fenêtre.
#[gpui::test]
fn a_graph_keeps_its_look_and_is_exported(cx: &mut TestAppContext) {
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
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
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
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let center = project.read_with(cx, |p, _| p.center().clone());
    let open = |cx: &mut VisualTestContext| -> Entity<GraphView> {
        tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
        wait(cx, "graphe ouvert", |cx| {
            let view = center.read_with(cx, |c, _| c.active().cloned())?;
            view.read_with(cx, |v, _| v.board()?.camera())?;
            Some(view)
        })
    };
    let graph = open(cx);

    // Présentation, enregistrée à la fermeture de l'onglet.
    cx.update(|window, cx| {
        graph.update(cx, |view, cx| {
            let look = Look {
                vertical: true,
                step: true,
                ..Look::default()
            };
            view.set_look(look, cx);
            view.fit_cards(window, cx);
            view.change(
                |board| {
                    board.toggle_fold("b");
                    board.zoom(0.7, (10., 10.));
                    Ok(None)
                },
                cx,
            );
        });
    });
    wait(cx, "positions enregistrées", |cx| {
        graph.read_with(cx, |v, _| v.sync.idle()).then_some(())
    });
    let kept = graph.read_with(cx, |v, _| v.board().unwrap().saved_view());
    cx.update(|window, cx| {
        center.update(cx, |center, cx| assert!(center.close_active(window, cx)));
    });
    let closed = graph.downgrade();
    drop(graph);
    wait(cx, "vue libérée", |_| {
        closed.upgrade().is_none().then_some(())
    });
    let graph = open(cx);
    graph.read_with(cx, |v, _| {
        let board = v.board().unwrap();
        assert_eq!(board.saved_view(), kept);
        assert!(board.look().vertical && board.is_open("b"));
    });

    // Export par le dialogue du système : une image complète, qui se relit.
    let file = base.path().join("graphe.png");
    cx.update(|window, cx| graph.update(cx, |view, cx| view.export_png(window, cx)));
    wait(cx, "dialogue", |cx| {
        cx.did_prompt_for_new_path().then_some(())
    });
    let chosen = file.clone();
    cx.simulate_new_path_selection(move |_| Some(chosen));
    wait(cx, "export fini", |cx| {
        graph.read_with(cx, |v, _| !v.exporting).then_some(())
    });
    let image = image::open(&file).unwrap().into_rgba8();
    let background = *image.get_pixel(0, 0);
    let drawn = image.pixels().filter(|pixel| **pixel != background).count();
    assert!(image.width() > 600 && drawn > 10_000, "{drawn}");

    // Panneau flottant, dans le canevas.
    graph.update(cx, |view, cx| {
        view.set_floating(true, cx);
        view.select(vec!["a".into()], cx);
    });
    cx.run_until_parked();
    let panel = |cx: &mut VisualTestContext| graph.read_with(cx, |v, _| v.panel().cloned());
    let shown = panel(cx).unwrap();
    assert_eq!(shown.read_with(cx, |p, _| p.place()), Place::Floating);
    let count = cx.update(|_, cx| cx.windows().len());
    cx.update(|window, cx| {
        shown.update(cx, |panel, cx| {
            panel.show_tab(PanelTab::Journal, cx);
            let instruction = panel.instruction().clone();
            instruction.update(cx, |input, cx| input.set_value("À garder", window, cx));
        });
    });
    let typed = |cx: &mut VisualTestContext, panel: &Entity<NodePanel>| {
        panel.read_with(cx, |p, cx| {
            (p.tab(), p.instruction().read(cx).value().to_string())
        })
    };
    let kept = (PanelTab::Journal, "À garder".to_string());

    // Détaché : il quitte le graphe et suit la sélection, sauf si on lui demande de rester.
    graph.update(cx, |view, cx| view.detach("a".into(), cx));
    let (_, content) = wait(cx, "fenêtre du nœud", |cx| {
        graph.read_with(cx, |v, _| v.node_window())
    });
    let shows = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        content.read_with(cx, |w, cx| {
            w.panel().map(|p| p.read(cx).node_id().to_string())
        })
    };
    let select = |cx: &mut VisualTestContext, id: &str| {
        graph.update(cx, |view, cx| view.select(vec![id.into()], cx));
    };
    assert_eq!(shows(cx).as_deref(), Some("a"));
    assert!(panel(cx).is_none());
    // La saisie suit le panneau : détaché, remis dans le graphe, puis fenêtre fermée à la main.
    let inside = content.read_with(cx, |w, _| w.panel().cloned()).unwrap();
    assert_eq!(typed(cx, &inside), kept);
    drop((content, inside));
    graph.update(cx, |view, cx| view.attach("a".into(), cx));
    wait(cx, "fenêtre fermée", |cx| {
        (cx.update(|_, cx| cx.windows().len()) == count).then_some(())
    });
    let shown = panel(cx).unwrap();
    assert_eq!(typed(cx, &shown), kept);
    graph.update(cx, |view, cx| view.detach("a".into(), cx));
    let window = wait(cx, "fenêtre du nœud", |cx| {
        graph.read_with(cx, |v, _| v.node_window()).map(|(w, _)| w)
    });
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    let shown = wait(cx, "panneau revenu", &panel);
    assert_eq!(typed(cx, &shown), kept);

    graph.update(cx, |view, cx| view.detach("a".into(), cx));
    let (window, content) = wait(cx, "fenêtre du nœud", |cx| {
        graph.read_with(cx, |v, _| v.node_window())
    });
    let shows = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        content.read_with(cx, |w, cx| {
            w.panel().map(|p| p.read(cx).node_id().to_string())
        })
    };
    select(cx, "b");
    assert_eq!(shows(cx).as_deref(), Some("b"));
    window
        .update(cx, |_, window, cx| {
            content.update(cx, |content, cx| content.set_follow(false, window, cx));
        })
        .unwrap();
    select(cx, "c");
    assert_eq!(shows(cx).as_deref(), Some("b"));

    // Remis dans le graphe : la fenêtre se ferme, son nœud est sélectionné.
    drop(content);
    graph.update(cx, |view, cx| view.attach("b".into(), cx));
    wait(cx, "fenêtre fermée", |cx| {
        (cx.update(|_, cx| cx.windows().len()) == count).then_some(())
    });
    let shown = panel(cx).unwrap();
    assert_eq!(shown.read_with(cx, |p, _| p.node_id().to_string()), "b");

    // Fermée par l'utilisateur, puis avec l'onglet du graphe : elle ne lui survit pas.
    for by_tab in [false, true] {
        graph.update(cx, |view, cx| view.detach("b".into(), cx));
        let window = wait(cx, "fenêtre du nœud", |cx| {
            graph.read_with(cx, |v, _| v.node_window()).map(|(w, _)| w)
        });
        if by_tab {
            cx.update(|window, cx| {
                center.update(cx, |center, cx| assert!(center.close_active(window, cx)));
            });
        } else {
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
        }
        wait(cx, "fenêtre fermée", |cx| {
            (cx.update(|_, cx| cx.windows().len()) == count).then_some(())
        });
        assert!(graph.read_with(cx, |v, _| v.node_window().is_none()));
    }

    // Ni à la fenêtre du projet : l'application ne s'arrêterait pas.
    let graph = open(cx);
    graph.update(cx, |view, cx| view.detach("b".into(), cx));
    wait(cx, "fenêtre du nœud", |cx| {
        graph.read_with(cx, |v, _| v.node_window()).map(drop)
    });
    cx.update(|window, _| window.remove_window());
    wait(cx, "fenêtres fermées", |cx| {
        let all: &mut TestAppContext = cx;
        all.update(|cx| cx.windows().is_empty()).then_some(())
    });

    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(&root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[gpui::test]
fn the_bar_holds_the_settings_and_the_run_time(cx: &mut TestAppContext) {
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
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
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
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let center = project.read_with(cx, |p, _| p.center().clone());
    let stored = || -> Planned {
        let (core, root) = (core.clone(), root.slash());
        executor::block_on(async move { graph_get(&core, &root, id).await }).unwrap()
    };
    cx.simulate_resize(size(px(1600.), px(800.)));
    tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
    let graph: Entity<GraphView> = wait(cx, "graphe ouvert", |cx| {
        let view = center.read_with(cx, |c, _| c.active().cloned())?;
        view.read_with(cx, |v, _| v.board()?.camera())?;
        Some(view)
    });
    let bounds =
        |cx: &mut VisualTestContext, name: &'static str| wait(cx, name, |cx| cx.debug_bounds(name));
    let frozen = |cx: &mut VisualTestContext| {
        let settings = graph.update(cx, |view, cx| view.settings_for_test(cx));
        let fixed = settings.iter().filter(|(_, reason)| reason.is_some());
        fixed.map(|(id, _)| *id).collect::<Vec<_>>()
    };

    // Brouillon : tout se règle, pas de durée.
    bounds(cx, "menu-graphe");
    assert!(frozen(cx).is_empty());
    assert!(cx.debug_bounds("duree-graphe").is_none());

    // Une bascule d'un clic, un choix dans le menu au clavier.
    let escalate = stored().graph.config.escalate;
    let button = bounds(cx, "reglage-escalade");
    cx.simulate_click(button.center(), Modifiers::default());
    wait(cx, "escalade", |_| {
        (stored().graph.config.escalate != escalate).then_some(())
    });
    let parallelism = stored().graph.config.parallelism;
    let button = bounds(cx, "reglage-parallelisme");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    // Le menu prend le focus pendant un dessin : les touches le trouvent au suivant.
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    // La valeur en cours est déjà choisie : « bas » passe à la suivante.
    cx.simulate_keystrokes("down enter");
    wait(cx, "parallélisme", |_| {
        (stored().graph.config.parallelism == parallelism + 1).then_some(())
    });

    // Les explications du menu des vérifications passent à la ligne, sans être coupées.
    let button = bounds(cx, "reglage-verification");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    for name in ["explication-verification", "explication-securite"] {
        let text = bounds(cx, name);
        assert!(text.size.height > px(40.), "{name} : {text:?}");
        assert!(text.right() <= px(1600.), "{name} : {text:?}");
        assert!(text.size.width <= px(400.), "{name} : {text:?}");
    }
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // La barre garde sa hauteur quand la largeur diminue, et ne déborde pas.
    let height = bounds(cx, "barre-graphe").size.height;
    for width in [1600., 1200., 1000., 850., 700.] {
        cx.simulate_resize(size(px(width), px(800.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let bar = bounds(cx, "barre-graphe");
        let menu = bounds(cx, "menu-graphe");
        assert_eq!(bar.size.height, height, "{width}");
        assert!(menu.right() <= bar.right(), "{width} : {menu:?} {bar:?}");
        assert!(menu.bottom() <= bar.bottom(), "{width}");
    }
    // Très étroit : les réglages sont partis dans le menu « ... », qui s'ouvre.
    cx.simulate_resize(size(px(500.), px(800.)));
    wait(cx, "réglages repliés", |cx| {
        cx.debug_bounds("reglage-escalade").is_none().then_some(())
    });
    assert_eq!(bounds(cx, "barre-graphe").size.height, height);
    let button = bounds(cx, "menu-graphe");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_resize(size(px(1600.), px(800.)));

    for status in [GraphStatus::Running, GraphStatus::Paused, GraphStatus::Done] {
        test_set_status(&root, id, status).unwrap();
        tabs::emit_project(&core, &root, ProjectEvent::GraphChanged { graph_id: id });
        wait(cx, "état relu", |cx| {
            let now = graph.read_with(cx, |v, _| v.board().unwrap().graph().status);
            (now == status).then_some(())
        });
        bounds(cx, "duree-graphe");
        assert_eq!(
            frozen(cx),
            [
                "reglage-executeur",
                "reglage-modele",
                "reglage-verification"
            ],
            "{status:?}"
        );
        assert_eq!(bounds(cx, "barre-graphe").size.height, height);
    }

    // Un clic sur la durée ouvre les statistiques.
    let button = bounds(cx, "duree-graphe");
    cx.simulate_click(button.center(), Modifiers::default());
    bounds(cx, "statistiques");
}

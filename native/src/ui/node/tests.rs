//! Le panneau dans une fenêtre sans affichage, sur un dépôt temporaire : ouverture à la
//! sélection, point de pause et décisions enregistrés par le cœur.

use ideuh_core::scheduler::ChatEntry;

use gpui::{px, size};

use super::{Leave, PanelTab, Place, leave, read_diff, tail_start, width};

/// Le patch du cœur se lit par la vue de diff : fichier modifié (sans fin de ligne), supprimé,
/// nouveau, et binaire.
#[test]
fn the_task_diff_is_read_file_by_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(root.join("a.txt"), "un\ndeux\n").unwrap();
    std::fs::write(root.join("b.txt"), "parti\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    let base = git(&["rev-parse", "HEAD"]);
    let worktree = root.to_str().unwrap();
    assert!(read_diff(worktree, &base).unwrap().0.is_empty());

    std::fs::write(root.join("a.txt"), "un\ntrois").unwrap();
    std::fs::remove_file(root.join("b.txt")).unwrap();
    std::fs::write(root.join("c.txt"), "nouveau\n").unwrap();
    std::fs::write(root.join("d.bin"), [0_u8, 1, 2]).unwrap();
    let (files, truncated) = read_diff(worktree, &base).unwrap();
    let paths: Vec<String> = files.iter().map(|f| f.path().to_string()).collect();
    assert_eq!(paths, ["a.txt", "b.txt", "c.txt", "d.bin"]);
    assert!(!truncated);
}

fn entry(seq: usize, kind: &str, output: Option<&str>) -> ChatEntry {
    ChatEntry {
        seq,
        kind: kind.into(),
        output: output.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn the_journal_is_reread_from_the_first_pending_tool() {
    assert_eq!(tail_start(&[]), 0);
    let done = [
        entry(1, "assistant", None),
        entry(2, "tool", Some("ok")),
        entry(3, "assistant", None),
    ];
    assert_eq!(tail_start(&done), 3);
    let pending = [
        entry(1, "tool", None),
        entry(2, "assistant", None),
        entry(3, "assistant", None),
    ];
    assert_eq!(tail_start(&pending), 1);
}

#[test]
fn escape_leaves_one_step_at_a_time() {
    use PanelTab::{Detail, Journal};
    assert_eq!(leave(true, Journal, Place::Docked), Leave::Field);
    assert_eq!(leave(false, Journal, Place::Docked), Leave::Tab);
    assert_eq!(leave(false, Detail, Place::Docked), Leave::Node);
    assert_eq!(leave(false, Detail, Place::Floating), Leave::Node);
    // La fenêtre à part se ferme par sa croix.
    assert_eq!(leave(false, Detail, Place::Window), Leave::Nothing);
}

#[test]
fn the_panel_grows_with_the_text_but_not_without_end() {
    let window = size(px(1280.), px(720.));
    let usual = width(window, px(13.));
    assert!(usual <= px(330.));
    assert_eq!(width(window, px(10.)), usual);
    assert!(width(window, px(16.)) > usual);
    assert_eq!(width(window, px(40.)), usual * 1.3);
}

#[cfg(unix)]
mod window {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui::{
        AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size,
    };
    use gpui_component::Root;
    use ideuh_core::assistants::AssistantRegistry;
    use ideuh_core::core::{AppPaths, Core, ProjectEvent};
    use ideuh_core::graph_model::edit::blank_node;
    use ideuh_core::orchestrator::store::{create_graph, graph_get, test_set_node};
    use ideuh_core::orchestrator::{NodeKind, NodeState, Planned};
    use ideuh_core::platform::{Canonicalize, Slash};
    use ideuh_core::reviewer::{Finding, Review, Severity};
    use ideuh_core::scheduler::NodeAction;
    use ideuh_core::settings::{Settings, SettingsState};
    use ideuh_core::tasks::{self, Autonomy, NewTask};
    use ideuh_core::{core::executor, scheduler, tabs};

    use super::super::actions::NodeActionId;
    use super::super::fix::FindingChoice;
    use super::super::{NodePanel, PanelTab};
    use crate::app::terminals::TerminalRequest;
    use crate::app::{self, AppState, Status};
    use crate::ui;
    use crate::ui::graph::GraphView;
    use crate::ui::graph::state_tests::planned;
    use crate::ui::graph::tabs::CenterTabs;
    use crate::ui::main_window::MainWindow;
    use crate::ui::orchestrate::planner::Planner;

    /// Fait tourner gpui jusqu'à ce que `check` réponde.
    fn wait<T>(
        cx: &mut VisualTestContext,
        what: &str,
        mut check: impl FnMut(&mut VisualTestContext) -> Option<T>,
    ) -> T {
        let start = Instant::now();
        loop {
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

    /// La fenêtre du projet, et ses onglets du centre.
    fn main_window<'a>(
        cx: &'a mut TestAppContext,
        base: &Path,
        root: &Path,
    ) -> (Core, Entity<CenterTabs>, &'a mut VisualTestContext) {
        let mut settings = Settings::default();
        settings.analysis.index = false;
        settings.terminal.shell = "/bin/sh".into();
        let (core, requests) = app::core(AppPaths::under(base), SettingsState::new(settings));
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
            let slot = slot.clone();
            move |window, cx| {
                let view = cx.new(|cx| MainWindow::new(state, window, cx));
                *slot.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let main: Entity<MainWindow> = slot.borrow_mut().take().unwrap();
        let tab = tabs::open_folder(&core, Some(root)).unwrap();
        let project = wait(cx, "volets", |cx| {
            main.read_with(cx, |main, _| main.project_view(&tab))
        });
        let center = project.read_with(cx, |p, _| p.center().clone());
        (core, center, cx)
    }

    /// Un graphe seul dans sa fenêtre : ce que le panneau demande aux terminaux n'ouvre rien.
    #[gpui::test]
    fn taking_over_and_sending_a_correction(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("projet");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&root)
                .status();
            assert!(status.unwrap().success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-qm", "base", "--allow-empty"]);
        let nodes = [("agent", NodeKind::Agent), ("rev", NodeKind::Review)].map(|(id, kind)| {
            let mut task = blank_node(kind, id, id, None, "").task;
            task.goal = format!("Faire {id}");
            task
        });
        let id = create_graph(&root, "Essai", "Un objectif", &nodes)
            .unwrap()
            .graph
            .id;
        let task = NewTask {
            title: "Agent".into(),
            prompt: String::new(),
            base: None,
            model: None,
            autonomy: Autonomy::Auto,
            executor: None,
            repo: None,
            paths: vec![],
        };
        let task = tasks::create(&root, task).unwrap().task;
        let finding = |title: &str| Finding {
            severity: Severity::Major,
            file: "a.rs".into(),
            line: Some(1),
            title: title.into(),
            detail: "détail".into(),
        };
        let review = Review {
            verdict: "changes".into(),
            summary: "s".into(),
            findings: vec![finding("Panique"), finding("Faux positif")],
        };
        let blocked = NodeState::Blocked;
        test_set_node(&root, id, "agent", blocked, Some(&task.id), None).unwrap();
        test_set_node(&root, id, "rev", blocked, None, Some(&review)).unwrap();

        let paths = AppPaths::under(base.path());
        let (core, requests) = app::core(paths, SettingsState::new(Settings::default()));
        let state = cx.update(|cx| {
            gpui_component::init(cx);
            let state = AppState::start(core.clone(), requests, cx);
            ui::init(&state, cx);
            state
        });
        let tab = tabs::open_folder(&core, Some(&root)).unwrap();
        let start = Instant::now();
        let workspace = loop {
            cx.run_until_parked();
            let found = state.read_with(cx, |s, _| s.workspace(&tab).cloned());
            if let Some(found) = found
                && found.read_with(cx, |w, _| *w.status() == Status::Ready)
            {
                break found;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "projet prêt");
            std::thread::sleep(Duration::from_millis(10));
        };
        let slot = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let (slot, workspace) = (slot.clone(), workspace.clone());
            move |window, cx| {
                let handle = window.window_handle();
                let planner = cx.new(|_| Planner::new(workspace.clone(), handle));
                let view = cx.new(|cx| GraphView::new(workspace, planner, id, window, cx));
                *slot.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let graph: Entity<GraphView> = slot.borrow_mut().take().unwrap();
        let asked = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let asked = asked.clone();
            cx.subscribe(&workspace, move |_, request: &TerminalRequest, _| {
                asked.borrow_mut().push(match request {
                    TerminalRequest::Task { session, .. } => ("ouvrir", session.clone()),
                    TerminalRequest::Close { session } => ("fermer", session.clone()),
                    _ => ("autre", String::new()),
                });
            })
            .detach();
        });
        wait(cx, "graphe lu", |cx| {
            graph.read_with(cx, |v, _| v.board().map(|_| ()))
        });
        let open = |cx: &mut VisualTestContext, node: &str| {
            graph.update(cx, |view, cx| view.select(vec![node.to_string()], cx));
            wait(cx, "panneau", |cx| {
                let panel = graph.read_with(cx, |v, _| v.panel().cloned())?;
                (panel.read_with(cx, |p, _| p.node_id() == node)).then_some(panel)
            })
        };
        let taken =
            |cx: &mut VisualTestContext| graph.read_with(cx, |v, _| v.node_data("agent")?.taken);

        // Prendre la main ouvre la session de la tâche, même panneau refermé aussitôt ; la rendre la
        // ferme.
        let panel = open(cx, "agent");
        let closed = panel.downgrade();
        cx.update(|window, cx| {
            let from = window.window_handle();
            graph.update(cx, |view, cx| {
                view.take_over("agent".into(), task.id.clone(), from, cx);
                assert!(view.node_data("agent").unwrap().busy);
                view.deselect(cx);
            });
        });
        drop(panel);
        cx.run_until_parked();
        assert!(closed.upgrade().is_none());
        let session = wait(cx, "main prise", taken);
        assert_eq!(session, task.session_id);
        assert!(!graph.read_with(cx, |v, _| v.node_data("agent").unwrap().busy));
        let panel = open(cx, "agent");
        cx.update(|_, cx| panel.update(cx, |p, cx| p.give_back(session.clone(), cx)));
        cx.run_until_parked();
        assert_eq!(taken(cx), None);
        assert_eq!(
            *asked.borrow(),
            [("ouvrir", session.clone()), ("fermer", session)]
        );

        // Correction : le point 1 coché, le point 2 écarté avec sa raison.
        let panel = open(cx, "rev");
        wait(cx, "points de relecture", |cx| {
            let request = panel.read_with(cx, |p, cx| p.request(cx));
            (request.findings == [0, 1]).then_some(())
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.choose(1, FindingChoice::Dismiss, cx);
                p.choices.reasons[1]
                    .update(cx, |input, cx| input.set_value("déjà géré", window, cx));
                p.act(NodeActionId::Fix, window, cx);
            });
        });
        let stored = wait(cx, "correction", |_| {
            let (core, root) = (core.clone(), root.slash());
            let planned = executor::block_on(async move { graph_get(&core, &root, id).await });
            let graph = planned.unwrap().graph;
            let found = graph.nodes.iter().any(|n| n.id == "rev-correction-1");
            found.then_some(graph)
        });
        let fix = stored.nodes.iter().find(|n| n.id == "rev-correction-1");
        let goal = &fix.unwrap().goal;
        assert!(goal.contains("Panique") && !goal.contains("Faux positif"));
        assert_eq!(stored.dismissed.len(), 1);
        assert_eq!(stored.dismissed[0].title, "Faux positif");
        assert_eq!(stored.dismissed[0].reason, "déjà géré");

        for assistant in AssistantRegistry::shared().iter() {
            if let Some(dir) = assistant.sessions_dir(&root) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    #[gpui::test]
    fn a_selected_node_is_shown_and_decided(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("projet");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let id = planned(&root).graph.id;

        let (core, center, cx) = main_window(cx, base.path(), &root);
        let stored = || -> Planned {
            let (core, root) = (core.clone(), root.slash());
            executor::block_on(async move { graph_get(&core, &root, id).await }).unwrap()
        };
        let node = |id: &str| {
            let nodes = stored().graph.nodes;
            nodes.into_iter().find(|n| n.id == id).unwrap()
        };

        tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
        let graph = wait(cx, "graphe ouvert", |cx| {
            let view = center.read_with(cx, |c, _| c.active().cloned())?;
            view.read_with(cx, |v, _| v.board().map(|_| ()))?;
            Some(view)
        });
        let select = |cx: &mut VisualTestContext, ids: &[&str]| {
            let ids = ids.iter().map(ToString::to_string).collect();
            graph.update(cx, |view, cx| view.select(ids, cx));
        };
        let panel = |cx: &mut VisualTestContext| -> Option<Entity<NodePanel>> {
            graph.read_with(cx, |v, _| v.panel().cloned())
        };

        // Aucune décision attendue : l'en-tête n'en propose pas.
        cx.run_until_parked();
        assert!(cx.debug_bounds("decision-graphe").is_none());

        select(cx, &["a"]);
        let shown = wait(cx, "panneau", &panel);
        assert!(cx.debug_bounds("decision-noeud").is_none());
        assert_eq!(shown.read_with(cx, |p, _| p.node_id().to_string()), "a");

        // Point de pause : posé, puis montré par le graphe.
        cx.update(|window, cx| shown.update(cx, |p, cx| p.toggle_pause(window, cx)));
        wait(cx, "point de pause", |cx| {
            let seen = graph.read_with(cx, |v, _| v.node_data("a").unwrap().node.pause_after);
            (seen && node("a").pause_after).then_some(())
        });

        // Refusé ailleurs, puis ignoré depuis le panneau.
        let (other, path) = (core.clone(), root.slash());
        executor::block_on(async move {
            let action = NodeAction::Reject;
            scheduler::graph_node_action(&other, &path, id, "a".into(), action).await
        })
        .unwrap();
        wait(cx, "nœud refusé", |cx| {
            let state = graph.read_with(cx, |v, _| v.node_data("a").unwrap().node.state);
            (state == NodeState::Failed).then_some(())
        });
        cx.update(|window, cx| {
            shown.update(cx, |p, cx| p.act(NodeActionId::Skip, window, cx));
        });
        wait(cx, "nœud ignoré", |_| {
            (node("a").state == NodeState::Skipped).then_some(())
        });

        // Les autres onglets se dessinent sans rien à montrer.
        for tab in [PanelTab::Journal, PanelTab::Checks] {
            shown.update(cx, |p, cx| p.show_tab(tab, cx));
            cx.run_until_parked();
            assert_eq!(shown.read_with(cx, |p, _| p.tab()), tab);
        }

        // Plusieurs nœuds, ou aucun : pas de panneau.
        select(cx, &["a", "b"]);
        wait(cx, "panneau retiré", |cx| {
            panel(cx).is_none().then_some(())
        });

        for assistant in AssistantRegistry::shared().iter() {
            if let Some(dir) = assistant.sessions_dir(&root) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
    /// À 1280x720 : de l'en-tête à la décision, au diff et retour, puis un refus, sans la souris
    /// là où le clavier suffit.
    #[gpui::test]
    fn a_decision_is_reached_read_and_taken(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("projet");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&root)
                .status();
            assert!(status.unwrap().success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-qm", "base", "--allow-empty"]);
        let nodes = [("agent", NodeKind::Agent), ("main", NodeKind::Human)].map(|(id, kind)| {
            let mut task = blank_node(kind, id, id, None, "").task;
            task.goal = format!("Faire {id}, sans rien oublier. ").repeat(30);
            task
        });
        let id = create_graph(&root, "Essai", "Un objectif", &nodes)
            .unwrap()
            .graph
            .id;
        let task = NewTask {
            title: "Agent".into(),
            prompt: String::new(),
            base: None,
            model: None,
            autonomy: Autonomy::Auto,
            executor: None,
            repo: None,
            paths: vec![],
        };
        let task = tasks::create(&root, task).unwrap().task;
        std::fs::write(Path::new(&task.worktree).join("neuf.txt"), "un\n").unwrap();
        let blocked = NodeState::Blocked;
        test_set_node(&root, id, "agent", blocked, Some(&task.id), None).unwrap();
        test_set_node(&root, id, "main", blocked, None, None).unwrap();

        let (core, center, cx) = main_window(cx, base.path(), &root);
        cx.simulate_resize(size(px(1280.), px(720.)));
        tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
        let graph = wait(cx, "graphe ouvert", |cx| {
            let view = center.read_with(cx, |c, _| c.active().cloned())?;
            view.read_with(cx, |v, _| v.board().map(|_| ()))?;
            Some(view)
        });
        // Le panneau de ce nœud, qui a le focus.
        let panel = |cx: &mut VisualTestContext, node: &str| {
            wait(cx, node, |cx| {
                let panel = graph.read_with(cx, |v, _| v.panel().cloned())?;
                let there = panel.read_with(cx, |p, _| p.node_id() == node);
                let focused =
                    cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx));
                (there && focused).then_some(panel)
            })
        };
        let bounds = |cx: &mut VisualTestContext, name: &'static str| {
            wait(cx, name, |cx| cx.debug_bounds(name))
        };

        // Deux décisions : la liste, filtrée au clavier.
        let button = bounds(cx, "decision-graphe");
        cx.simulate_click(button.center(), Modifiers::default());
        bounds(cx, "panneau-graphe");
        cx.simulate_input("agent");
        cx.simulate_keystrokes("enter");
        let shown = panel(cx, "agent");
        assert!(cx.debug_bounds("panneau-graphe").is_none());

        // Consigne et décision tiennent à l'écran, à droite.
        let side = bounds(cx, "panneau-noeud");
        assert!(side.size.width <= px(340.) && side.right() <= px(1280.));
        for name in ["consigne-noeud", "decision-noeud"] {
            let found = bounds(cx, name);
            assert!(found.size.height > px(0.), "{name}");
            assert!(found.top() >= side.top(), "{name}");
            assert!(found.bottom() <= px(720.), "{name} : {found:?}");
        }

        // Les changements, puis Échap : même graphe, même nœud.
        let button = bounds(cx, "voir-changements");
        cx.simulate_click(button.center(), Modifiers::default());
        bounds(cx, "changements-1");
        assert!(center.read_with(cx, |c, _| c.active().is_none() && c.active_page().is_some()));
        cx.simulate_keystrokes("escape");
        assert_eq!(panel(cx, "agent"), shown);
        assert_eq!(
            center.read_with(cx, |c, _| c.active().cloned()),
            Some(graph.clone())
        );
        assert!(center.read_with(cx, |c, _| c.active_page().is_none()));

        // Échap encore : retour au canevas.
        cx.simulate_keystrokes("escape");
        wait(cx, "nœud quitté", |cx| {
            let gone = graph.read_with(cx, |v, _| v.panel().is_none());
            let focused = cx.update(|window, cx| graph.focus_handle(cx).is_focused(window));
            (gone && focused).then_some(())
        });

        // Un refus ; la validation affichée avant lui ne part plus.
        graph.update(cx, |view, cx| view.reveal("main", cx));
        let shown = panel(cx, "main");
        cx.update(|window, cx| {
            shown.update(cx, |p, cx| p.act(NodeActionId::Reject, window, cx));
        });
        let state = |cx: &mut VisualTestContext| {
            graph.read_with(cx, |v, _| {
                let data = v.node_data("main").unwrap();
                (!data.busy).then_some(data.node.state)
            })
        };
        wait(cx, "nœud refusé", |cx| {
            (state(cx) == Some(NodeState::Failed)).then_some(())
        });
        cx.update(|window, cx| {
            shown.update(cx, |p, cx| p.act(NodeActionId::Done, window, cx));
        });
        assert_eq!(state(cx), Some(NodeState::Failed));

        for assistant in AssistantRegistry::shared().iter() {
            if let Some(dir) = assistant.sessions_dir(&root) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

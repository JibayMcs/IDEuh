//! La disposition de bout en bout, dans une fenêtre sans affichage : le dock la suit, le fichier la
//! retient, un autre projet la retrouve, et la palette la commande.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::dock::{DockPlacement, InsertTarget, PaneRef};
use ideuh_core::core::AppPaths;
use ideuh_core::platform::Canonicalize;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{layout as layout_file, tabs};

use super::arrangement::Arrangement;
use super::*;
use crate::app::commands::{COMMANDS, Category, OpenFile};
use crate::app::{self, AppState, Status};
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::style::Frame;

#[test]
fn unknown_holders_are_not_shown() {
    let holder = |pid, app: &str| Holder {
        pid,
        app: app.into(),
    };
    assert_eq!(who(&holder(7, "IDEuh")), " (IDEuh, PID 7)");
    assert_eq!(who(&holder(7, "")), " (PID 7)");
    assert_eq!(who(&holder(0, "")), "");
}

pub(in crate::ui) fn wait<T>(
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

pub(in crate::ui) struct Bench {
    pub state: Entity<AppState>,
    pub main: Entity<MainWindow>,
}

/// Fenêtre dont tous les fichiers sont sous `base`.
fn window<'a>(base: &Path, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    window_with(base, Settings::default(), cx)
}

pub(in crate::ui) fn window_with<'a>(
    base: &Path,
    mut settings: Settings,
    cx: &'a mut TestAppContext,
) -> (Bench, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    settings.analysis.index = false;
    if cfg!(unix) {
        settings.terminal.shell = "/bin/sh".into();
    }
    let (core, requests) = app::core(AppPaths::under(base), SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core, requests, cx);
        state.update(cx, |state, _| {
            state.set_settings_file(base.join("settings.toml"));
            state.set_layout_file(base.join(layout_file::FILE));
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
    let main = slot.borrow_mut().take().unwrap();
    (Bench { state, main }, cx)
}

impl Bench {
    /// Ouvre un projet vide et rend sa vue.
    pub fn open(&self, root: &Path, cx: &mut VisualTestContext) -> Entity<WorkspaceView> {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        let root = root.canonical().unwrap();
        let core = self.state.read_with(cx, |state, _| state.core().clone());
        let id = tabs::open_folder(&core, Some(&root)).unwrap();
        wait(cx, "projet ouvert", |cx| {
            let workspace = self.state.read_with(cx, |s, _| s.workspace(&id).cloned())?;
            let ready = workspace.read_with(cx, |w, _| *w.status() == Status::Ready);
            ready.then_some(())?;
            self.main.read_with(cx, |main, _| main.project_view(&id))
        })
    }
}

pub(super) fn arrangement(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Arrangement {
    view.read_with(cx, |view, cx| view.layout().read(cx).arrangement().clone())
}

fn edit(
    view: &Entity<WorkspaceView>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut Layout, &mut Window, &mut Context<Layout>),
) {
    let layout = view.read_with(cx, |view, _| view.layout().clone());
    cx.update(|window, cx| layout.update(cx, |layout, cx| change(layout, window, cx)));
    cx.run_until_parked();
}

fn is_open(view: &Entity<WorkspaceView>, at: DockPlacement, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| view.dock().read(cx).is_dock_open(at))
}

/// La disposition d'une fenêtre de cette taille, sans rien d'enregistré.
fn first_opening(cx: &mut VisualTestContext) -> Arrangement {
    let size = cx.update(|window, _| window.viewport_size());
    Arrangement::first(Frame::of(size))
}

/// Clic au milieu de l'élément que ce sélecteur nomme.
fn click(selector: &'static str, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn first_opening_unfolds_conversations_only_until_the_user_chooses(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let found = |view: &Entity<WorkspaceView>, cx: &mut VisualTestContext| {
        edit(view, cx, |layout, window, cx| {
            layout.found_sessions(window, cx)
        });
    };
    let first = bench.open(&base.path().join("un"), cx);
    found(&first, cx);
    assert!(arrangement(&first, cx).is_shown(View::Claude));
    assert!(is_open(&first, DockPlacement::Right, cx));
    // Ce n'est pas un choix de l'utilisateur : le projet suivant repart de zéro.
    let second = bench.open(&base.path().join("deux"), cx);
    assert_eq!(arrangement(&second, cx), first_opening(cx));

    // Un choix fait à la main n'est plus remis en cause.
    edit(&second, cx, |layout, window, cx| {
        layout.show(View::Tasks, window, cx)
    });
    found(&second, cx);
    assert!(!arrangement(&second, cx).is_shown(View::Claude));
    let third = bench.open(&base.path().join("trois"), cx);
    found(&third, cx);
    assert_eq!(arrangement(&third, cx), arrangement(&second, cx));
}

#[gpui::test]
fn the_activity_bar_reaches_every_view_in_one_click(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    for (button, shown) in [
        ("activite-search.files", View::Search),
        ("activite-view.changes", View::Changes),
        ("activite-view.history", View::History),
        ("activite-view.tasks", View::Tasks),
        ("activite-view.files", View::Files),
        ("activite-view.claude", View::Claude),
    ] {
        click(button, cx);
        assert!(arrangement(&view, cx).is_shown(shown), "{shown:?}");
    }
    // Déjà à l'écran : sa zone se replie, sans rien masquer.
    click("activite-view.files", cx);
    let folded = arrangement(&view, cx);
    assert!(!folded.left.open && !folded.is_hidden(View::Files));

    // Une vue du bas glissée sur un côté n'y a pas d'onglet : elle a son bouton.
    assert!(cx.debug_bounds("activite-view.terminal").is_none());
    edit(&view, cx, |layout, window, cx| {
        layout.move_to(View::Terminal, DockPlacement::Left, window, cx)
    });
    click("activite-view.terminal", cx);
    assert!(arrangement(&view, cx).is_shown(View::Terminal));
}

#[gpui::test]
fn one_left_view_and_one_active_icon_at_a_time(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let icons = [
        (
            View::Files,
            "activite-view.files",
            "activite-active-view.files",
        ),
        (
            View::Search,
            "activite-search.files",
            "activite-active-search.files",
        ),
        (
            View::Changes,
            "activite-view.changes",
            "activite-active-view.changes",
        ),
        (
            View::History,
            "activite-view.history",
            "activite-active-view.history",
        ),
        (
            View::Tasks,
            "activite-view.tasks",
            "activite-active-view.tasks",
        ),
    ];
    let active = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut found = Vec::new();
        for (view, _, mark) in icons {
            if cx.debug_bounds(mark).is_some() {
                found.push(view);
            }
        }
        found
    };
    let shown = |cx: &mut VisualTestContext| {
        let arrangement = arrangement(&view, cx);
        let left = arrangement.views(DockPlacement::Left).into_iter();
        left.filter(|view| arrangement.is_shown(*view))
            .collect::<Vec<_>>()
    };
    let center = |cx: &mut VisualTestContext| cx.debug_bounds("centre-agrandir").unwrap().right();
    assert_eq!(active(cx), [View::Files]);
    let edge = center(cx);
    for (wanted, button, _) in icons.into_iter().rev() {
        click(button, cx);
        assert_eq!(active(cx), [wanted]);
        assert_eq!(shown(cx), [wanted]);
        // Aucune colonne ne s'ajoute à côté du volet.
        assert_eq!(center(cx), edge);
    }
    // Par le raccourci aussi, deux fois de suite.
    for _ in 0..2 {
        cx.simulate_keystrokes("ctrl-shift-f");
        assert_eq!(active(cx), [View::Search]);
        assert_eq!(shown(cx), [View::Search]);
    }
    // Un second clic replie le volet, comme pour les autres vues.
    click("activite-search.files", cx);
    assert!(active(cx).is_empty() && !arrangement(&view, cx).left.open);
}

/// Glisser la vue affichée ailleurs en découvre une autre, que personne n'a demandée.
#[gpui::test]
fn dragging_a_view_away_does_not_choose_its_neighbour(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let (dock, layout) = view.read_with(cx, |v, _| (v.dock().clone(), v.layout().clone()));
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Changes, window, cx)
    });
    let chosen = Rc::new(RefCell::new(Vec::new()));
    let _events = cx.update(|_, cx| {
        let chosen = chosen.clone();
        cx.subscribe(&layout, move |_, event: &layout::Chosen, _| {
            chosen.borrow_mut().push(event.0)
        })
    });
    let panel = |view: &Entity<WorkspaceView>, cx: &App| view.read(cx).changes().entity_id().into();
    let first_group = |placement, cx: &App| {
        let dock = dock.read(cx);
        let tree = dock.layout(placement).unwrap();
        let mut nodes = tree.node_ids().into_iter();
        nodes.find(|node| matches!(tree.find_node(*node).unwrap().kind(), PaneRef::Tabs { .. }))
    };
    cx.update(|window, cx| {
        let target = InsertTarget::Tabs {
            node: first_group(DockPlacement::Bottom, cx).unwrap(),
            ix: None,
            activate: true,
        };
        let moved = panel(&view, cx);
        dock.update(cx, |dock, cx| dock.move_panel(moved, target, window, cx));
    });
    cx.run_until_parked();
    let after = arrangement(&view, cx);
    assert_eq!(after.place(View::Changes), Some(DockPlacement::Bottom));
    assert!(after.is_shown(View::History), "le voisin prend la place");
    assert!(chosen.borrow().is_empty(), "{:?}", chosen.borrow());

    // Un onglet choisi dans son groupe, lui, est bien demandé.
    cx.update(|window, cx| {
        let tasks = view.read(cx).tasks().entity_id().into();
        dock.update(cx, |dock, cx| dock.select_panel(tasks, window, cx));
    });
    cx.run_until_parked();
    assert_eq!(*chosen.borrow(), [View::Tasks]);
}

#[gpui::test]
fn the_center_always_shows_a_real_destination(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let root = base.path().join("projet");
    let view = bench.open(&root, cx);
    let file = root.canonical().unwrap().join("a.txt");
    let (center, editor) = view.read_with(cx, |v, _| (v.center().clone(), v.editor().clone()));
    let graph = |cx: &mut VisualTestContext| {
        center.read_with(cx, |center, cx| center.active().map(|g| g.read(cx).id()))
    };
    let open_file = |cx: &mut VisualTestContext| {
        editor.update_in(cx, |e, window, cx| e.request_open(file.clone(), window, cx));
        cx.run_until_parked();
    };

    center.update_in(cx, |c, window, cx| c.open(7, window, cx));
    cx.run_until_parked();
    assert_eq!(graph(cx), Some(7));
    open_file(cx);
    assert_eq!(graph(cx), None, "le fichier demandé est montré");
    // Le dernier fichier se ferme : le graphe encore ouvert prend la place, pas un éditeur vide.
    editor.update_in(cx, |e, window, cx| e.close_all(window, cx));
    cx.run_until_parked();
    assert_eq!(graph(cx), Some(7));

    // Le graphe affiché se ferme : le fichier revient. Un fichier fermé derrière un graphe, non.
    open_file(cx);
    center.update_in(cx, |c, window, cx| c.open(7, window, cx));
    center.update_in(cx, |c, window, cx| c.open(8, window, cx));
    editor.update_in(cx, |e, window, cx| e.close_all(window, cx));
    cx.run_until_parked();
    assert_eq!(graph(cx), Some(8));
    // Le premier graphe se ferme : son voisin, plutôt que l'éditeur vide.
    center.update_in(cx, |c, window, cx| c.open(7, window, cx));
    center.update_in(cx, |c, window, cx| c.close_graph(7, window, cx));
    cx.run_until_parked();
    assert_eq!(graph(cx), Some(8));
}

#[gpui::test]
fn dialogs_give_the_focus_back(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let focus = view.read_with(cx, |view, cx| {
        gpui::Focusable::focus_handle(view.conversations().read(cx), cx)
    });
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Claude, window, cx)
    });
    cx.update(|window, cx| focus.focus(window, cx));
    let focused = |cx: &mut VisualTestContext| cx.update(|window, _| focus.is_focused(window));
    let run = |id: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| ui::commands::run(id, window, cx));
        cx.run_until_parked();
    };
    let tools = bench.main.read_with(cx, |main, _| main.tools());

    // La palette, l'aide, puis les réglages.
    run("palette", cx);
    assert!(tools.read_with(cx, |tools, _| tools.picker().is_some()));
    assert!(!focused(cx));
    cx.simulate_keystrokes("escape");
    assert!(focused(cx), "palette");

    run("app.help", cx);
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert!(focused(cx), "aide");

    run("app.preferences", cx);
    assert!(!focused(cx));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(focused(cx), "réglages");
}

#[gpui::test]
fn layout_is_kept_across_projects_and_reset(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join(layout_file::FILE);
    let (bench, cx) = window(base.path(), cx);
    let first = bench.open(&base.path().join("un"), cx);
    assert_eq!(arrangement(&first, cx), first_opening(cx));
    assert!(!is_open(&first, DockPlacement::Bottom, cx));
    assert!(!is_open(&first, DockPlacement::Right, cx));

    edit(&first, cx, |layout, window, cx| {
        layout.hide(View::Changes, window, cx);
        layout.show(View::Tasks, window, cx);
        layout.toggle_zone(DockPlacement::Right, window, cx);
    });
    // Une bordure glissée : le dock change, la disposition le suit.
    let dock = first.read_with(cx, |view, _| view.dock().clone());
    cx.update(|window, cx| {
        dock.update(cx, |dock, cx| {
            dock.set_dock_size(DockPlacement::Left, gpui::px(311.), window, cx)
        })
    });
    cx.run_until_parked();
    let wanted = arrangement(&first, cx);
    assert!(wanted.is_hidden(View::Changes) && wanted.is_shown(View::Tasks));
    assert_eq!((wanted.left.size, wanted.bottom.open), (311., false));
    assert!(is_open(&first, DockPlacement::Right, cx));

    // Relu du fichier, comme au démarrage suivant.
    wait(cx, "disposition enregistrée", |_| {
        let saved = layout_file::load(&file).ok()??;
        (Arrangement::from_file(Some(&saved)).as_ref() == Some(&wanted)).then_some(())
    });
    bench
        .state
        .update(cx, |state, _| state.set_layout_file(file.clone()));
    let second = bench.open(&base.path().join("deux"), cx);
    assert_eq!(arrangement(&second, cx), wanted);
    assert!(!is_open(&second, DockPlacement::Bottom, cx));
    assert!(is_open(&second, DockPlacement::Right, cx));
    let size = second.read_with(cx, |view, cx| {
        view.dock().read(cx).dock_size(DockPlacement::Left)
    });
    assert_eq!(size, Some(gpui::px(311.)));

    edit(&second, cx, |layout, window, cx| layout.reset(window, cx));
    // Comme à la première ouverture dans cette fenêtre, et non la disposition d'un écran large.
    assert_eq!(arrangement(&second, cx), first_opening(cx));
    assert!(!is_open(&second, DockPlacement::Bottom, cx));
    // Les conversations du projet restent à l'écran, comme à son ouverture.
    edit(&second, cx, |layout, window, cx| {
        layout.found_sessions(window, cx);
        layout.reset(window, cx)
    });
    assert!(arrangement(&second, cx).is_shown(View::Claude));
}

/// Le dernier fichier peut se fermer tout seul, supprimé du disque : ce qu'on tape ailleurs y reste.
#[gpui::test]
fn a_file_closing_by_itself_leaves_the_focus_alone(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    // Un vrai graphe : le focus ne tient que sur un canevas dessiné.
    let id = ui::graph::state_tests::planned(&root).graph.id;
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&root, cx);
    let file = root.canonical().unwrap().join("a.txt");
    let (center, editor) = view.read_with(cx, |v, _| (v.center().clone(), v.editor().clone()));
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Claude, window, cx)
    });
    let elsewhere = view.read_with(cx, |view, cx| {
        gpui::Focusable::focus_handle(view.conversations().read(cx), cx)
    });
    for inside in [false, true] {
        center.update_in(cx, |c, window, cx| c.open(id, window, cx));
        let read = center.read_with(cx, |center, _| center.active().cloned().unwrap());
        wait(cx, "graphe lu", |cx| {
            read.read_with(cx, |graph, _| graph.board().map(|_| ()))
        });
        editor.update_in(cx, |e, window, cx| e.request_open(file.clone(), window, cx));
        wait(cx, "fichier ouvert", |cx| {
            editor.read_with(cx, |e, _| e.has_files()).then_some(())
        });
        cx.update(|window, cx| match inside {
            true => gpui::Focusable::focus_handle(editor.read(cx), cx).focus(window, cx),
            false => elsewhere.focus(window, cx),
        });
        cx.run_until_parked();
        editor.update_in(cx, |e, window, cx| e.close_all(window, cx));
        cx.run_until_parked();
        let graph = center.read_with(cx, |center, _| center.active().cloned());
        let graph = graph.expect("le graphe prend la place");
        let (kept, moved) = cx.update(|window, cx| {
            let graph = gpui::Focusable::focus_handle(graph.read(cx), cx);
            (elsewhere.is_focused(window), graph.is_focused(window))
        });
        assert_eq!((kept, moved), (!inside, inside));
    }
}

#[gpui::test]
fn the_last_graph_looked_at_takes_the_place_of_the_editor(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let root = base.path().join("projet");
    let view = bench.open(&root, cx);
    let file = root.canonical().unwrap().join("a.txt");
    let (center, editor) = view.read_with(cx, |v, _| (v.center().clone(), v.editor().clone()));
    // Le dernier consulté n'est ni le premier ni le dernier de la barre.
    for id in [7, 8, 9, 8] {
        center.update_in(cx, |c, window, cx| c.open(id, window, cx));
    }
    editor.update_in(cx, |e, window, cx| e.request_open(file, window, cx));
    wait(cx, "fichier ouvert", |cx| {
        editor.read_with(cx, |e, _| e.has_files()).then_some(())
    });
    editor.update_in(cx, |e, window, cx| e.close_all(window, cx));
    cx.run_until_parked();
    let graph = center.read_with(cx, |c, cx| c.active().map(|g| g.read(cx).id()));
    assert_eq!(graph, Some(8));
}

#[gpui::test]
fn folding_a_zoomed_zone_lifts_its_zoom(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let dock = view.read_with(cx, |view, _| view.dock().clone());
    let zoomed = |cx: &mut VisualTestContext| dock.read_with(cx, |dock, _| dock.is_zoomed());
    let zoom_bottom = |cx: &mut VisualTestContext| {
        edit(&view, cx, |layout, window, cx| {
            layout.show(View::Terminal, window, cx)
        });
        cx.update(|window, cx| {
            dock.update(cx, |dock, cx| {
                let bottom = dock.layout(DockPlacement::Bottom).unwrap();
                for node in bottom.node_ids() {
                    dock.set_zoomed_in(node, window, cx);
                }
            })
        });
        cx.run_until_parked();
        assert!(zoomed(cx));
    };
    let drawn = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("replier-layout.bottom").is_some()
    };
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Terminal, window, cx)
    });
    assert!(drawn(cx));
    // Agrandie, la vue n'a que le bouton qui la remet à sa place.
    zoom_bottom(cx);
    assert!(!drawn(cx));
    // La commande reste possible au clavier : la zone se replie, et le projet revient.
    cx.update(|window, cx| ui::commands::run("layout.bottom", window, cx));
    cx.run_until_parked();
    assert!(!zoomed(cx));
    assert!(!is_open(&view, DockPlacement::Bottom, cx));
    // Une autre zone, cachée par le zoom, est montrée et non repliée.
    zoom_bottom(cx);
    cx.update(|window, cx| ui::commands::run("layout.left", window, cx));
    cx.run_until_parked();
    assert!(!zoomed(cx) && is_open(&view, DockPlacement::Left, cx));
}

#[gpui::test]
fn the_center_fills_the_project_and_comes_back(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let dock = view.read_with(cx, |view, _| view.dock().clone());
    let zoomed = |cx: &mut VisualTestContext| dock.read_with(cx, |dock, _| dock.is_zoomed());
    let run = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| ui::commands::run("layout.zoomCenter", window, cx));
        cx.run_until_parked();
    };
    for wanted in [true, false] {
        click("centre-agrandir", cx);
        assert_eq!(zoomed(cx), wanted, "bouton");
    }
    for wanted in [true, false] {
        run(cx);
        assert_eq!(zoomed(cx), wanted, "commande");
    }
    // Masqué, l'éditeur revient d'abord.
    edit(&view, cx, |layout, window, cx| {
        layout.toggle_hidden(View::Editor, window, cx)
    });
    run(cx);
    assert!(zoomed(cx) && arrangement(&view, cx).is_shown(View::Editor));
}

/// Frappe complète : un onglet répond au relâchement de la touche.
fn press_enter(cx: &mut VisualTestContext) {
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
}

#[gpui::test]
fn tabs_answer_to_the_keyboard(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let views = ["un", "deux", "trois"].map(|name| bench.open(&base.path().join(name), cx));
    let active = |cx: &mut VisualTestContext| {
        bench.state.read_with(cx, |state, _| {
            let tabs = state.tabs();
            tabs.tabs.iter().position(|tab| tab.label == tabs.active)
        })
    };
    let count = bench.state.read_with(cx, |s, _| s.tabs().tabs.len());
    let last = count - 1;
    assert_eq!(active(cx), Some(last));
    let reaches = |wanted: usize, cx: &mut VisualTestContext| {
        wait(cx, "projet activé", |cx| {
            (active(cx) == Some(wanted)).then_some(())
        });
    };
    for (command, wanted) in [("tab.next", 0), ("tab.previous", last)] {
        cx.update(|window, cx| ui::commands::run(command, window, cx));
        reaches(wanted, cx);
    }
    // Une flèche déplace le focus, Entrée active.
    click("onglet-projet-0", cx);
    reaches(0, cx);
    cx.simulate_keystrokes("right");
    press_enter(cx);
    reaches(1, cx);

    // Volet du bas : même usage.
    let view = &views[1];
    click("onglet-du-bas-0", cx);
    assert!(is_open(view, DockPlacement::Bottom, cx));
    let bottom = [View::Terminal, View::Problems, View::Debug];
    let seen = |cx: &mut VisualTestContext| {
        let shown = arrangement(view, cx);
        bottom.map(|view| shown.is_shown(view))
    };
    let before = seen(cx);
    // Un clic donne le focus au contenu. Relâché ailleurs, il le laisse à l'onglet.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tab = cx.debug_bounds("onglet-du-bas-0").unwrap().center();
    let (left, none) = (gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(tab, left, none);
    cx.simulate_mouse_up(gpui::point(tab.x, gpui::px(1.)), left, none);
    cx.simulate_keystrokes("right");
    press_enter(cx);
    cx.run_until_parked();
    let after = seen(cx);
    assert!(after.contains(&true));
    assert_ne!(before, after);
}

/// Un clic sur un onglet du bas mène à sa vue, même s'il est déjà actif : la frappe y va.
#[gpui::test]
fn a_bottom_tab_gives_the_focus_to_its_view(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let terminals = view.read_with(cx, |view, _| view.terminals().clone());
    let in_terminal = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            gpui::Focusable::focus_handle(terminals.read(cx), cx).contains_focused(window, cx)
        })
    };
    // Repliée, déjà actif, puis au retour d'un autre onglet, lui aussi cliqué deux fois.
    click("onglet-du-bas-0", cx);
    assert!(arrangement(&view, cx).is_shown(View::Terminal));
    assert!(in_terminal(cx), "zone dépliée");
    click("onglet-du-bas-0", cx);
    assert!(in_terminal(cx), "onglet déjà actif");
    let tab_focus = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
    click("onglet-du-bas-1", cx);
    assert!(!in_terminal(cx));
    let problems = tab_focus(cx);
    click("onglet-du-bas-1", cx);
    assert_eq!(tab_focus(cx), problems);
    click("onglet-du-bas-0", cx);
    assert!(in_terminal(cx), "autre onglet");
}

/// Dans une petite fenêtre, les barres du bas suivent la disposition compacte.
#[gpui::test]
fn bars_follow_the_size_of_the_window(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    bench.open(&base.path().join("projet"), cx);
    let mut heights = Vec::new();
    for (width, height) in [(1920., 1080.), (1000., 640.)] {
        let size = gpui::size(gpui::px(width), gpui::px(height));
        cx.simulate_resize(size);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bar = cx.debug_bounds("onglets-du-bas").expect("onglets du bas");
        let frame = Frame::of(size);
        assert_eq!(bar.size.height, frame.bottom);
        // Juste au-dessus de la barre d'état, sans vide ni recouvrement.
        assert_eq!(bar.bottom(), size.height - frame.status);
        heights.push(bar.size.height);
    }
    assert_ne!(heights[0], heights[1]);
}

#[gpui::test]
fn showing_a_panel_lifts_the_zoom_of_another(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let dock = view.read_with(cx, |view, _| view.dock().clone());
    let zoomed = |cx: &mut VisualTestContext| dock.read_with(cx, |dock, _| dock.is_zoomed());
    let zoom_center = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            dock.update(cx, |dock, cx| {
                let center = dock.layout(DockPlacement::Center).unwrap();
                for node in center.node_ids() {
                    // Seul un groupe d'onglets accepte.
                    dock.set_zoomed_in(node, window, cx);
                    if dock.is_zoomed() {
                        break;
                    }
                }
            })
        });
        cx.run_until_parked();
    };
    zoom_center(cx);
    assert!(zoomed(cx));
    // Dans le groupe zoomé : rien à lever.
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Editor, window, cx)
    });
    assert!(zoomed(cx));
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Files, window, cx)
    });
    assert!(!zoomed(cx));
    // La bascule d'un panneau masqué par le zoom le montre, sans le replier.
    zoom_center(cx);
    edit(&view, cx, |layout, window, cx| {
        layout.toggle(View::Files, window, cx)
    });
    assert!(!zoomed(cx));
    assert!(arrangement(&view, cx).is_shown(View::Files));
}

#[gpui::test]
fn hidden_editor_leaves_its_place_until_a_file_is_opened(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let root = base.path().join("projet");
    let view = bench.open(&root, cx);
    edit(&view, cx, |layout, window, cx| {
        layout.show(View::Claude, window, cx);
        layout.toggle_hidden(View::Editor, window, cx)
    });
    // Le panneau de droite est au centre ; sa zone reste ouverte pour la disposition.
    let has_right = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.dock().read(cx).has_dock(DockPlacement::Right)
        })
    };
    assert!(!has_right(cx));
    assert!(arrangement(&view, cx).is_shown(View::Claude));
    // Replié à son tour, il laisse la place à la zone de gauche.
    edit(&view, cx, |layout, window, cx| {
        layout.toggle(View::Claude, window, cx)
    });
    assert!(has_right(cx) && !is_open(&view, DockPlacement::Right, cx));
    let left = view.read_with(cx, |view, cx| {
        view.dock().read(cx).has_dock(DockPlacement::Left)
    });
    assert!(!left);
    assert!(arrangement(&view, cx).is_shown(View::Files));

    let workspace = view.read_with(cx, |view, _| view.workspace().clone());
    let file = OpenFile {
        path: root.canonical().unwrap().join("a.txt"),
        position: None,
    };
    cx.update(|_, cx| ui::palette::tools::open_file(&workspace, file, cx));
    cx.run_until_parked();
    let shown = arrangement(&view, cx);
    assert!(shown.is_shown(View::Editor) && shown.is_shown(View::Files));
    assert!(!shown.right.open);
    assert_eq!(
        (shown.left.size, shown.right.size),
        {
            let first = first_opening(cx);
            (first.left.size, first.right.size)
        },
        "les zones retrouvent leur taille"
    );
    let recent = view.read_with(cx, |view, cx| {
        let root = view.workspace().read(cx).root().unwrap().to_path_buf();
        view.recents().read(cx).relative(&root)
    });
    assert_eq!(recent, ["a.txt"]);
}

#[gpui::test]
fn palette_offers_what_can_be_done_and_remembers_it(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    let tools = bench.main.read_with(cx, |main, _| main.tools());
    cx.run_until_parked();

    // Toute commande de panneau, de Git ou d'analyse a un écouteur.
    for command in COMMANDS {
        let known = matches!(
            command.category,
            Category::Git | Category::Analysis | Category::View
        );
        // Écoutées sur un fichier Markdown seulement.
        if known && !command.id.starts_with("markdown.") {
            let action = command.action();
            let heard = cx.update(|window, cx| window.is_action_available(action.as_ref(), cx));
            assert!(heard, "{} sans effet", command.id);
        }
    }

    let labels = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("ctrl-shift-p");
        let picker = tools.read_with(cx, |tools, _| tools.picker()).unwrap();
        picker.read_with(cx, |picker, _| picker.labels())
    };
    let offered = labels(cx);
    let has = |labels: &[String], id: &str| labels.iter().any(|label| label == id);
    for id in [
        "view.changes",
        "view.files.hide",
        "layout.reset",
        "web.open",
        "claude.bypass",
    ] {
        assert!(has(&offered, id), "{id} : {offered:?}");
    }
    // Pas de dépôt, le thème courant, aucun fichier ouvert : rien à proposer.
    for id in [
        "git.commit",
        "git.abort",
        "theme.dark",
        "tab.closeAll",
        "analysis.sleepAll",
    ] {
        assert!(!has(&offered, id), "{id}");
    }

    let title = ui::i18n::t_with(
        "palette.cmd.hideView",
        &[("view", &ui::i18n::t("common.views.history"))],
    );
    cx.simulate_input(&title);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(arrangement(&view, cx).is_hidden(View::History));

    let core = bench.state.read_with(cx, |state, _| state.core().clone());
    wait(cx, "commande retenue", |_| {
        let recent = ideuh_core::local_store::recent_commands(&core).ok()?;
        (recent == ["view.history.hide"]).then_some(())
    });
    // Masqué, il ne se masque plus.
    assert!(!has(&labels(cx), "view.history.hide"));

    // Une adresse refusée laisse la boîte ouverte.
    cx.simulate_input(&ui::i18n::t("native.web.open"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let asked =
        |cx: &mut VisualTestContext| cx.update(gpui_component::WindowExt::has_active_dialog);
    assert!(asked(cx));
    cx.simulate_input("javascript:alert(1)");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(asked(cx));
}

/// La commande arrive pendant que la fenêtre traite l'action : le réglage doit changer quand même.
#[gpui::test]
fn the_theme_button_changes_the_setting(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (_bench, cx) = window(base.path(), cx);
    let file = base.path().join("settings.toml");
    let dark = cx.update(|_, cx| gpui_component::ActiveTheme::theme(cx).is_dark());
    cx.update(|window, cx| ui::commands::run("theme.toggle", window, cx));
    let expected = if dark {
        "theme = \"light\""
    } else {
        "theme = \"dark\""
    };
    wait(cx, "thème", |_| {
        std::fs::read_to_string(&file)
            .ok()?
            .contains(expected)
            .then_some(())
    });
}

/// Un projet restauré n'est ouvert qu'à son premier affichage : sa décision se signale avant.
#[gpui::test]
fn a_restored_project_tells_its_pending_decision(cx: &mut TestAppContext) {
    use ideuh_core::graph_model::edit::blank_node;
    use ideuh_core::graph_model::tab_status::GraphTabState;
    use ideuh_core::orchestrator::store::{create_graph, test_set_node};
    use ideuh_core::orchestrator::{NodeKind, NodeState};
    use ideuh_core::platform::Slash;
    use ideuh_core::tasks::{self, Autonomy, NewTask};

    let base = tempfile::tempdir().unwrap();
    let roots = ["affiche", "restaure"].map(|name| {
        let root = base.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        root.canonical().unwrap()
    });
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&roots[1])
            .status();
        assert!(status.unwrap().success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["commit", "-qm", "base", "--allow-empty"]);
    let mut node = blank_node(NodeKind::Agent, "agent", "agent", None, "").task;
    node.goal = "Faire".into();
    let graph = create_graph(&roots[1], "Essai", "", &[node])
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
    let task = tasks::create(&roots[1], task).unwrap().task;
    let blocked = NodeState::Blocked;
    test_set_node(&roots[1], graph, "agent", blocked, Some(&task.id), None).unwrap();

    let (bench, cx) = window(base.path(), cx);
    let core = bench.state.read_with(cx, |state, _| state.core().clone());
    let saved = core.paths.config_dir().unwrap().join("tabs.json");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    let names = roots.each_ref().map(|root| format!("{:?}", root.slash()));
    let content = format!(r#"{{"roots":[{}],"active":0}}"#, names.join(","));
    std::fs::write(&saved, content).unwrap();
    tabs::restore(&core).unwrap();
    let id = wait(cx, "onglets restaurés", |cx| {
        bench.state.read_with(cx, |state, _| {
            let tabs = &state.tabs().tabs;
            let tab = tabs.iter().find(|t| t.root == Some(roots[1].slash()))?;
            Some(tab.label.clone())
        })
    });
    wait(cx, "décision signalée", |cx| {
        let signal = bench.main.read_with(cx, |main, _| main.signal(&id));
        (signal == Some(GraphTabState::Decision)).then_some(())
    });
    let opened = bench
        .main
        .read_with(cx, |main, _| main.project_view(&id).is_some());
    assert!(!opened, "le projet n'a pas été ouvert pour autant");
}

/// Le terminal est souvent seul en bas : le glisser vide la zone, qui disparaît, et le menu l'y
/// ramène.
#[gpui::test]
fn the_only_view_of_a_zone_can_be_dragged_away_and_sent_back(cx: &mut TestAppContext) {
    const BOTTOM: DockPlacement = DockPlacement::Bottom;
    const RIGHT: DockPlacement = DockPlacement::Right;
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = window(base.path(), cx);
    let view = bench.open(&base.path().join("projet"), cx);
    edit(&view, cx, |layout, window, cx| {
        layout.hide(View::Problems, window, cx);
        layout.hide(View::Debug, window, cx);
        layout.show(View::Terminal, window, cx);
        layout.show(View::Claude, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(arrangement(&view, cx).views(BOTTOM), [View::Terminal]);

    let center = |name: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} n'est pas à l'écran"))
            .center()
    };
    let (from, to) = (center("onglet-du-bas-0", cx), center("titre-de-vue", cx));
    // Le premier titre est celui de gauche ou de droite : l'un comme l'autre reçoit la vue.
    let none = Modifiers::default();
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
    let near = from + gpui::point(gpui::px(12.), gpui::px(0.));
    cx.simulate_mouse_move(near, gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    let moved = arrangement(&view, cx);
    assert!(moved.views(BOTTOM).is_empty(), "{moved:?}");
    assert!(moved.is_shown(View::Terminal), "{moved:?}");
    assert!(cx.debug_bounds("onglets-du-bas").is_none(), "zone vide");

    edit(&view, cx, |layout, window, cx| {
        layout.send_to(View::Terminal, RIGHT, window, cx)
    });
    cx.run_until_parked();
    let right = arrangement(&view, cx);
    assert_eq!(right.views(RIGHT), [View::Claude, View::Terminal]);
    assert!(right.is_shown(View::Terminal));
    // Deux vues dans la colonne : un onglet chacune.
    let tab = center("onglet-de-cote-0", cx);
    cx.simulate_click(tab, none);
    cx.run_until_parked();
    assert!(arrangement(&view, cx).is_shown(View::Claude));

    edit(&view, cx, |layout, window, cx| {
        layout.send_to(View::Terminal, BOTTOM, window, cx)
    });
    cx.run_until_parked();
    let back = arrangement(&view, cx);
    assert!(back.is_shown(View::Terminal) && back.views(RIGHT) == [View::Claude]);
    assert!(cx.debug_bounds("onglet-du-bas-0").is_some());
}

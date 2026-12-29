//! La disposition de bout en bout, dans une fenêtre sans affichage : le dock la suit, le fichier la
//! retient, un autre projet la retrouve, et la palette la commande.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::dock::DockPlacement;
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

struct Bench {
    state: Entity<AppState>,
    main: Entity<MainWindow>,
}

/// Fenêtre dont tous les fichiers sont sous `base`.
fn window<'a>(base: &Path, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let mut settings = Settings::default();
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
    fn open(&self, root: &Path, cx: &mut VisualTestContext) -> Entity<WorkspaceView> {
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

fn arrangement(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Arrangement {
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

#[gpui::test]
fn layout_is_kept_across_projects_and_reset(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join(layout_file::FILE);
    let (bench, cx) = window(base.path(), cx);
    let first = bench.open(&base.path().join("un"), cx);
    assert_eq!(arrangement(&first, cx), Arrangement::default());

    edit(&first, cx, |layout, window, cx| {
        layout.hide(View::Changes, window, cx);
        layout.show(View::Tasks, window, cx);
        layout.toggle_zone(DockPlacement::Bottom, window, cx);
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
    assert!(!is_open(&first, DockPlacement::Bottom, cx));

    // Relu du fichier, comme au démarrage suivant.
    wait(cx, "disposition enregistrée", |_| {
        let saved = layout_file::load(&file).ok()??;
        (Arrangement::from_file(Some(&saved)) == wanted).then_some(())
    });
    bench
        .state
        .update(cx, |state, _| state.set_layout_file(file.clone()));
    let second = bench.open(&base.path().join("deux"), cx);
    assert_eq!(arrangement(&second, cx), wanted);
    assert!(!is_open(&second, DockPlacement::Bottom, cx));
    let size = second.read_with(cx, |view, cx| {
        view.dock().read(cx).dock_size(DockPlacement::Left)
    });
    assert_eq!(size, Some(gpui::px(311.)));

    edit(&second, cx, |layout, window, cx| layout.reset(window, cx));
    assert_eq!(arrangement(&second, cx), Arrangement::default());
    assert!(is_open(&second, DockPlacement::Bottom, cx));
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
        (260., 360.),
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

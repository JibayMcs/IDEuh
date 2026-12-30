//! La recherche et le remplacement dans une fenêtre sans affichage ; son décor sert aussi aux tests
//! des symboles et des refactorisations.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Focusable, TestAppContext, VisualTestContext};
use gpui_component::Root;
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::AppPaths;
use ideuh_core::platform::Canonicalize;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tabs;

use crate::app::{self, AppState, Status, Workspace};
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::search::SearchView;
use crate::ui::workspace::{View, WorkspaceView};

/// Dessine et fait tourner gpui jusqu'à ce que `check` réponde.
pub(crate) fn wait<T>(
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

/// Un projet temporaire ouvert dans la fenêtre principale.
pub(crate) struct Project {
    _base: tempfile::TempDir,
    pub root: PathBuf,
    pub main: Entity<MainWindow>,
    pub workspace: Entity<Workspace>,
    pub view: Entity<WorkspaceView>,
}

impl Drop for Project {
    fn drop(&mut self) {
        for assistant in AssistantRegistry::shared().iter() {
            if let Some(dir) = assistant.sessions_dir(&self.root) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

pub(crate) fn open_project<'a>(
    cx: &'a mut TestAppContext,
    files: &[(&str, &str)],
) -> (Project, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let root = root.canonical().unwrap();
    let mut settings = Settings::default();
    // L'index écrirait son instantané dans le cache de l'utilisateur.
    settings.analysis.index = false;
    // Pas le shell de l'utilisateur, ni ses fichiers de démarrage.
    if cfg!(unix) {
        settings.terminal.shell = "/bin/sh".into();
    }
    let (core, requests) = app::core(AppPaths::under(base.path()), SettingsState::new(settings));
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
    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let workspace = wait(cx, "projet ouvert", |cx| {
        let workspace = state.read_with(cx, |s, _| s.workspace(&id).cloned())?;
        let ready = workspace.read_with(cx, |w, _| *w.status() == Status::Ready);
        ready.then_some(workspace)
    });
    let view = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&id))
    });
    let project = Project {
        _base: base,
        root,
        main,
        workspace,
        view,
    };
    (project, cx)
}

/// Ouvre `name` dans l'éditeur, qui prend le focus, et attend son texte.
pub(crate) fn open_in_editor(project: &Project, name: &str, cx: &mut VisualTestContext) {
    let path = project.root.join(name);
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    editor.update_in(cx, |editor, window, cx| {
        editor.request_open(path.clone(), window, cx)
    });
    wait(cx, "fichier lu", |cx| {
        editor.read_with(cx, |editor, _| editor.state(&path).map(|_| ()))
    });
}

/// Relance une recherche restée sans réponse : le cœur n'en mène qu'une à la fois dans le
/// processus, donc celle d'un test voisin peut annuler celle-ci.
pub(crate) fn restart_cancelled(search: &Entity<SearchView>, cx: &mut VisualTestContext) {
    search.update(cx, |search, cx| {
        if !search.searching && search.result.is_none() {
            search.run(Duration::ZERO, cx);
        }
    });
}

fn read(root: &Path, name: &str) -> String {
    std::fs::read_to_string(root.join(name)).unwrap()
}

#[gpui::test]
fn replace_keeps_excluded_matches_and_unsaved_files(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "alpha\nalpha\n"), ("b.txt", "alpha\n")]);
    open_in_editor(&project, "b.txt", cx);
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let state = editor.read_with(cx, |editor, _| editor.active_state().cloned().unwrap());
    state.update_in(cx, |state, window, cx| {
        state.replace_all("alpha non enregistré\n", window, cx)
    });
    cx.run_until_parked();
    assert!(editor.read_with(cx, |editor, _| editor.is_modified()));
    // Épargné même quand un autre onglet est affiché.
    open_in_editor(&project, "a.txt", cx);

    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
    let search = project.view.read_with(cx, |view, _| view.search().clone());
    search.update_in(cx, |search, window, cx| {
        search.set_query("alpha".into(), window, cx);
        search.toggle_replace(cx);
        search
            .replace
            .update(cx, |input, cx| input.set_value("beta", window, cx));
        search.run(Duration::ZERO, cx);
    });
    wait(cx, "aperçu", |cx| {
        restart_cancelled(&search, cx);
        search.read_with(cx, |search, _| {
            let result = search.result()?;
            let found = result.files.first()?.matches.first()?;
            (result.total == 3 && found.replacement.as_deref() == Some("beta")).then_some(())
        })
    });
    // La seconde occurrence de a.txt est écartée.
    search.update(cx, |search, cx| search.toggle_excluded(0, 1, cx));
    // Sans confirmation, rien n'est écrit.
    search.update_in(cx, |search, window, cx| search.replace_all(window, cx));
    cx.run_until_parked();
    assert_eq!(read(&project.root, "a.txt"), "alpha\nalpha\n");
    search.update(cx, |search, cx| search.ask_replace_all(cx));
    search.update_in(cx, |search, window, cx| search.replace_all(window, cx));
    let notice = wait(cx, "remplacement", |cx| {
        search.read_with(cx, |search, _| search.notice().cloned())
    });
    assert!(notice.contains("b.txt"), "{notice}");
    assert_eq!(read(&project.root, "a.txt"), "beta\nalpha\n");
    assert_eq!(read(&project.root, "b.txt"), "alpha\n");
    // L'onglet du fichier réécrit est relu.
    wait(cx, "a.txt relu", |cx| {
        editor.read_with(cx, |editor, cx| {
            let text = editor.active_state()?.read(cx).value();
            (text == "beta\nalpha\n").then_some(())
        })
    });
}

#[gpui::test]
fn an_excluded_match_stays_excluded(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "é ab ab ab\nab\n")]);
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
    let search = project.view.read_with(cx, |view, _| view.search().clone());
    let look = |query: &str, replace: &str, total: usize, cx: &mut VisualTestContext| {
        search.update_in(cx, |search, window, cx| {
            search.result = None;
            search.replace_open = true;
            search.replace.update(cx, |input, cx| {
                input.set_value(replace.to_string(), window, cx)
            });
            search.set_query(query.into(), window, cx);
        });
        wait(cx, "aperçu", |cx| {
            restart_cancelled(&search, cx);
            search.read_with(cx, |search, _| {
                let shown = search.shown.as_ref()?;
                let current = shown.query == query && shown.replace.as_deref() == Some(replace);
                (current && search.result()?.total == total).then_some(())
            })
        });
    };
    let replace_all = |cx: &mut VisualTestContext| {
        search.update(cx, |search, cx| {
            search.notice = None;
            search.ask_replace_all(cx);
        });
        search.update_in(cx, |search, window, cx| search.replace_all(window, cx));
        wait(cx, "remplacement", |cx| {
            search.read_with(cx, |search, _| search.notice().map(|_| ()))
        });
    };
    look("ab", "abc", 4, cx);
    // Le dernier de la première ligne.
    search.update(cx, |search, cx| search.toggle_excluded(0, 2, cx));
    // Une autre recherche entre-temps ne le remet pas.
    look("é", "e", 1, cx);
    look("ab", "abc", 4, cx);
    replace_all(cx);
    assert_eq!(read(&project.root, "a.txt"), "é abc abc ab\nabc\n");
    // Il s'est décalé, et reste écarté des remplacements suivants.
    look("ab", "x", 4, cx);
    replace_all(cx);
    assert_eq!(read(&project.root, "a.txt"), "é xc xc ab\nxc\n");
}

/// La requête et les résultats survivent au passage par une autre vue, et Échap rend le focus.
#[gpui::test]
fn the_search_is_kept_while_another_view_is_shown(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "alpha\n"), ("b.txt", "beta\n")]);
    open_in_editor(&project, "a.txt", cx);
    let search = project.view.read_with(cx, |view, _| view.search().clone());
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let state = editor.read_with(cx, |editor, _| editor.active_state().cloned().unwrap());
    let run = |id: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| ui::commands::run(id, window, cx));
        cx.run_until_parked();
    };
    let shown = |view: View, cx: &mut VisualTestContext| {
        project
            .view
            .read_with(cx, |v, cx| v.layout().read(cx).arrangement().is_shown(view))
    };
    let query = |cx: &mut VisualTestContext| {
        search.read_with(cx, |search, cx| search.query.read(cx).value().to_string())
    };
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
    cx.simulate_input("beta");
    wait(cx, "résultats", |cx| {
        restart_cancelled(&search, cx);
        search.read_with(cx, |s, _| (s.result()?.total == 1).then_some(()))
    });
    run("view.files", cx);
    assert!(shown(View::Files, cx) && !shown(View::Search, cx));
    // L'icône la rend telle quelle, même si l'éditeur a une sélection.
    state.update(cx, |state, cx| state.set_selected_range(0..5, cx));
    project
        .view
        .update_in(cx, |view, window, cx| view.toggle_search(window, cx));
    cx.run_until_parked();
    assert!(shown(View::Search, cx) && !shown(View::Files, cx));
    assert_eq!(query(cx), "beta");
    let total = search.read_with(cx, |search, _| search.result().map(|r| r.total));
    assert_eq!(total, Some(1));

    // Le raccourci, lui, prend la sélection, et ne replie jamais la vue.
    run("search.files", cx);
    assert!(shown(View::Search, cx));
    assert_eq!(query(cx), "alpha");

    // Échap rend le focus à l'éditeur ; la vue reste.
    let in_editor = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| editor.focus_handle(cx).contains_focused(window, cx))
    };
    editor.update_in(cx, |editor, window, cx| {
        editor.focus_handle(cx).focus(window, cx)
    });
    run("search.files", cx);
    assert!(!in_editor(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(in_editor(cx) && shown(View::Search, cx));
}

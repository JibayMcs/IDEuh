//! Le panneau d'un vrai projet, dans une fenêtre sans affichage : détails d'une tâche, suivi par
//! les vues Git, vérifications.

use std::cell::RefCell;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
use gpui_component::Root;
use ideuh_core::core::AppPaths;
use ideuh_core::git_model::messages::GitOp;
use ideuh_core::hooks::{self, HookEvent};
use ideuh_core::platform::Canonicalize;
use ideuh_core::pty::{self, SpawnRequest};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tasks::{self, Autonomy, NewTask, TaskInfo};
use ideuh_core::{layout, tabs};

use super::details::Content;
use super::state::Action;
use super::*;
use crate::app::AppState;
use crate::ui;
use crate::ui::main_window::MainWindow;
use crate::ui::workspace::{View, WorkspaceView};

const GATES: &str = "[[gate]]\nname = \"bonne\"\ncommand = \"true\"\n\n\
                     [[gate]]\nname = \"mauvaise\"\ncommand = \"echo perdu; exit 3\"\n";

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

fn repository(root: &Path) {
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        let git = git.args(args).current_dir(root);
        let out = git.env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(root.join("a.txt"), "un\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "base"]);
}

fn task(root: &Path) -> TaskInfo {
    let new = NewTask {
        title: "Essai".into(),
        prompt: String::new(),
        base: None,
        model: None,
        autonomy: Autonomy::Auto,
        executor: None,
        repo: None,
        paths: vec![],
    };
    let task = tasks::create(root, new).unwrap().task;
    std::fs::write(Path::new(&task.worktree).join("a.txt"), "deux\n").unwrap();
    std::fs::write(Path::new(&task.worktree).join("b.txt"), "neuf\n").unwrap();
    task
}

/// Ouvre un projet où une tâche a travaillé.
fn open<'a>(
    base: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<WorkspaceView>, TaskInfo, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let root = base.join("projet");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonical().unwrap();
    repository(&root);
    let task = task(&root);
    std::fs::write(root.join(".ideuh/gates.toml"), GATES).unwrap();

    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
    let (core, requests) = app::core(AppPaths::under(base), SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| {
            state.set_settings_file(base.join("settings.toml"));
            state.set_layout_file(base.join(layout::FILE));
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
    let project = wait(cx, "tâche affichée", |cx| {
        let project = main.read_with(cx, |main, _| main.project_view(&id))?;
        let listed = project.read_with(cx, |p, cx| !p.tasks().read(cx).lists.tasks.is_empty());
        listed.then_some(project)
    });
    (project, task, cx)
}

/// Attend que les vues Git portent sur ce dossier.
fn shows(project: &Entity<WorkspaceView>, dir: &str, cx: &mut VisualTestContext) {
    wait(cx, dir, |cx| {
        project.read_with(cx, |p, cx| {
            let git = p.changes().read(cx).git().read(cx);
            (git.is_read() && git.dir() == Some(dir)).then_some(())
        })
    });
}

#[gpui::test]
fn a_task_shows_its_details_and_is_followed(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (project, task, cx) = open(base.path(), cx);
    let id = task.id.as_str();
    let root = base.path().join("projet").canonical().unwrap().slash();
    let view = project.read_with(cx, |p, _| p.tasks().clone());
    let content = |detail: Detail, cx: &mut VisualTestContext| {
        let key = (task.id.clone(), detail);
        wait(cx, "détail", |cx| {
            view.read_with(cx, |v, _| {
                Some(match v.details.get(&key)?.content.as_ref()? {
                    Ok(Content::Files(files)) => files.iter().map(|f| f.rel_path.clone()).collect(),
                    Ok(Content::Checks(checks)) => {
                        let results = &checks.as_ref()?.results;
                        let line = |r: &ideuh_core::gates::GateResult| {
                            format!("{} {:?} {}", r.name, r.code, r.output.trim())
                        };
                        results.iter().map(line).collect::<Vec<_>>()
                    }
                    Ok(Content::Review(review)) => {
                        assert!(review.is_none());
                        Vec::new()
                    }
                    Err(error) => panic!("{error}"),
                })
            })
        })
    };

    // Fichiers changés depuis la base, et le diff de l'un d'eux au centre.
    view.update(cx, |v, cx| v.toggle_detail(id, Detail::Files, cx));
    assert_eq!(content(Detail::Files, cx), ["a.txt", "b.txt"]);
    view.update(cx, |v, cx| v.toggle_detail(id, Detail::Review, cx));
    assert!(content(Detail::Review, cx).is_empty());
    let file = Path::new(&task.worktree).join("a.txt").slash();
    view.update(cx, |v, cx| v.show_task_diff(id, &file, None, cx));
    wait(cx, "diff", |cx| {
        project.read_with(cx, |p, cx| {
            let center = p.center().read(cx);
            center.active_page().is_some().then_some(())
        })
    });

    // Vérification : le détail s'ouvre seul, la correction devient possible.
    let repairable = |v: &TasksView| v.lists.allows(v.lists.task(id).unwrap(), Action::Repair);
    assert!(!view.read_with(cx, |v, _| repairable(v)));
    view.update_in(cx, |v, window, cx| v.act(id, Action::Verify, window, cx));
    let checks = content(Detail::Checks, cx);
    assert_eq!(checks, ["bonne Some(0) ", "mauvaise Some(3) perdu"]);
    wait(cx, "correction possible", |cx| {
        view.read_with(cx, |v, _| repairable(v).then_some(()))
    });

    // Suivie : les vues Git portent sur son worktree, et leur panneau est à l'écran.
    shows(&project, &root, cx);
    view.update_in(cx, |v, window, cx| v.follow(id, window, cx));
    shows(&project, &task.worktree, cx);
    assert!(project.read_with(cx, |p, cx| {
        let layout = p.layout().read(cx);
        layout.arrangement().is_shown(View::Changes)
    }));

    // Une conversation ramène au projet, la session de la tâche à son worktree.
    let shown = |session: &str, cx: &mut VisualTestContext| {
        let shown = SessionShown {
            session: session.into(),
            title: "".into(),
        };
        let workspace = project.read_with(cx, |p, _| p.workspace().clone());
        workspace.update(cx, |_, cx| cx.emit(shown));
    };
    shown("conversation", cx);
    shows(&project, &root, cx);
    shown(&task.session_id, cx);
    shows(&project, &task.worktree, cx);

    // Un seul terminal par worktree, fermé avec lui.
    let terminals = project.read_with(cx, |p, _| p.terminals().clone());
    let count = |cx: &mut VisualTestContext| terminals.read_with(cx, |t, _| t.tab_count());
    let before = wait(cx, "terminal du projet", |cx| {
        Some(count(cx)).filter(|n| *n > 0)
    });
    for _ in 0..2 {
        view.update_in(cx, |v, window, cx| v.open_terminal(id, window, cx));
        cx.run_until_parked();
        assert_eq!(count(cx), before + 1);
    }
    view.update_in(cx, |v, window, cx| {
        v.close_views(std::slice::from_ref(&task.id), window, cx);
    });
    assert_eq!(count(cx), before);
    shows(&project, &root, cx);
}

#[gpui::test]
fn checks_are_listed_and_edited(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (project, _, cx) = open(base.path(), cx);
    let view = project.read_with(cx, |p, _| p.tasks().clone());
    view.update(cx, |v, cx| v.show_gates(true, cx));
    let (names, from_file) = wait(cx, "vérifications", |cx| {
        view.read_with(cx, |v, _| {
            let config = v.gates.as_ref()?.config.as_ref()?.as_ref().unwrap();
            let names: Vec<String> = config.gates.iter().map(|g| g.name.clone()).collect();
            Some((names, config.from_file))
        })
    });
    assert_eq!(names, ["bonne", "mauvaise"]);
    assert!(from_file);

    view.update_in(cx, |v, window, cx| v.edit_gates(window, cx));
    let file = base.path().join("projet/.ideuh/gates.toml");
    let file = file.canonical().unwrap();
    wait(cx, "fichier ouvert", |cx| {
        project.read_with(cx, |p, cx| p.editor().read(cx).state(&file).map(|_| ()))
    });
    assert!(view.read_with(cx, |v, _| v.gates.is_none()));
}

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

/// Une session montrée pendant une opération Git est suivie dès la fin de celle-ci.
#[gpui::test]
fn a_session_shown_during_an_operation_is_followed_after_it(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (project, task, cx) = open(base.path(), cx);
    let root = base.path().join("projet").canonical().unwrap().slash();
    shows(&project, &root, cx);
    let (view, git) = project.read_with(cx, |p, cx| {
        (p.tasks().clone(), p.changes().read(cx).git().clone())
    });
    let held = git.update_in(cx, |g, window, cx| g.hold(GitOp::Commit, window, cx));
    view.update(cx, |v, cx| v.session_shown(&task.session_id, cx));
    cx.run_until_parked();
    git.read_with(cx, |g, _| assert_eq!(g.dir(), Some(root.as_str())));

    git.update_in(cx, |g, window, cx| {
        let work = |_, _| async { Ok(()) };
        g.run_held(held.unwrap(), GitOp::Commit, work, window, cx)
            .detach();
    });
    shows(&project, &task.worktree, cx);
}

/// La fusion d'une tâche dont l'agent travaille le dit, et Entrée seule la refuse ; elle prend la
/// file Git du projet.
#[gpui::test]
fn merging_a_working_task_is_explicitly_confirmed(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (project, task, cx) = open(base.path(), cx);
    let root = base.path().join("projet").canonical().unwrap();
    shows(&project, &root.slash(), cx);
    let (view, git, workspace) = project.read_with(cx, |p, cx| {
        let git = p.changes().read(cx).git().clone();
        (p.tasks().clone(), git, p.workspace().clone())
    });
    let core = workspace.read_with(cx, |w, _| w.core().clone());

    // Session de la tâche, en plein tour dans un terminal.
    let session = SpawnRequest {
        program: Some("/bin/sh".into()),
        args: vec!["-c".into(), "sleep 60".into()],
        cwd: task.cwd.clone(),
        cols: 80,
        rows: 24,
        env: vec![(tasks::SESSION_VAR.into(), task.session_id.clone())],
        shell_command: None,
    };
    let (output, _events) = mpsc::channel();
    let id = workspace.read_with(cx, |w, _| w.id().clone());
    let terminal = pty::spawn(&core, session, Arc::new(output), &id).unwrap();
    let working =
        |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.is_working(&task.session_id, cx));
    assert!(!working(cx));
    // Par le canal des hooks, comme en vrai : c'est le cœur qui tient l'activité.
    let socket = hooks::start(&core, |_, _| {}).unwrap();
    let event = HookEvent {
        session_id: task.session_id.clone(),
        event: "UserPromptSubmit".into(),
        message: None,
        notification_type: None,
    };
    let line = serde_json::to_string(&event).unwrap();
    let mut stream = UnixStream::connect(&socket.0).unwrap();
    writeln!(stream, "{line}").unwrap();
    wait(cx, "agent au travail", |cx| working(cx).then_some(()));

    let ask = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            v.act(&task.id, Action::Merge, window, cx);
        });
        wait(cx, "question", |cx| {
            cx.update(|window, cx| window.has_active_dialog(cx).then_some(()))
        });
        frame(cx);
        frame(cx);
    };
    ask(cx);
    press(cx, "enter");
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(git.read_with(cx, |g, _| g.busy().is_none()));
    assert!(!root.join("b.txt").exists());

    // Une autre opération est en cours : la fusion est refusée au lieu de la croiser.
    let held = git.update_in(cx, |g, window, cx| g.hold(GitOp::Commit, window, cx));
    ask(cx);
    press(cx, "tab");
    press(cx, "enter");
    assert!(view.read_with(cx, |v, _| v.busy.is_empty()));
    drop(held);

    ask(cx);
    press(cx, "tab");
    press(cx, "enter");
    let op = git.read_with(cx, |g, _| g.busy());
    assert!(op.is_none_or(|op| matches!(op, GitOp::Merge { .. })));
    wait(cx, "tâche fusionnée", |cx| {
        let settled = git.read_with(cx, |g, _| g.is_settled());
        (settled && root.join("b.txt").exists()).then_some(())
    });
    core.pty.kill(terminal);
}

#[gpui::test]
fn the_merge_question_tells_what_may_be_missed(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (_, task, _) = open(base.path(), cx);
    let merged = super::actions::Mergeable::of(&task);
    let ask = |working, unsaved| super::actions::merge_question(&merged, "main", working, unsaved);
    let (calm, working) = (ask(false, None), ask(true, None));
    assert!(calm.contains(&task.branch) && working.contains(&task.branch));
    assert_ne!(calm, working);
    assert!(ask(true, Some("a.txt".into())).ends_with("\n\na.txt"));
}

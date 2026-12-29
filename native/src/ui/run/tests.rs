//! Lecture d'un run intégré par le cœur dans un dépôt temporaire, et sa boîte de fusion.

use super::*;

#[test]
fn why_merging_is_impossible() {
    let why = |integrated, on_target, processing, read_only| {
        refusal(None, integrated, (on_target, "main"), processing, read_only)
    };
    assert_eq!(why(true, true, false, false), None);
    assert_eq!(why(false, true, false, false), Some(t("tasks.run.nothing")));
    assert!(why(true, false, false, false).unwrap().contains("main"));
    assert_eq!(
        why(true, true, true, false),
        Some(t("native.run.processing"))
    );
    assert_eq!(why(true, true, false, true), Some(t("native.run.readOnly")));
    for reason in ["native.run.processing", "native.run.readOnly"] {
        assert_ne!(t(reason), reason);
    }
}

#[cfg(unix)]
#[gpui::test]
fn the_run_is_read_and_shown(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, Empty};
    use gpui_component::Root;
    use ideuh_core::core::AppPaths;
    use ideuh_core::platform::Canonicalize;
    use ideuh_core::settings::{Settings, SettingsState};
    use ideuh_core::tabs;
    use ideuh_core::tasks::{self, Autonomy, NewTask};

    struct Nothing;
    impl gpui::Render for Nothing {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonical().unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .status();
        assert!(status.unwrap().success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(root.join("a.txt"), "un\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "base"]);

    let paths = AppPaths::under(base.path());
    let (core, _requests) = crate::app::core(paths, SettingsState::new(Settings::default()));
    tabs::open_folder(&core, Some(&root)).unwrap();
    let path = root.slash();
    let reading = |read_only| {
        let (core, path) = (core.clone(), path.clone());
        executor::block_on(executor::spawn(read(core, path, String::new(), read_only)))
            .unwrap()
            .unwrap()
    };
    assert!(reading(false).is_none(), "pas encore de run");

    let task = NewTask {
        title: "Ajout".into(),
        prompt: String::new(),
        base: None,
        model: None,
        autonomy: Autonomy::Auto,
        executor: None,
        repo: None,
        paths: vec![],
    };
    let task = tasks::create(&root, task).unwrap().task;
    std::fs::write(Path::new(&task.worktree).join("b.txt"), "deux\n").unwrap();
    integration::enqueue(&root, &task.id).unwrap();
    integration::process(&root, &Settings::default(), &Default::default(), &|| {}).unwrap();

    let review = reading(false).unwrap();
    assert_eq!(review.files, ["b.txt"]);
    assert_eq!(review.run.items.len(), 1);
    assert_eq!(review.refusal, None);
    assert!(review.closable);
    let locked = reading(true).unwrap();
    assert_eq!(locked.refusal, Some(t("native.run.readOnly")));
    assert!(!locked.closable);

    cx.update(gpui_component::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|_| Nothing);
        Root::new(view, window, cx)
    });
    cx.update(|window, cx| show(core.clone(), path.clone(), review, window, cx));
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
}

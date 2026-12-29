//! L'application sans affichage : pont des événements, ouverture d'un projet par le cœur, bail,
//! second lancement et dialogues.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Focusable, TestAppContext};
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::{
    AppPaths, Confirm, Core, CoreEvent, ProjectEvent, WebPageChange, WorkspaceId,
};
use ideuh_core::git::ChangeKind;
use ideuh_core::lease::{Acquired, Lease};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{project, tabs};
use tempfile::TempDir;

use super::instance::{self, Claim};
use super::{AppState, Status, Workspace};
use crate::editor::EditorView;
use crate::ui::explorer::ExplorerView;
use crate::ui::explorer::tree::Tree;

/// Application sans fenêtre, dont tous les dossiers sont temporaires.
struct Bench {
    base: TempDir,
    core: Core,
    state: Entity<AppState>,
    projects: Vec<PathBuf>,
}

impl Bench {
    fn new(cx: &mut TestAppContext) -> Self {
        // Le cœur travaille sur ses propres fils : le test les attend.
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        // Sans index : il écrirait son instantané dans le cache de l'utilisateur.
        let mut settings = Settings::default();
        settings.analysis.index = false;
        let paths = AppPaths::under(base.path());
        let (core, requests) = super::core(paths, SettingsState::new(settings));
        let state = cx.update(|cx| AppState::start(core.clone(), requests, cx));
        Self {
            base,
            core,
            state,
            projects: Vec::new(),
        }
    }

    fn folder(&mut self, name: &str) -> PathBuf {
        let dir = self.base.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonical().unwrap();
        self.projects.push(dir.clone());
        dir
    }

    /// Ouvre un projet dans un nouvel onglet et attend qu'il soit prêt.
    fn open(&self, root: &Path, cx: &mut TestAppContext) -> Entity<Workspace> {
        let id = tabs::open_folder(&self.core, Some(root)).unwrap();
        self.ready(&id, cx)
    }

    fn ready(&self, id: &WorkspaceId, cx: &mut TestAppContext) -> Entity<Workspace> {
        wait(cx, "projet ouvert", |cx| {
            let workspace = self.state.read_with(cx, |s, _| s.workspace(id).cloned())?;
            let status = workspace.read_with(cx, |w, _| w.status().clone());
            assert!(!matches!(status, Status::Failed(_)), "{status:?}");
            (status == Status::Ready).then_some(workspace)
        })
    }
}

impl Drop for Bench {
    /// L'ouverture crée le dossier des transcripts de chaque projet, chez l'utilisateur.
    fn drop(&mut self) {
        for root in &self.projects {
            let dirs = AssistantRegistry::shared().iter();
            for dir in dirs.filter_map(|a| a.sessions_dir(root)) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

/// Fait tourner gpui jusqu'à ce que `check` réponde.
fn wait<T>(
    cx: &mut TestAppContext,
    what: &str,
    mut check: impl FnMut(&mut TestAppContext) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if let Some(value) = check(cx) {
            return value;
        }
        assert!(Instant::now() < deadline, "trop long : {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

type Names = Rc<RefCell<Vec<&'static str>>>;

/// Noms des événements reçus par un abonné de `entity`.
fn listen<E: gpui::EventEmitter<CoreEvent>>(entity: &Entity<E>, cx: &mut TestAppContext) -> Names {
    let names = Names::default();
    let heard = names.clone();
    cx.update(|cx| {
        cx.subscribe(entity, move |_, event: &CoreEvent, _| {
            heard.borrow_mut().push(event.name());
        })
        .detach();
    });
    names
}

#[gpui::test]
fn events_reach_only_their_scope(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let (a, b) = (bench.folder("a"), bench.folder("b"));
    let (in_a, in_b) = (bench.open(&a, cx), bench.open(&b, cx));
    let app = listen(&bench.state, cx);
    let (heard_a, heard_b) = (listen(&in_a, cx), listen(&in_b, cx));
    let id_b = in_b.read_with(cx, |w, _| w.id().clone());

    // Émis depuis un autre fil, comme par le cœur.
    let core = bench.core.clone();
    std::thread::spawn(move || {
        tabs::emit_project(&core, &a, ProjectEvent::GraphChanged { graph_id: 1 });
        core.emit(CoreEvent::SettingsError("réglage".into()));
        core.emit(CoreEvent::WebChanged {
            targets: vec![id_b],
            change: WebPageChange {
                id: "p".into(),
                url: None,
                title: None,
                loading: None,
            },
        });
        // Projet ouvert nulle part : personne ne l'entend.
        tabs::emit_project(&core, Path::new("/ailleurs"), ProjectEvent::TasksQueue);
    })
    .join()
    .unwrap();
    cx.run_until_parked();

    // La surveillance des fichiers peut aussi parler : seuls les événements du test comptent.
    let sent = [
        "graph:changed",
        "settings:error",
        "web:changed",
        "tasks:queue",
    ];
    let heard = |names: &Names| -> Vec<&str> {
        let names = names.borrow();
        names.iter().filter(|n| sent.contains(n)).copied().collect()
    };
    assert_eq!(heard(&app), ["settings:error"]);
    assert_eq!(heard(&heard_a), ["graph:changed"]);
    assert_eq!(heard(&heard_b), ["web:changed"]);
}

#[gpui::test]
fn opens_a_project_without_a_window(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    // Onglet d'accueil : le projet s'ouvre à sa place.
    let home = tabs::open_folder(&bench.core, None).unwrap();
    cx.run_until_parked();
    let asked = root.clone();
    bench
        .state
        .update(cx, |state, cx| state.open_folder(asked, cx));
    let workspace = bench.ready(&home, cx);

    workspace.read_with(cx, |w, _| {
        assert_eq!(w.root(), Some(root.as_path()));
        assert_eq!(w.driven_elsewhere(), None);
    });
    assert_eq!(tabs::roots(&bench.core), std::slice::from_ref(&root));
    assert_eq!(project::recents(&bench.core).len(), 1);
    // Ouvrir un projet n'y crée rien.
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

    // Onglet fermé : l'état ne garde rien du projet.
    let closing = home.clone();
    bench
        .state
        .update(cx, |state, cx| state.close_tab(closing, cx));
    wait(cx, "onglet fermé", |cx| {
        let gone = bench
            .state
            .read_with(cx, |s, _| s.workspace(&home).is_none());
        gone.then_some(())
    });
    assert!(tabs::roots(&bench.core).is_empty());
}

#[gpui::test]
fn a_project_driven_elsewhere_is_read_only(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    let Acquired::Mine(theirs) = Lease::try_acquire(&root, "autre").unwrap() else {
        panic!("bail déjà tenu");
    };
    let workspace = bench.open(&root, cx);
    workspace.read_with(cx, |w, _| {
        assert_eq!(w.driven_elsewhere().unwrap().app, "autre");
    });
    assert!(ideuh_core::lease::ensure(&root).is_err());

    // Bail libéré, puis annoncé par la surveillance du cœur.
    drop(theirs);
    assert!(ideuh_core::lease::ensure(&root).is_ok());
    tabs::emit_project(&bench.core, &root, ProjectEvent::LeaseChanged(None));
    cx.run_until_parked();
    workspace.read_with(cx, |w, _| assert_eq!(w.driven_elsewhere(), None));
}

#[gpui::test]
fn a_second_launch_opens_its_folder(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    let cwd = bench.base.path().to_path_buf();
    let dir = cwd.join("instance");
    let claim = |folder: &str| {
        let args = ["ideuh-native".to_string(), folder.to_string()];
        instance::claim(&dir, &args, &cwd, Duration::from_secs(10)).unwrap()
    };
    let Claim::Owner(first) = claim(".") else {
        panic!("première instance refusée");
    };
    super::open_second_launches(&first, bench.core.clone());
    assert!(matches!(claim("projet"), Claim::Forwarded));
    wait(cx, "dossier transmis", |_| {
        (!tabs::roots(&bench.core).is_empty()).then_some(())
    });
    let active = tabs::list(&bench.core).active;
    let workspace = bench.ready(&active, cx);
    workspace.read_with(cx, |w, _| assert_eq!(w.root(), Some(root.as_path())));
}

#[gpui::test]
fn dialogs_answer_the_core(cx: &mut TestAppContext) {
    let bench = Bench::new(cx);
    // Depuis le fil principal, la réponse n'arriverait jamais : refus immédiat.
    assert!(bench.core.host.pick_folder("Dossier").is_err());

    // Sans fenêtre, une confirmation est un refus, pas une attente sans fin.
    let core = bench.core.clone();
    let asking = std::thread::spawn(move || {
        core.host.confirm(Confirm {
            title: "T".into(),
            message: "M".into(),
            accept: "Oui".into(),
            cancel: "Non".into(),
        })
    });
    wait(cx, "confirmation", |_| asking.is_finished().then_some(()));
    assert!(!asking.join().unwrap());

    let core = bench.core.clone();
    let asking = std::thread::spawn(move || core.host.pick_folder("Dossier").unwrap());
    wait(cx, "dialogue", |cx| cx.did_prompt_for_paths().then_some(()));
    cx.simulate_path_prompt_response(|_| Some(vec!["/choisi".into()]));
    wait(cx, "réponse", |_| asking.is_finished().then_some(()));
    assert_eq!(asking.join().unwrap(), Some("/choisi".into()));
}

/// Les vues se dessinent (accueil, puis projet) sur la plateforme de test de gpui.
#[gpui::test]
fn the_main_window_draws_home_then_the_project(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    tabs::open_folder(&bench.core, None).unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::init(&bench.state, cx);
        // Sans les options réelles : la fenêtre de test ne sait pas s'agrandir.
        crate::ui::open_main_window(bench.state.clone(), Default::default(), cx);
    });
    wait(cx, "fenêtre", |cx| (cx.windows().len() == 1).then_some(()));
    assert!(bench.core.host.show_window());
    let workspace = bench.open(&root, cx);
    cx.run_until_parked();
    let active = bench.state.read_with(cx, |s, _| s.active().cloned());
    assert_eq!(active, Some(workspace));
}

/// L'explorateur branché sur le cœur : lecture à l'ouverture, surveillance, état Git, création,
/// renommage (le fichier ouvert suit) et dessin, sans affichage.
#[gpui::test]
fn the_explorer_follows_the_project(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status();
    assert!(init.unwrap().success());
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join(".gitignore"), "ignore.log\n").unwrap();
    std::fs::write(root.join("ignore.log"), "").unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::init(&bench.state, cx);
    });
    let workspace = bench.open(&root, cx);
    let at = |name: &str| format!("{}/{name}", root.slash());

    let mut views = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let editor = cx.new(|cx| EditorView::embedded(window, cx));
        let explorer =
            cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
        views = Some((explorer.clone(), editor));
        gpui_component::Root::new(explorer, window, cx)
    });
    let (explorer, editor) = views.unwrap();
    // Attend que l'arbre réponde à `check`.
    let tree = |cx: &mut gpui::VisualTestContext, what: &str, check: &dyn Fn(&Tree) -> bool| {
        wait(cx, what, |cx| {
            explorer.read_with(cx, |e, _| e.tree().is_some_and(check).then_some(()))
        })
    };

    tree(cx, "racine lue, états Git", &|tree| {
        tree.entry(&at("src")).is_some_and(|e| e.is_dir)
            && tree.entry(&at("ignore.log")).is_some_and(|e| e.ignored)
            && tree.change(&at(".gitignore")) == Some(ChangeKind::Untracked)
    });
    // Créé hors d'IDEuh : la surveillance du cœur le signale.
    std::fs::write(root.join("dehors.txt"), "").unwrap();
    tree(cx, "surveillance", &|tree| {
        tree.entry(&at("dehors.txt")).is_some()
            && tree.change(&at("dehors.txt")) == Some(ChangeKind::Untracked)
    });

    explorer.update_in(cx, |e, window, cx| {
        e.create(at("src"), "a.rs".into(), false, window, cx)
    });
    wait(cx, "fichier créé et ouvert", |cx| {
        editor.read_with(cx, |e, _| {
            (e.path() == Some(Path::new(&at("src/a.rs")))).then_some(())
        })
    });
    explorer.update_in(cx, |e, window, cx| {
        e.rename(at("src"), "lib".into(), window, cx)
    });
    wait(cx, "fichier ouvert suivi", |cx| {
        editor.read_with(cx, |e, _| {
            (e.path() == Some(Path::new(&at("lib/a.rs")))).then_some(())
        })
    });
    tree(cx, "dossier renommé", &|tree| {
        tree.entry(&at("lib")).is_some() && tree.entry(&at("src")).is_none()
    });

    // Saisie du nom au clavier : F2, le nouveau nom, Entrée.
    explorer.update_in(cx, |e, window, cx| {
        e.focus_handle(cx).focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("home f2");
    cx.run_until_parked();
    cx.simulate_input("bibli");
    cx.simulate_keystrokes("enter");
    tree(cx, "renommé au clavier", &|tree| {
        tree.entry(&at("bibli")).is_some() && tree.edit().is_none()
    });
}

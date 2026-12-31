//! L'application sans affichage : pont des événements, ouverture d'un projet par le cœur, bail,
//! second lancement et dialogues.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, Focusable, TestAppContext, VisualTestContext};
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::{AppPaths, Confirm, Core, CoreEvent, ProjectEvent, WorkspaceId, question};
use ideuh_core::git::ChangeKind;
use ideuh_core::lease::{Acquired, Lease};
use ideuh_core::orchestrator::activity::ProjectActivity;
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{project, scheduler, tabs};
use tempfile::TempDir;

#[cfg(unix)]
use super::HomeEvent;
use super::instance::{self, Claim};
use super::{
    AppState, Category, ClosePhase, CloseTarget, Closing, Home, Sort, Status, Workspace, closing,
    home,
};
use crate::editor::EditorView;
use crate::ui::explorer::ExplorerView;
use crate::ui::explorer::tree::Tree;
use crate::ui::refactor::RefactorView;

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
        // Pas le shell de l'utilisateur, ni ses fichiers de démarrage.
        if cfg!(unix) {
            settings.terminal.shell = "/bin/sh".into();
        }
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
        self.core.pty.kill_all();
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

    // Émis depuis un autre fil, comme par le cœur.
    let core = bench.core.clone();
    std::thread::spawn(move || {
        tabs::emit_project(&core, &a, ProjectEvent::GraphChanged { graph_id: 1 });
        core.emit(CoreEvent::SettingsError("réglage".into()));
        tabs::emit_project(&core, &b, ProjectEvent::GraphMedia { graph_id: 1 });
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
        "graph:media",
        "tasks:queue",
    ];
    let heard = |names: &Names| -> Vec<&str> {
        let names = names.borrow();
        names.iter().filter(|n| sent.contains(n)).copied().collect()
    };
    assert_eq!(heard(&app), ["settings:error"]);
    assert_eq!(heard(&heard_a), ["graph:changed"]);
    assert_eq!(heard(&heard_b), ["graph:media"]);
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
    // Le cœur ajoute l'onglet, puis l'active : entre les deux, l'actif est encore l'ancien.
    let active = wait(cx, "dossier transmis", |_| {
        let info = tabs::list(&bench.core);
        let mut opened = info.tabs.iter().filter(|tab| tab.root.is_some());
        opened
            .any(|tab| tab.label == info.active)
            .then_some(info.active)
    });
    let workspace = bench.ready(&active, cx);
    workspace.read_with(cx, |w, _| assert_eq!(w.root(), Some(root.as_path())));
}

/// Une confirmation est affichée dans la fenêtre principale.
#[cfg(unix)]
fn asked(cx: &mut TestAppContext) -> bool {
    let window = cx.windows()[0];
    window
        .update(cx, |_, window, _| window.has_active_prompt())
        .unwrap()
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

    // Les réglages se dessinent à la place du projet, puis se referment.
    for open in [true, false] {
        bench
            .state
            .update(cx, |state, cx| state.show_settings(open, cx));
        cx.run_until_parked();
    }
}

/// Projets des onglets, dans l'ordre de la barre (`None` : accueil).
fn roots_of(core: &Core) -> Vec<Option<String>> {
    tabs::list(core).tabs.into_iter().map(|t| t.root).collect()
}

/// Racine et onglet actif écrits dans `tabs.json`, le fichier qu'écrivait aussi la version Tauri.
fn saved(core: &Core) -> (Vec<String>, usize) {
    let file = core.paths.config_dir().unwrap().join("tabs.json");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let roots = json["roots"].as_array().unwrap();
    (
        roots.iter().map(|r| r.as_str().unwrap().into()).collect(),
        json["active"].as_u64().unwrap() as usize,
    )
}

#[gpui::test]
fn tabs_are_reordered_closed_and_restored(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let roots = [bench.folder("a"), bench.folder("b"), bench.folder("c")];
    for root in &roots {
        bench.open(root, cx);
    }
    let [a, b, c] = roots.map(|root| root.slash());
    let order = |names: [&String; 3]| names.map(|n| Some(n.clone())).to_vec();
    assert_eq!(roots_of(&bench.core), order([&a, &b, &c]));

    // Le dernier onglet, actif, passe en tête : il le reste, et l'ordre est enregistré.
    let active = tabs::list(&bench.core).active;
    bench.state.update(cx, |s, cx| s.move_tab(2, 0, cx));
    wait(cx, "onglet déplacé", |cx| {
        let first = bench
            .state
            .read_with(cx, |s, _| s.tabs().tabs[0].label.clone());
        (first == active).then_some(())
    });
    assert_eq!(roots_of(&bench.core), order([&c, &a, &b]));
    assert_eq!(
        saved(&bench.core),
        (vec![c.clone(), a.clone(), b.clone()], 0)
    );
    // Hors limites : rien ne bouge.
    bench.state.update(cx, |s, cx| s.move_tab(0, 9, cx));

    let middle = tabs::list(&bench.core).tabs[1].label.clone();
    bench.state.update(cx, |s, cx| s.close_tab(middle, cx));
    wait(cx, "onglet fermé", |cx| {
        let count = bench.state.read_with(cx, |s, _| s.tabs().tabs.len());
        (count == 2).then_some(())
    });
    assert_eq!(saved(&bench.core), (vec![c.clone(), b.clone()], 0));

    // Lancement suivant, sur les mêmes dossiers.
    let paths = AppPaths::under(bench.base.path());
    let (core, _requests) = super::core(paths, SettingsState::new(Settings::default()));
    tabs::restore(&core).unwrap();
    assert_eq!(roots_of(&core), [Some(c), Some(b)]);
    let restored = tabs::list(&core);
    assert_eq!(restored.active, restored.tabs[0].label);
}

#[gpui::test]
fn opening_an_open_project_from_a_home_tab_closes_that_tab(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    let project = bench.open(&root, cx).read_with(cx, |w, _| w.id().clone());
    tabs::open_folder(&bench.core, None).unwrap();
    cx.run_until_parked();
    bench.state.update(cx, |s, cx| s.open_folder(root, cx));
    wait(cx, "retour au projet", |_| {
        let tabs = tabs::list(&bench.core);
        (tabs.tabs.len() == 1 && tabs.active == project).then_some(())
    });
}

/// Attend une mesure : les relectures de l'accueil suivent une horloge que le test fait avancer.
fn measured(home: &Entity<Home>, cx: &mut TestAppContext) {
    wait(cx, "poids mesurés", |cx| {
        cx.executor().advance_clock(home::POLL);
        let done = home.read_with(cx, |h, _| {
            let projects = h.projects();
            !projects.is_empty() && !h.measuring() && projects.iter().all(|p| p.report.is_some())
        });
        done.then_some(())
    });
}

#[gpui::test]
fn home_measures_and_sorts_recent_projects(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let (heavy, light) = (bench.folder("lourd"), bench.folder("leger"));
    std::fs::create_dir_all(heavy.join("node_modules")).unwrap();
    std::fs::write(heavy.join("node_modules/a"), vec![0u8; 200_000]).unwrap();
    std::fs::write(light.join("main.rs"), b"fn main() {}").unwrap();
    // Le plus léger est le dernier ouvert.
    project::push_recent(&bench.core, &heavy).unwrap();
    project::push_recent(&bench.core, &light).unwrap();

    let home = cx.new(|_| Home::new(bench.core.clone()));
    home.update(cx, |h, cx| h.reload(false, cx));
    measured(&home, cx);

    let names = |cx: &mut TestAppContext| {
        home.read_with(cx, |h, _| {
            h.projects()
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
        })
    };
    // Sans base ni dépôt Git, aucun n'a de dernier usage : l'ordre des récents reste.
    assert_eq!(names(cx), ["leger", "lourd"]);
    home.update(cx, |h, cx| h.set_sort(Sort::Weight, cx));
    assert_eq!(names(cx), ["lourd", "leger"]);
    home.read_with(cx, |h, _| {
        let report = h.projects()[0].report.clone().unwrap();
        assert!(Category::NodeModules.bytes(&report) >= 200_000);
        let sum: u64 = Category::ALL.iter().map(|c| c.bytes(&report)).sum();
        assert_eq!(sum, report.total);
    });
}

/// Événements de l'accueil, dans l'ordre.
#[cfg(unix)]
fn home_events(home: &Entity<Home>, cx: &mut TestAppContext) -> Rc<RefCell<Vec<Heard>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let heard = events.clone();
    cx.update(|cx| {
        cx.subscribe(home, move |_, event: &HomeEvent, _| {
            heard.borrow_mut().push(match event {
                HomeEvent::Planned(plan) => Heard::Planned(plan.clone()),
                HomeEvent::NothingToClean(_) => Heard::Nothing,
                HomeEvent::Cleaned { kept, .. } => Heard::Cleaned(kept.len()),
                HomeEvent::Failed(message) => panic!("{message}"),
            });
        })
        .detach();
    });
    events
}

#[cfg(unix)]
enum Heard {
    Planned(std::sync::Arc<super::CleanupPlan>),
    Nothing,
    Cleaned(usize),
}

/// Un dossier de worktree inconnu, assez ancien, est récupérable. Dater un dossier n'est possible
/// que sous Unix.
#[cfg(unix)]
#[gpui::test]
fn cleanup_lists_then_removes_what_was_confirmed(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    project::push_recent(&bench.core, &root).unwrap();
    let home = cx.new(|_| Home::new(bench.core.clone()));
    let events = home_events(&home, cx);
    let plan = |cx: &mut TestAppContext| {
        let root = root.slash();
        home.update(cx, |h, cx| h.plan_cleanup(root, cx));
        wait(cx, "plan de nettoyage", |_| events.borrow_mut().pop())
    };
    assert!(matches!(plan(cx), Heard::Nothing));

    let orphan = root.join(".ideuh/worktrees/reste");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("fichier"), vec![0u8; 10_000]).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::open(&orphan)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let Heard::Planned(confirmed) = plan(cx) else {
        panic!("rien à nettoyer");
    };
    assert_eq!(confirmed.items.len(), 1);
    assert_eq!(confirmed.items[0].label, ".ideuh/worktrees/reste");
    // Rien n'est supprimé avant la confirmation.
    assert!(orphan.exists());

    home.update(cx, |h, cx| h.cleanup(confirmed, cx));
    let done = wait(cx, "nettoyage", |_| events.borrow_mut().pop());
    assert!(matches!(done, Heard::Cleaned(0)));
    assert!(!orphan.exists() && root.is_dir());
}

/// La barre des onglets, le dock d'un projet puis les cartes de l'accueil se dessinent.
#[gpui::test]
fn draws_the_dock_and_the_measured_projects(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    std::fs::write(root.join("main.rs"), b"fn main() {}").unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::init(&bench.state, cx);
        crate::ui::open_main_window(bench.state.clone(), Default::default(), cx);
    });
    wait(cx, "fenêtre", |cx| (cx.windows().len() == 1).then_some(()));
    bench.open(&root, cx);
    cx.run_until_parked();
    bench.state.update(cx, |s, cx| s.new_tab(cx));
    wait(cx, "accueil", |cx| {
        cx.executor().advance_clock(home::POLL);
        let count = bench.state.read_with(cx, |s, _| s.tabs().tabs.len());
        (count == 2).then_some(())
    });
    // Le temps que les mesures arrivent et que les barres se dessinent.
    for _ in 0..40 {
        cx.executor().advance_clock(home::POLL);
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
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
        let editor = cx.new(|cx| EditorView::new(workspace.clone(), window, cx));
        let explorer =
            cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
        // C'est lui qui déplace les fichiers.
        let refactor =
            cx.new(|cx| RefactorView::new(workspace.clone(), editor.clone(), window, cx));
        views = Some((explorer.clone(), editor, refactor));
        gpui_component::Root::new(explorer, window, cx)
    });
    let (explorer, editor, _refactor) = views.unwrap();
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
    explorer.update(cx, |e, cx| e.rename(at("src"), "lib".into(), cx));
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

// ---------------------------------------------------------------------------
// Fermeture protégée
// ---------------------------------------------------------------------------

/// Attend la fermeture refusée et la rend.
fn refused(bench: &Bench, cx: &mut TestAppContext) -> Closing {
    wait(cx, "fermeture refusée", |cx| {
        bench.state.read_with(cx, |s, _| s.closing().cloned())
    })
}

#[test]
fn closing_is_refused_only_while_a_project_works() {
    let project = |integration| ProjectActivity {
        root: PathBuf::from("/p"),
        graphs: Vec::new(),
        verifications: Vec::new(),
        integration,
        merge: false,
        planning: false,
    };
    let target = CloseTarget::Application;
    // Des terminaux seuls ne retiennent pas la fermeture ici.
    let idle = vec![project(false)];
    assert!(super::closing::decide(target.clone(), idle, vec!["vim".into()]).is_none());
    let busy = vec![project(false), project(true)];
    let closing = super::closing::decide(target, busy, Vec::new()).unwrap();
    assert_eq!(closing.phase, ClosePhase::Choosing);
    assert_eq!(closing.projects.len(), 1);
}

/// Fermer l'application regarde les graphes de tout le processus : les tests qui en font tourner
/// un passent l'un après l'autre, sinon chacun verrait celui de l'autre.
fn one_running_graph_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Le cas visé : le projet affiché n'a rien en cours, un autre onglet fait tourner un graphe.
#[gpui::test]
fn the_window_stays_open_while_a_hidden_tab_runs_a_graph(cx: &mut TestAppContext) {
    let _alone = one_running_graph_at_a_time();
    let mut bench = Bench::new(cx);
    let (busy, shown) = (bench.folder("occupe"), bench.folder("affiche"));
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::init(&bench.state, cx);
        crate::ui::open_main_window(bench.state.clone(), Default::default(), cx);
    });
    wait(cx, "fenêtre", |cx| (cx.windows().len() == 1).then_some(()));
    let hidden = bench.open(&busy, cx).read_with(cx, |w, _| w.id().clone());
    bench.open(&shown, cx);
    let graph = scheduler::test_running(&busy);

    let window = cx.windows()[0];
    let mut view = VisualTestContext::from_window(window, cx);
    assert!(!view.simulate_close(), "la croix a fermé la fenêtre");
    let closing = refused(&bench, cx);
    assert_eq!(closing.target, CloseTarget::Application);
    assert_eq!(closing.projects.len(), 1);
    assert_eq!(closing.projects[0].root, busy);
    assert_eq!(cx.windows().len(), 1);

    // Forcer demande une confirmation : sans elle, rien ne se ferme.
    bench.state.update(cx, |s, cx| s.force_close(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);

    // Aller à l'onglet concerné.
    bench
        .state
        .update(cx, |s, cx| s.go_to_busy(busy.clone(), cx));
    wait(cx, "onglet occupé", |_| {
        (tabs::list(&bench.core).active == hidden).then_some(())
    });
    assert!(bench.state.read_with(cx, |s, _| s.closing().is_none()));

    // Mettre en pause puis quitter : la fenêtre attend que plus rien ne tourne.
    bench
        .state
        .update(cx, |s, cx| s.request_close(CloseTarget::Application, cx));
    refused(&bench, cx);
    bench.state.update(cx, |s, cx| s.pause_and_close(cx));
    for _ in 0..20 {
        cx.executor().advance_clock(closing::POLL);
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(cx.windows().len(), 1);
    let phase = bench
        .state
        .read_with(cx, |s, _| s.closing().map(|c| c.phase));
    assert_eq!(phase, Some(ClosePhase::Pausing));
    drop(graph);
    wait(cx, "fenêtre fermée", |cx| {
        cx.executor().advance_clock(closing::POLL);
        cx.windows().is_empty().then_some(())
    });
}

#[gpui::test]
fn a_tab_running_a_graph_only_closes_on_confirmation(cx: &mut TestAppContext) {
    let _alone = one_running_graph_at_a_time();
    let mut bench = Bench::new(cx);
    let (busy, shown) = (bench.folder("occupe"), bench.folder("affiche"));
    let hidden = bench.open(&busy, cx).read_with(cx, |w, _| w.id().clone());
    let other = bench.open(&shown, cx).read_with(cx, |w, _| w.id().clone());
    let _graph = scheduler::test_running(&busy);

    // Le graphe du voisin ne retient pas cet onglet-ci.
    bench.state.update(cx, |s, cx| s.close_tab(other, cx));
    wait(cx, "onglet fermé", |_| {
        (tabs::list(&bench.core).tabs.len() == 1).then_some(())
    });

    bench
        .state
        .update(cx, |s, cx| s.close_tab(hidden.clone(), cx));
    assert_eq!(refused(&bench, cx).target, CloseTarget::Tab(hidden));
    assert_eq!(tabs::roots(&bench.core), std::slice::from_ref(&busy));

    bench.state.update(cx, |s, cx| {
        s.ask_force(true, cx);
        s.force_close(cx);
    });
    wait(cx, "onglet fermé de force", |_| {
        tabs::roots(&bench.core).is_empty().then_some(())
    });
    // Le graphe continue sans onglet : la fenêtre reste protégée.
    bench
        .state
        .update(cx, |s, cx| s.request_close(CloseTarget::Application, cx));
    assert_eq!(refused(&bench, cx).projects[0].root, busy);
}

/// Une version vient d'être installée : le redémarrage demande l'accord avant d'arrêter un terminal
/// occupé, attend les graphes, et ne relance rien si l'utilisateur renonce puis quitte.
#[cfg(unix)]
#[gpui::test]
fn restarting_to_update_goes_through_the_protected_close(cx: &mut TestAppContext) {
    use ideuh_core::updater::Restart;
    let _alone = one_running_graph_at_a_time();
    let mut bench = Bench::new(cx);
    let root = bench.folder("projet");
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::init(&bench.state, cx);
        crate::ui::open_main_window(bench.state.clone(), Default::default(), cx);
    });
    wait(cx, "fenêtre", |cx| (cx.windows().len() == 1).then_some(()));
    let id = bench.open(&root, cx).read_with(cx, |w, _| w.id().clone());
    let sleep = ideuh_core::pty::SpawnRequest {
        program: Some("sleep".into()),
        args: vec!["600".into()],
        cwd: root.slash(),
        cols: 80,
        rows: 24,
        env: Vec::new(),
        shell_command: None,
    };
    let (output, _events) = std::sync::mpsc::channel();
    ideuh_core::pty::spawn(&bench.core, sleep, std::sync::Arc::new(output), &id).unwrap();
    wait(cx, "terminal occupé", |_| {
        (bench.core.pty.busy(&id) == ["sleep"]).then_some(())
    });
    let next = bench.state.read_with(cx, |s, _| s.next.clone());

    // Installée, la version demande à redémarrer : le terminal retient, l'utilisateur renonce.
    let restart = Restart::AppImage("/nouvelle.AppImage".into());
    bench
        .state
        .update(cx, |s, cx| s.update_installed("9.9.9".into(), restart, cx));
    wait(cx, "confirmation", |cx| asked(cx).then_some(()));
    cx.simulate_keystrokes(cx.windows()[0], "escape");
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(next.borrow().is_none());
    assert!(!bench.core.pty.busy(&id).is_empty());

    // Un graphe en cours : refusé, terminal cité.
    let graph = scheduler::test_running(&root);
    bench.state.update(cx, |s, cx| s.restart_to_update(cx));
    let closing = refused(&bench, cx);
    assert_eq!(closing.target, CloseTarget::Restart);
    assert_eq!(closing.terminals, ["sleep"]);
    assert!(next.borrow().is_none());
    bench.state.update(cx, |s, cx| s.cancel_close(cx));
    drop(graph);

    // Accepté : la fenêtre se ferme et la nouvelle version partira à la sortie.
    bench.state.update(cx, |s, cx| s.restart_to_update(cx));
    wait(cx, "confirmation", |cx| asked(cx).then_some(()));
    // Redémarrer coupe le terminal : le focus est sur Annuler, l'accord se choisit.
    cx.simulate_keystrokes(cx.windows()[0], "tab enter");
    wait(cx, "fenêtre fermée", |cx| {
        cx.windows().is_empty().then_some(())
    });
    assert!(matches!(&*next.borrow(), Some(Restart::AppImage(_))));
}

/// Un build de test n'a pas d'AppImage : ni configuration, ni recherche, ni installation.
#[gpui::test]
fn a_local_build_offers_no_update(cx: &mut TestAppContext) {
    let bench = Bench::new(cx);
    super::updates::configure(&bench.core);
    if cfg!(not(windows)) {
        assert!(bench.core.update_config().is_none());
        assert!(!bench.state.read_with(cx, |s, _| s.can_update()));
    }
    bench.state.update(cx, |s, cx| s.install_update(cx));
    let phase = bench.state.read_with(cx, |s, _| s.update_phase().clone());
    assert!(matches!(phase, super::UpdatePhase::Idle));
}

/// Question MCP sur un projet sans onglet : elle attend l'utilisateur, puis se referme à
/// l'expiration ou à sa réponse.
#[gpui::test]
fn an_mcp_question_waits_for_the_user(cx: &mut TestAppContext) {
    let bench = Bench::new(cx);
    let root = bench.base.path().join("sans-onglet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();

    let ask = |id| question::Ask {
        id,
        question: question::Question::LocalChanges {
            files: vec!["a.txt".into()],
        },
        timeout: 900,
    };
    for id in [4242, 4243] {
        tabs::emit_project(&bench.core, &root, ProjectEvent::McpAsk(ask(id)));
    }
    cx.run_until_parked();
    let ids = |cx: &mut TestAppContext| -> Vec<u64> {
        let state = bench.state.clone();
        state.read_with(cx, |s, _| s.asks().iter().map(|a| a.ask.id).collect())
    };
    assert_eq!(ids(cx), [4242, 4243]);

    let expired = ProjectEvent::McpExpired { id: 4242 };
    tabs::emit_project(&bench.core, &root, expired);
    cx.run_until_parked();
    assert_eq!(ids(cx), [4243]);

    bench
        .state
        .update(cx, |state, cx| state.answer_ask(4243, false, cx));
    assert!(ids(cx).is_empty());
}

#[gpui::test]
fn the_unsaved_files_of_every_tab_are_gathered_for_the_power_off(cx: &mut TestAppContext) {
    let mut bench = Bench::new(cx);
    let a = bench.folder("a");
    let b = bench.folder("b");
    let first = bench.open(&a, cx);
    let second = bench.open(&b, cx);
    first.update(cx, |w, _| w.set_unsaved(vec![a.join("x.md")]));
    second.update(cx, |w, _| w.set_unsaved(vec![b.join("y.md")]));
    let gathered = bench
        .state
        .read_with(cx, |s, cx| s.unsaved(&CloseTarget::Application, cx));
    let mut expected = vec![a.join("x.md"), b.join("y.md")];
    expected.sort();
    assert_eq!(gathered, expected);
}

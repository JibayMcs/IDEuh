//! La boîte « Orchestrer » de bout en bout dans une fenêtre sans affichage, sur un dépôt
//! temporaire, avec un faux Claude : planifier, annuler, replanifier, statistiques et modèles.
#![cfg(unix)]

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};
use gpui_component::Root;
use ideuh_core::assistants::AssistantRegistry;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::orchestrator::planner::is_planning;
use ideuh_core::platform::Canonicalize;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tabs;

use super::*;
use crate::app::{self, AppState, CloseTarget};
use crate::ui;
use crate::ui::graph::GraphView;
use crate::ui::main_window::MainWindow;

/// Répond comme `claude -p --output-format json` ; ne répond pas aux objectifs « zzz-attendre ».
const FAKE: &str = r###"#!/bin/sh
prompt=$(cat)
case "$prompt" in *zzz-attendre*) echo $$ > "$0.pid"; exec sleep 60 ;; esac
title=Premier
case "$prompt" in *"## Remarques de l'utilisateur"*) title=Revu ;; esac
cat <<JSON
{"is_error":false,"total_cost_usd":0.5,"usage":{"input_tokens":1200,"output_tokens":300},
"structured_output":{"title":"$title","summary":"","tasks":[{"id":"t1","title":"A","goal":"Faire A",
"kind":"agent","depends":[],"paths":["a.ts"],"locks":[],"acceptance":["ok"],"risk":"low"}]}}
JSON
"###;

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

#[test]
fn an_empty_graph_is_named_after_its_first_line() {
    assert_eq!(title_of("Exporter\nen CSV"), "Exporter");
    assert_eq!(title_of(&"é".repeat(200)).chars().count(), TITLE);
    assert_eq!(title_of(""), "");
}

/// Un dépôt temporaire dans la fenêtre du projet, avec le faux Claude ; à lancer avant tout autre
/// usage de `cx`.
struct Bench {
    core: Core,
    state: Entity<AppState>,
    main: Entity<MainWindow>,
    root: PathBuf,
}

fn bench<'a>(base: &Path, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let root = base.join("projet");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonical().unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&root)
        .status();
    assert!(init.unwrap().success());
    let fake = base.join("claude");
    std::fs::write(&fake, FAKE).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut settings = Settings::default();
    settings.analysis.index = false;
    settings.terminal.shell = "/bin/sh".into();
    settings.claude.binary = fake.to_string_lossy().into_owned();
    let paths = AppPaths::under(base);
    let (core, requests) = app::core(paths, SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        // Jamais le fichier de l'utilisateur.
        state.update(cx, |state, _| {
            state.set_settings_file(base.join("settings.toml"))
        });
        ui::init(&state, cx);
        state
    });
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let (slot, state) = (slot.clone(), state.clone());
        move |window, cx| {
            let view = cx.new(|cx| MainWindow::new(state, window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let main = slot.borrow_mut().take().unwrap();
    let bench = Bench {
        core,
        state,
        main,
        root,
    };
    (bench, cx)
}

/// Fermer l'onglet, ou l'application, pendant une planification demande confirmation, puis arrête
/// le Planner.
fn closing_stops_the_planner(application: bool, cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = bench(base.path(), cx);
    let Bench {
        core,
        state,
        main,
        root,
    } = bench;
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let dialog = project.read_with(cx, |p, _| p.orchestrate().clone());
    cx.update(|window, cx| dialog.update(cx, |d, cx| d.open(window, cx)));
    wait(cx, "boîte prête", |cx| {
        dialog.read_with(cx, |d, cx| d.ready(cx).then_some(()))
    });
    cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.objective
                .update(cx, |input, cx| input.set_value("zzz-attendre", window, cx));
            d.submit(cx);
        });
    });
    // Compté dès la demande, avant même le lancement du processus.
    assert!(is_planning(&root));
    let pid: i32 = wait(cx, "Planner lancé", |_| {
        let text = std::fs::read_to_string(base.path().join("claude.pid")).ok()?;
        text.trim().parse().ok()
    });
    // SAFETY: le signal 0 ne fait que vérifier que le processus existe.
    let alive = || unsafe { libc::kill(pid, 0) == 0 };
    assert!(alive());

    let target = if application {
        CloseTarget::Application
    } else {
        CloseTarget::Tab(tab)
    };
    state.update(cx, |s, cx| s.request_close(target.clone(), cx));
    let closing = wait(cx, "fermeture refusée", |cx| {
        state.read_with(cx, |s, _| s.closing().cloned())
    });
    assert_eq!(closing.target, target);
    assert!(
        closing
            .projects
            .iter()
            .any(|p| p.root == root && p.planning)
    );
    assert!(alive() && tabs::roots(&core).contains(&root));

    state.update(cx, |s, cx| {
        s.ask_force(true, cx);
        s.force_close(cx);
    });
    wait(cx, "Planner arrêté", |_| {
        (!alive() && !is_planning(&root)).then_some(())
    });
    if application {
        wait(cx, "fenêtre fermée", |cx| {
            let all: &mut TestAppContext = cx;
            all.update(|cx| cx.windows().is_empty()).then_some(())
        });
    } else {
        wait(cx, "onglet fermé", |_| {
            tabs::roots(&core).is_empty().then_some(())
        });
    }
    remove_sessions(&root);
}

#[gpui::test]
fn closing_a_project_stops_its_planner(cx: &mut TestAppContext) {
    closing_stops_the_planner(false, cx);
}

#[gpui::test]
fn closing_the_application_stops_the_planner(cx: &mut TestAppContext) {
    closing_stops_the_planner(true, cx);
}

fn remove_sessions(root: &Path) {
    for assistant in AssistantRegistry::shared().iter() {
        if let Some(dir) = assistant.sessions_dir(root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[gpui::test]
fn goals_become_a_graph(cx: &mut TestAppContext) {
    let base = tempfile::tempdir().unwrap();
    let (bench, cx) = bench(base.path(), cx);
    let Bench {
        core, main, root, ..
    } = bench;
    let tab = tabs::open_folder(&core, Some(&root)).unwrap();
    let project = wait(cx, "volets", |cx| {
        main.read_with(cx, |main, _| main.project_view(&tab))
    });
    let (center, dialog) =
        project.read_with(cx, |p, _| (p.center().clone(), p.orchestrate().clone()));
    let planner = center.read_with(cx, |c, _| c.planner().clone());
    let shown = |cx: &mut VisualTestContext| dialog.read_with(cx, |d, _| d.is_open());
    let active = |cx: &mut VisualTestContext, title: &str| -> Option<Entity<GraphView>> {
        let graph = center.read_with(cx, |c, _| c.active().cloned())?;
        let found = graph.read_with(cx, |g, _| g.board().map(|b| b.graph().title == title));
        (found == Some(true)).then_some(graph)
    };
    let write = |cx: &mut VisualTestContext, text: &str| {
        cx.update(|window, cx| {
            let objective = dialog.read(cx).objective.clone();
            objective.update(cx, |input, cx| input.set_value(text, window, cx));
        });
    };

    // Le raccourci ouvre la boîte, Échap la ferme.
    cx.simulate_keystrokes("ctrl-shift-o");
    assert!(shown(cx));
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx));
    cx.simulate_keystrokes("ctrl-shift-o");
    wait(cx, "boîte prête", |cx| {
        dialog.read_with(cx, |d, cx| {
            (d.ready(cx) && !d.templates().is_empty()).then_some(())
        })
    });

    // Annulé : rien n'est créé, la boîte et les objectifs restent.
    write(cx, "zzz-attendre");
    dialog.update(cx, |d, cx| d.submit(cx));
    assert!(planner.read_with(cx, |p, _| p.busy()));
    planner.update(cx, Planner::cancel);
    wait(cx, "annulation", |cx| {
        planner.read_with(cx, |p, _| (!p.busy()).then_some(()))
    });
    assert!(shown(cx) && center.read_with(cx, |c, _| c.active().is_none()));
    assert_eq!(dialog.read_with(cx, |d, cx| d.text(cx)), "zzz-attendre");

    // Planifié : le graphe s'ouvre, la boîte se ferme, le modèle choisi est retenu.
    write(cx, "Un objectif");
    dialog.update(cx, |d, cx| {
        d.model = "sonnet".into();
        d.submit(cx);
    });
    let graph = wait(cx, "graphe planifié", |cx| active(cx, "Premier"));
    assert!(!shown(cx));
    wait(cx, "modèle retenu", |_| {
        let model = local_store::planner_model(&core).unwrap();
        (model.as_deref() == Some("sonnet")).then_some(())
    });

    // Replanifié : verrouillé pendant ce temps, puis remplacé.
    graph.update(cx, |g, cx| g.replan("Plus court", cx));
    cx.run_until_parked();
    graph.read_with(cx, |g, cx| {
        let replanning = planner.read(cx).replanning(g.id());
        assert_eq!(g.board().unwrap().read_only(), replanning);
    });
    wait(cx, "graphe revu", |cx| active(cx, "Revu"));
    assert!(!graph.read_with(cx, |g, _| g.board().unwrap().read_only()));

    // Statistiques : les deux appels au Planner, pas celui qui a été annulé.
    wait(cx, "statistiques", |cx| {
        graph.read_with(cx, |g, _| {
            let stats = g.stats_for_test()?;
            let planner = (stats.planner_cost_usd - 1.).abs() < 1e-9;
            (stats.calls == 2 && planner && stats.input_tokens == 2400).then_some(())
        })
    });
    graph.update(cx, GraphView::toggle_stats_for_test);
    cx.run_until_parked();

    // Enregistré comme modèle, puis repris : le graphe s'ouvre en édition.
    graph.update(cx, |g, cx| {
        g.save_template("Mon flux", "", Scope::Project, cx)
    });
    let file = root.join(".ideuh/templates/mon-flux.json");
    wait(cx, "modèle enregistré", |_| file.exists().then_some(()));
    let own = |cx: &mut VisualTestContext| {
        dialog.read_with(cx, |d, _| {
            let mut templates = d.templates().iter();
            templates.any(|t| t.scope == Scope::Project && t.id == "mon-flux")
        })
    };
    cx.simulate_keystrokes("ctrl-shift-o");
    wait(cx, "modèle proposé", |cx| {
        (own(cx) && dialog.read_with(cx, |d, cx| d.ready(cx))).then_some(())
    });
    cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.create_from("mon-flux".into(), Scope::Project, window, cx);
        });
    });
    let copy = wait(cx, "graphe du modèle", |cx| active(cx, "Mon flux"));
    assert!(copy != graph && !shown(cx));
    assert!(copy.read_with(cx, |g, _| g.board().unwrap().editing()));

    // Supprimé.
    cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.delete("mon-flux".into(), Scope::Project, window, cx);
        });
    });
    wait(cx, "modèle supprimé", |cx| (!own(cx)).then_some(()));
    assert!(!file.exists());
    remove_sessions(&root);
}

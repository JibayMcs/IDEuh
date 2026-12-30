//! Premier lancement après la version Tauri : son `local-storage.json`, fabriqué ici au format écrit
//! par `src/lib`, est repris sans rien lancer, et ce que la version native a déjà enregistré gagne.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use ideuh_core::core::Core;
use ideuh_core::graph_model::edit::blank_node;
use ideuh_core::orchestrator::NodeKind;
use ideuh_core::orchestrator::store::create_graph;
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::Settings;
use ideuh_core::tasks::{self, Autonomy, NewTask, TaskInfo};
use ideuh_core::{handoff, local_store};
use serde_json::{Value, json};

use super::arrangement::Arrangement;
use super::tests::{Bench, arrangement, wait, window_with};
use super::{View, WorkspaceView};
use crate::ui::markdown::{Mode, mode};
use crate::ui::tasks::form::Form;

const FIRST: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const SECOND: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const GONE: &str = "aaaaaaaa-0000-4000-8000-000000000003";

struct Project {
    _base: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    name: String,
    graph: i64,
    task: TaskInfo,
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// Projet avec un commit, deux conversations, une tâche et un graphe.
fn project() -> Project {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonical().unwrap();
    let root = base.join("projet");
    std::fs::create_dir_all(root.join("src/ui")).unwrap();
    for file in ["src/a.rs", "src/ui/b.rs"] {
        std::fs::write(root.join(file), "un\n").unwrap();
    }
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    std::fs::write(root.join(".gitignore"), ".ideuh/\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "base"]);
    let index = root.join(".ideuh/conversations");
    std::fs::create_dir_all(&index).unwrap();
    let session = |id: &str, title: &str| json!({ "id": id, "title": title, "createdAt": "2026-01-09T00:00:00Z" });
    let sessions = [session(FIRST, "Première"), session(SECOND, "Seconde")];
    let content = json!({ "version": 1, "sessions": sessions }).to_string();
    std::fs::write(index.join("index.json"), content).unwrap();
    let mut node = blank_node(NodeKind::Agent, "agent", "agent", None, "").task;
    node.goal = "Faire".into();
    let graph = create_graph(&root, "Essai", "", &[node]).unwrap().graph.id;
    let task = NewTask {
        title: "Tâche".into(),
        prompt: String::new(),
        base: None,
        model: None,
        autonomy: Autonomy::Auto,
        executor: None,
        repo: None,
        paths: vec![],
    };
    let task = tasks::create(&root, task).unwrap().task;
    Project {
        name: root.slash(),
        _base: temp,
        base,
        root,
        graph,
        task,
    }
}

impl Project {
    /// Fichier de la version Tauri, dans le dossier de données de [`window_with`].
    fn store(&self) -> PathBuf {
        self.base.join("data").join(local_store::FILE)
    }

    fn write_store(&self, content: &str) {
        std::fs::create_dir_all(self.store().parent().unwrap()).unwrap();
        std::fs::write(self.store(), content).unwrap();
    }

    fn entries(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.store()).unwrap()).unwrap()
    }

    fn session(&self) -> Value {
        let entries = self.entries();
        let key = format!("ideuh.session:{}", self.name);
        serde_json::from_str(entries[&key].as_str().unwrap()).unwrap()
    }

    fn tauri(&self) -> Value {
        let (root, graph) = (&self.name, self.graph);
        let commit = git(&self.root, &["rev-parse", "HEAD"]);
        let task_file = format!("{}/a.txt", self.task.worktree);
        let a = format!("{root}/src/a.rs");
        let gone = format!("{root}/src/parti.rs");
        let tab =
            |id: String, kind: &str, path: &str| json!({ "id": id, "kind": kind, "path": path });
        let session = json!({
            "tabs": [
                tab(format!("file:{a}"), "file", &a),
                tab(format!("graph:{graph}"), "graph", &graph.to_string()),
                tab("graph:9999".into(), "graph", "9999"),
                tab(format!("diff:{a}"), "diff", &a),
                tab(format!("diff:{gone}"), "diff", &gone),
                tab(format!("file:{gone}"), "file", &gone),
                { "id": format!("review:{FIRST}:{a}"), "kind": "review", "path": a, "conv": FIRST },
                { "id": format!("review:{GONE}:{a}"), "kind": "review", "path": a, "conv": GONE },
                { "id": format!("commit:{commit}:{a}"), "kind": "commit", "path": a, "rev": commit },
                { "id": format!("task:{task_file}"), "kind": "task", "path": task_file,
                  "task": self.task.id, "rev": self.task.base_sha },
                // Plus en conflit.
                tab(format!("merge:{a}"), "merge", &a),
                tab("web:w1".into(), "web", "w1"),
            ],
            "activeTab": format!("graph:{graph}"),
            "claudeTabs": [FIRST, GONE, SECOND, self.task.session_id],
            "activeClaude": SECOND,
            "terminals": 2,
            "expanded": [root, format!("{root}/src"), format!("{root}/src/ui"), format!("{root}/vieux")],
            "recentFiles": [a],
            "webPages": [{ "id": "w1", "url": "https://exemple.fr/", "placement": "tab" }],
        });
        let view = json!({
            "cards": { format!("{root}#{graph}#agent"): { "open": true } },
            "sections": {},
            "panels": {},
            "graphs": { format!("{root}#{graph}"): {
                "look": { "dir": "tb", "edges": "curve", "spacing": "normal", "files": true }
            } },
        });
        let layout = json!({
            "left": 333, "right": 400, "bottom": 240,
            "showLeft": true, "showRight": true, "showBottom": true, "showCenter": true,
            "zones": { "left": ["files", "changes"], "right": ["claude"], "bottom": ["terminal"] },
            "hidden": { "changes": true }, "collapsed": {}, "weights": {},
        });
        json!({
            format!("ideuh.session:{root}"): session.to_string(),
            "ideuh.graphView": view.to_string(),
            "ideuh.layout": layout.to_string(),
            "ideuh.recentCommands": "[\"Affichage: Fichiers\"]",
            "ideuh.markdownMode": "split",
            "ideuh.changesFilter": "on",
            "ideuh.plannerModel": "opus",
            "ideuh.taskAutonomy": "edits",
            "ideuh.plugin.demo": "{\"compteur\":3}",
        })
    }

    /// Lance l'application et ouvre le projet. Tout assistant lancé laisserait une trace.
    fn launch<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (
        Bench,
        Core,
        Entity<WorkspaceView>,
        &'a mut VisualTestContext,
    ) {
        let script = self.base.join("assistant");
        let trace = self.trace();
        let body = format!("#!/bin/sh\necho \"$@\" >> '{}'\n", trace.display());
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = Settings::default();
        settings.claude.binary = script.slash();
        let (bench, cx) = window_with(&self.base, settings, cx);
        let core = bench.state.read_with(cx, |state, _| state.core().clone());
        let view = bench.open(&self.root, cx);
        (bench, core, view, cx)
    }

    fn trace(&self) -> PathBuf {
        self.base.join("lancements")
    }
}

/// Attend que les onglets de conversations soient revenus.
fn sessions(
    view: &Entity<WorkspaceView>,
    count: usize,
    cx: &mut VisualTestContext,
) -> Vec<(String, String, bool)> {
    let panel = view.read_with(cx, |v, _| v.terminals().clone());
    wait(cx, "conversations retrouvées", |cx| {
        let found = panel.read_with(cx, |p, cx| p.sessions(cx));
        (found.len() == count).then_some(found)
    })
}

fn kinds(session: &Value) -> Vec<String> {
    let tabs = session["tabs"].as_array().unwrap().iter();
    tabs.map(|tab| tab["kind"].as_str().unwrap().into())
        .collect()
}

#[gpui::test]
fn the_work_of_the_tauri_version_comes_back(cx: &mut TestAppContext) {
    let project = project();
    let store = project.tauri();
    project.write_store(&store.to_string());
    let (_bench, core, view, cx) = project.launch(cx);

    // Conversations et session de tâche : leurs onglets, arrêtés ; celle qui a disparu, non.
    let found = sessions(&view, 3, cx);
    let expected = [
        (FIRST.to_string(), "Première".to_string(), true),
        (SECOND.to_string(), "Seconde".to_string(), true),
        (project.task.session_id.clone(), "Tâche".to_string(), true),
    ];
    assert_eq!(found, expected);
    let panel = view.read_with(cx, |v, _| v.terminals().clone());
    let active = panel.read_with(cx, |p, _| p.active_session().map(String::from));
    assert_eq!(active.as_deref(), Some(SECOND));
    assert_eq!(panel.read_with(cx, |p, _| p.tab_count()), 5);

    // Onglets du centre, le graphe affiché, dans la présentation qu'il avait.
    let center = view.read_with(cx, |v, _| v.center().clone());
    let keys = wait(cx, "onglets du centre", |cx| {
        let keys = center.read_with(cx, |c, _| c.page_keys());
        (!keys.is_empty()).then_some(keys)
    });
    let a = format!("{}/src/a.rs", project.name);
    let commit = git(&project.root, &["rev-parse", "HEAD"]);
    let expected = [
        format!("diff:{a}"),
        format!("review:{FIRST}:{a}"),
        format!("commit:{a}@{commit}"),
        format!("task:{}/a.txt", project.task.worktree),
    ];
    assert_eq!(keys, expected);
    let graph = center.read_with(cx, |c, _| c.active().cloned()).unwrap();
    let (vertical, open) = wait(cx, "graphe lu", |cx| {
        graph.read_with(cx, |g, _| {
            let board = g.board()?;
            Some((board.look().vertical, board.is_open("agent")))
        })
    });
    assert_eq!(graph.read_with(cx, |g, _| g.id()), project.graph);
    assert!(vertical && open);

    // Dossiers dépliés, fichiers, disposition.
    let explorer = view.read_with(cx, |v, _| v.explorer().clone());
    let name = &project.name;
    let dirs = [
        name.clone(),
        format!("{name}/src"),
        format!("{name}/src/ui"),
    ];
    wait(cx, "dossiers dépliés", |cx| {
        explorer.read_with(cx, |e, _| {
            let tree = e.tree()?;
            let shown = tree.position(&format!("{name}/src/ui/b.rs")).is_some();
            (tree.expanded() == dirs && shown).then_some(())
        })
    });
    let editor = view.read_with(cx, |v, _| v.editor().clone());
    assert!(editor.read_with(cx, |e, _| e.has_files()));
    let recents = view.read_with(cx, |v, _| v.recents().clone());
    let recent = recents.read_with(cx, |r, _| r.relative(&project.root));
    assert_eq!(recent, ["src/a.rs"]);
    let panels = arrangement(&view, cx);
    assert_eq!(panels.left.size, 333.);
    assert!(panels.is_hidden(View::Changes) && panels.is_shown(View::Terminal));

    // Réglages d'affichage.
    wait(cx, "mode Markdown", |cx| {
        cx.update(|_, cx| (mode(cx) == Mode::Split).then_some(()))
    });
    let workspace = view.read_with(cx, |v, _| v.workspace().clone());
    let form = cx.update(|window, cx| cx.new(|cx| Form::new(&workspace, window, cx)));
    wait(cx, "autonomie de la dernière tâche", |cx| {
        form.read_with(cx, |f, _| (f.autonomy() == Autonomy::Edits).then_some(()))
    });

    // Rien n'a été lancé : ni session dans un terminal, ni assistant.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    assert!(handoff::open_sessions(&core).is_empty());
    let trace = std::fs::read_to_string(project.trace()).unwrap_or_default();
    // Demander sa version à l'assistant ne consomme rien.
    let started = |line: &&str| *line != "--version";
    assert_eq!(trace.lines().find(started), None);

    // Un onglet fermé l'est aussi dans la session, qui garde ce qui n'est pas montré ici.
    let closed = project.task.session_id.clone();
    panel.update_in(cx, |p, window, cx| p.close_session(&closed, window, cx));
    center.update_in(cx, |c, window, cx| c.close_active(window, cx));
    wait(cx, "session enregistrée", |_| {
        let session = project.session();
        let open = session["claudeTabs"] == json!([FIRST, SECOND]);
        (open && !kinds(&session).contains(&"graph".into())).then_some(())
    });
    let session = project.session();
    assert_eq!(session["activeClaude"], SECOND);
    assert!(kinds(&session).contains(&"web".into()));
    assert_eq!(session["webPages"][0]["id"], "w1");
    let after = project.entries();
    for key in [
        "ideuh.plugin.demo",
        "ideuh.layout",
        "ideuh.graphView",
        "ideuh.plannerModel",
    ] {
        assert_eq!(after[key], store[key], "{key}");
    }
    core.pty.kill_all();
}

#[gpui::test]
fn what_the_native_version_saved_wins(cx: &mut TestAppContext) {
    let project = project();
    project.write_store(&project.tauri().to_string());
    // Disposition et vue du graphe déjà enregistrées par la version native.
    let layout = project.base.join(ideuh_core::layout::FILE);
    let mut own = Arrangement::default();
    own.left.size = 260.;
    let native = json!({ "native": serde_json::to_value(own).unwrap() });
    std::fs::write(&layout, native.to_string()).unwrap();
    let created = {
        let db = ideuh_core::orchestrator::store::list_graphs(&project.root).unwrap();
        db.iter()
            .find(|g| g.id == project.graph)
            .unwrap()
            .created_at
    };
    let config = project.base.join("config");
    let file = crate::ui::graph::view_file(&config, &project.name, project.graph);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let saved = json!({ "createdAt": created, "look": { "step": true } }).to_string();
    std::fs::write(&file, &saved).unwrap();

    let (_bench, core, view, cx) = project.launch(cx);
    assert_eq!(arrangement(&view, cx).left.size, 260.);
    let center = view.read_with(cx, |v, _| v.center().clone());
    let graph = wait(cx, "graphe rouvert", |cx| {
        center.read_with(cx, |c, _| c.active().cloned())
    });
    let look = wait(cx, "graphe lu", |cx| {
        graph.read_with(cx, |g, _| Some(g.board()?.look()))
    });
    assert!(look.step && !look.vertical);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
    core.pty.kill_all();
}

/// Absent, tronqué, ou fait de clés inconnues : le projet s'ouvre, et rien n'est perdu.
#[gpui::test]
fn a_missing_or_damaged_store_does_not_prevent_the_launch(cx: &mut TestAppContext) {
    let project = project();
    let cut = &project.tauri().to_string()[..200];
    project.write_store(cut);
    let (_bench, core, view, cx) = project.launch(cx);
    let explorer = view.read_with(cx, |v, _| v.explorer().clone());
    let src = format!("{}/src", project.name);
    wait(cx, "racine lue", |cx| {
        explorer.read_with(cx, |e, _| e.tree()?.position(&src).map(|_| ()))
    });
    wait(cx, "terminal ouvert", |cx| {
        let panel = view.read_with(cx, |v, _| v.terminals().clone());
        panel.read_with(cx, |p, _| (p.tab_count() == 1).then_some(()))
    });
    wait(cx, "fichier repris", |_| {
        (local_store::terminals(&core, &project.name).ok()? == Some(1)).then_some(())
    });
    let aside = project.store().with_extension("illisible-1.json");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), cut);
    core.pty.kill_all();
}

#[gpui::test]
fn unknown_keys_survive_the_launch(cx: &mut TestAppContext) {
    let project = project();
    let store = json!({ "ideuh.futur": "x", "ideuh.layout": "{abîmé", "ideuh.markdownMode": 4, "ideuh.session:/autre": "[1]" });
    project.write_store(&store.to_string());
    let (_bench, core, view, cx) = project.launch(cx);
    wait(cx, "terminal ouvert", |cx| {
        let panel = view.read_with(cx, |v, _| v.terminals().clone());
        panel.read_with(cx, |p, _| (p.tab_count() == 1).then_some(()))
    });
    local_store::save_task_autonomy(&core, local_store::Autonomy::Auto).unwrap();
    let after = project.entries();
    for (key, value) in store.as_object().unwrap() {
        assert_eq!(&after[key], value, "{key}");
    }
    core.pty.kill_all();
}

/// La session illisible du projet est copiée à côté, puis réenregistrée.
#[gpui::test]
fn an_unreadable_session_is_saved_again(cx: &mut TestAppContext) {
    let project = project();
    let key = format!("ideuh.session:{}", project.name);
    let store = json!({ "ideuh.futur": "x", key: "{abîmée" }).to_string();
    project.write_store(&store);
    let (_bench, core, _view, cx) = project.launch(cx);
    wait(cx, "session réenregistrée", |_| {
        (local_store::terminals(&core, &project.name).ok()? == Some(1)).then_some(())
    });
    let aside = project.store().with_extension("illisible-1.json");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), store);
    assert!(!project.store().with_extension("illisible-2.json").exists());
    assert_eq!(project.entries()["ideuh.futur"], "x");
    core.pty.kill_all();
}

/// Au-delà de 32 conversations, les suivantes n'ont pas d'onglet mais restent dans la session.
#[gpui::test]
fn conversations_beyond_the_tab_limit_stay_saved(cx: &mut TestAppContext) {
    let project = project();
    let ids: Vec<String> = (0..35)
        .map(|n| format!("bbbbbbbb-0000-4000-8000-{n:012}"))
        .collect();
    let session =
        |id: &String| json!({ "id": id, "title": id, "createdAt": "2026-01-09T00:00:00Z" });
    let index = json!({ "version": 1, "sessions": ids.iter().map(session).collect::<Vec<_>>() });
    let file = project.root.join(".ideuh/conversations/index.json");
    std::fs::write(file, index.to_string()).unwrap();
    let key = format!("ideuh.session:{}", project.name);
    let saved = json!({ "claudeTabs": ids, "activeClaude": ids[0] }).to_string();
    project.write_store(&json!({ key: saved }).to_string());

    let (_bench, core, view, cx) = project.launch(cx);
    sessions(&view, 32, cx);
    let panel = view.read_with(cx, |v, _| v.terminals().clone());
    // Une avec onglet, puis une sans : toutes deux supprimées.
    for closed in [&ids[1], &ids[33]] {
        panel.update_in(cx, |p, window, cx| p.close_session(closed, window, cx));
    }
    let mut left = ids.clone();
    left.remove(33);
    left.remove(1);
    wait(cx, "session enregistrée", |_| {
        (project.session()["claudeTabs"] == json!(left)).then_some(())
    });
    assert_eq!(panel.read_with(cx, |p, cx| p.sessions(cx).len()), 31);
    core.pty.kill_all();
}

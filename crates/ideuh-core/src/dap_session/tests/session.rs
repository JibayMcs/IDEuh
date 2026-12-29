//! Sessions complètes sur l'adaptateur factice.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::{Fake, System, Ui, config, wait};
use crate::core::executor::block_on;
use crate::dap_session::{Breakpoint, ConsoleText, DebugEvent, DebugSession, DebugStatus};

fn session(system: System) -> (DebugSession, Arc<System>, Arc<Ui>) {
    let (system, ui) = (Arc::new(system), Arc::new(Ui::default()));
    let session = DebugSession::new("/p", "fr", system.clone(), ui.clone());
    (session, system, ui)
}

fn texts(session: &DebugSession) -> Vec<ConsoleText> {
    session.with_state(|s| s.console.iter().map(|l| l.text.clone()).collect())
}

fn raw(text: &str) -> ConsoleText {
    ConsoleText::Raw(text.into())
}

fn status(session: &DebugSession) -> DebugStatus {
    session.with_state(|s| s.status)
}

/// Adaptateur arrêté sur `source`, avec une pile, une portée et des variables.
fn program(adapter: &Fake, source: &str) {
    adapter.result("threads", json!({ "threads": [{ "id": 7, "name": "main" }] }));
    adapter.result(
        "stackTrace",
        json!({ "stackFrames": [
            { "id": 1, "name": "externe", "source": { "path": "/absent/glue.cs" }, "line": 3, "column": 1 },
            { "id": 2, "name": "main", "source": { "path": source }, "line": 12, "column": 5 },
        ] }),
    );
    adapter.result(
        "scopes",
        json!({ "scopes": [{ "name": "Locals", "variablesReference": 10 }] }),
    );
    adapter.result(
        "variables",
        json!({ "variables": [{ "name": "n", "value": "4", "type": "i32", "variablesReference": 0 }] }),
    );
    adapter.result("evaluate", json!({ "result": "5" }));
}

#[test]
fn debugs_a_rust_program_from_launch_to_stop() {
    let source = std::env::temp_dir().join(format!("ideuh-dap-{}.rs", uuid::Uuid::new_v4()));
    std::fs::write(&source, "fn main() {}\n").unwrap();
    let path = source.to_str().unwrap().to_string();

    let adapter = Fake::new(json!({ "supportsConditionalBreakpoints": true }));
    program(&adapter, &path);
    let mut system = System::new(adapter.clone());
    system.breakpoints.insert(path.clone(), vec![12]);
    let (session, system, ui) = session(system);

    block_on(session.start(config("cargo run --bin x -- a"))).unwrap();
    assert_eq!(status(&session), DebugStatus::Running);
    assert_eq!(system.calls(), ["cargo build --bin x", "launch codelldb"]);
    assert_eq!(
        adapter.commands(),
        [
            "initialize",
            "launch",
            "setBreakpoints",
            "setExceptionBreakpoints",
            "configurationDone"
        ]
    );
    assert_eq!(adapter.args("initialize")[0]["adapterID"], "lldb");
    assert_eq!(adapter.args("launch")[0]["program"], "/p/target/debug/x");
    assert_eq!(
        adapter.args("setBreakpoints")[0]["breakpoints"],
        json!([{ "line": 12 }])
    );
    assert_eq!(adapter.args("setBreakpoints")[0]["lines"], json!([12]));

    // Changements de points d'arrêt en cours de session.
    block_on(session.set_breakpoint(
        &path,
        Breakpoint {
            line: 20,
            condition: Some("n > 3".into()),
            hit_condition: Some("2".into()),
            ..Breakpoint::default()
        },
    ));
    // La condition est gérée par l'adaptateur, pas le nombre de passages.
    assert_eq!(
        adapter.args("setBreakpoints")[1]["breakpoints"],
        json!([{ "line": 12 }, { "line": 20, "condition": "n > 3" }])
    );
    assert!(texts(&session).contains(&ConsoleText::ConditionIgnored {
        path: path.clone(),
        line: 20
    }));
    block_on(session.toggle_breakpoint(&path, 12));
    assert_eq!(adapter.args("setBreakpoints")[2]["lines"], json!([20]));
    // Le miroir lu par l'interface reçoit la liste complète après chaque changement.
    let saved = system.saved.lock().unwrap().last().cloned();
    assert_eq!(saved, Some(BTreeMap::from([(path.clone(), vec![20])])));

    // Arrêt : fils, pile, portées, variables.
    adapter.event("output", json!({ "category": "stderr", "output": "attention\n" }));
    adapter.event("output", json!({ "category": "telemetry", "output": "non" }));
    adapter.event("stopped", json!({ "threadId": 7, "reason": "breakpoint" }));
    wait("variables", || session.with_state(|s| s.children.contains_key(&10)));
    session.with_state(|s| {
        assert_eq!(s.status, DebugStatus::Stopped);
        assert_eq!((s.thread_id, s.threads[0].name.as_str()), (Some(7), "main"));
        // La source absente du disque n'est pas ouvrable ; le premier cadre ouvrable est choisi.
        assert_eq!(s.frames[0].path, None);
        assert_eq!(s.frame_id, Some(2));
        assert_eq!(s.current, Some((path.clone(), 12)));
        assert_eq!(s.scopes[0].name, "Locals");
        assert_eq!(s.children[&10][0].value, "4");
        assert_eq!(s.children[&10][0].type_name.as_deref(), Some("i32"));
    });
    assert!(ui.events.lock().unwrap().contains(&DebugEvent::Reveal {
        path: path.clone(),
        line: 12
    }));
    assert!(texts(&session).contains(&raw("attention")));
    assert!(!texts(&session).contains(&raw("non")));
    assert!(texts(&session).contains(&ConsoleText::Stopped {
        reason: "breakpoint".into()
    }));
    session.collapse(10);
    assert!(session.with_state(|s| s.children.is_empty()));
    block_on(session.expand(10));
    assert_eq!(adapter.args("variables").len(), 2);

    block_on(session.evaluate("n + 1"));
    assert_eq!(
        adapter.args("evaluate")[0],
        json!({ "expression": "n + 1", "context": "watch", "frameId": 2 })
    );
    assert!(texts(&session).ends_with(&[raw("n + 1"), raw("5")]));

    // Pas à pas et reprise : la pile disparaît même sans événement `continued`.
    for (count, step) in ["next", "stepIn", "stepOut", "continue"].into_iter().enumerate() {
        adapter.event("stopped", json!({ "threadId": 7, "reason": "step" }));
        wait("arrêt", || session.with_state(|s| s.children.contains_key(&10)));
        block_on(async {
            match count {
                0 => session.step_over().await,
                1 => session.step_in().await,
                2 => session.step_out().await,
                _ => session.resume().await,
            }
        });
        assert_eq!(adapter.args(step), [json!({ "threadId": 7 })]);
        session.with_state(|s| {
            assert_eq!(s.status, DebugStatus::Running);
            assert!(s.frames.is_empty() && s.current.is_none());
        });
    }
    block_on(session.pause());
    assert_eq!(adapter.args("pause"), [json!({ "threadId": 7 })]);
    assert_eq!(status(&session), DebugStatus::Running);
    adapter.failure("pause", "impossible ici");
    block_on(session.pause());
    assert!(texts(&session).contains(&raw("impossible ici")));

    adapter.event("exited", json!({ "exitCode": 0 }));
    adapter.event("terminated", Value::Null);
    wait("fin", || status(&session) == DebugStatus::Idle);
    assert_eq!(adapter.args("disconnect"), [json!({ "terminateDebuggee": true })]);
    assert!(adapter.stopped());
    assert!(texts(&session).ends_with(&[ConsoleText::Exited { code: Some(0) }, ConsoleText::Ended]));

    block_on(session.evaluate("n"));
    assert_eq!(texts(&session).last(), Some(&ConsoleText::NoSession));
    std::fs::remove_file(source).unwrap();
}

#[test]
fn a_javascript_program_lives_in_a_child_session() {
    let adapter = Fake::new(json!({}));
    let mut system = System::new(adapter.clone());
    system.breakpoints.insert("/p/a.js".into(), vec![2]);
    let (session, system, _ui) = session(system);

    // Le parent ne rend `launch` qu'après sa configuration ; le programme n'est pas encore là.
    block_on(session.start(config("npm run dev"))).unwrap();
    assert_eq!(status(&session), DebugStatus::Starting);
    assert_eq!(system.calls(), ["launch js-debug"]);
    assert_eq!(adapter.args("launch")[0]["runtimeExecutable"], "/n/bin/npm");

    adapter.say(json!({ "type": "request", "command": "runInTerminal", "arguments": {} }));
    adapter.say(json!({
        "type": "request",
        "command": "startDebugging",
        "arguments": { "request": "attach", "configuration": { "type": "pwa-node", "__pendingTargetId": "1" } },
    }));
    let child = adapter.child(0);
    wait("programme lancé", || status(&session) == DebugStatus::Running);
    assert_eq!(
        child.args("attach"),
        [json!({ "type": "pwa-node", "__pendingTargetId": "1", "request": "attach" })]
    );
    assert_eq!(child.args("setBreakpoints")[0]["lines"], json!([2]));
    wait("réponses inverses", || {
        adapter.all().iter().filter(|m| m["type"] == "response").count() == 2
    });
    let replies: Vec<(Value, Value)> = adapter
        .all()
        .into_iter()
        .filter(|m| m["type"] == "response")
        .map(|m| (m["command"].clone(), m["success"].clone()))
        .collect();
    assert!(replies.contains(&(json!("runInTerminal"), json!(false))));
    assert!(replies.contains(&(json!("startDebugging"), json!(true))));

    // Les arrêts du parent sont ignorés, ceux de l'enfant suivis.
    adapter.event("stopped", json!({ "threadId": 1 }));
    assert_eq!(status(&session), DebugStatus::Running);
    child.result("threads", json!({ "threads": [{ "id": 3, "name": "node" }] }));
    child.event("stopped", json!({ "reason": "pause" }));
    wait("pile demandée à l'enfant", || !child.args("stackTrace").is_empty());
    assert_eq!(child.args("stackTrace")[0]["threadId"], 3);
    child.event("continued", json!({ "threadId": 3 }));
    assert_eq!(status(&session), DebugStatus::Running);

    block_on(session.toggle_breakpoint("/p/a.js", 2));
    assert_eq!(child.args("setBreakpoints").last().unwrap()["lines"], json!([]));
    assert_eq!(adapter.args("setBreakpoints").len(), 2);

    block_on(session.stop());
    assert_eq!(status(&session), DebugStatus::Idle);
    assert_eq!(child.args("disconnect").len(), 1);
    assert_eq!(adapter.args("disconnect").len(), 1);
    assert!(child.stopped() && adapter.stopped());
}

#[test]
fn dotnet_builds_then_launches_and_restarts() {
    let adapter = Fake::new(json!({}));
    let (session, system, _ui) = session(System::new(adapter.clone()));
    block_on(session.start(config("dotnet run -p Outil.csproj -- a"))).unwrap();
    assert_eq!(system.calls(), ["dotnet build Outil.csproj", "launch netcoredbg"]);
    assert_eq!(adapter.args("launch")[0]["program"], "/p/Outil.dll");

    block_on(session.restart()).unwrap();
    assert_eq!(status(&session), DebugStatus::Running);
    assert_eq!(adapter.args("launch").len(), 2);
    assert_eq!(adapter.args("disconnect").len(), 1);
    block_on(session.stop());

    block_on(session.start(config("godot --path ."))).unwrap();
    assert_eq!(adapter.args("launch")[2]["program"], "/h/.local/bin/godot");
}

#[test]
fn an_adapter_that_dies_ends_the_session() {
    let adapter = Fake::new(json!({}));
    let (session, _system, _ui) = session(System::new(adapter.clone()));
    block_on(session.start(config("cargo run"))).unwrap();
    adapter.emit(crate::dap::DapEvent::Exit { code: Some(1) });
    wait("fin", || status(&session) == DebugStatus::Idle);
    assert!(adapter.args("disconnect").is_empty());

    // Mort pendant le lancement : l'erreur est rendue, pas avalée par l'arrêt qui suit.
    *adapter.dies_on.lock().unwrap() = Some("launch");
    assert!(block_on(session.start(config("cargo run"))).is_err());
    assert_eq!(status(&session), DebugStatus::Idle);
    assert!(texts(&session).contains(&raw("session de débogage terminée")));
}

#[test]
fn failures_and_refusals_leave_the_session_idle() {
    let adapter = Fake::new(json!({}));
    let (session, system, ui) = session(System::new(adapter.clone()));

    assert!(block_on(session.start(config("make"))).is_err());

    *system.build_error.lock().unwrap() = Some("compilation en échec".into());
    assert!(block_on(session.start(config("cargo run"))).is_err());
    assert_eq!(status(&session), DebugStatus::Idle);
    assert!(texts(&session).contains(&raw("compilation en échec")));
    *system.build_error.lock().unwrap() = None;

    adapter.failure("launch", "programme introuvable");
    assert!(block_on(session.start(config("cargo run"))).is_err());
    assert_eq!(status(&session), DebugStatus::Idle);
    assert!(adapter.stopped());
    assert!(texts(&session).contains(&raw("programme introuvable")));

    system.installed.store(false, Ordering::Release);
    ui.refuse.store(true, Ordering::Release);
    let before = system.calls().len();
    block_on(session.start(config("cargo run"))).unwrap();
    assert_eq!(status(&session), DebugStatus::Idle);
    assert_eq!(system.calls().len(), before);

    ui.refuse.store(false, Ordering::Release);
    adapter.replies.lock().unwrap().clear();
    block_on(session.start(config("cargo run"))).unwrap();
    assert_eq!(system.calls()[before], "install codelldb");
    assert_eq!(status(&session), DebugStatus::Running);
}

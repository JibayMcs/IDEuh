//! Cas du choix de l'adaptateur et des arguments de lancement.

use std::collections::BTreeMap;

use serde_json::json;

use super::config;
use crate::dap::DotnetOutput;
use crate::dap_session::launch::{
    Adapter, CargoPlan, DotnetPlan, LaunchContext, adapter_for, cargo_plan, dotnet_plan, launch_args, pick_assembly,
    split_command,
};

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn splits_a_command() {
    assert_eq!(
        split_command(r#"cargo run --bin outil -- "un argument" 'b c' """#),
        words(&["cargo", "run", "--bin", "outil", "--", "un argument", "b c", ""])
    );
}

#[test]
fn chooses_the_adapter() {
    let adapter = |command| adapter_for(&config(command));
    assert_eq!(adapter("cargo run --bin x"), Some(Adapter::CodeLldb));
    assert_eq!(adapter("cargo test"), Some(Adapter::CodeLldb));
    assert_eq!(adapter("cargo build"), None);
    assert_eq!(adapter("pnpm run dev"), Some(Adapter::JsDebug));
    assert_eq!(adapter("make build"), None);
    assert_eq!(
        adapter("dotnet build Aera.sln -v quiet && godot --path ."),
        Some(Adapter::NetCoreDbg)
    );
    assert_eq!(
        adapter("/opt/Godot_v4.7-stable_mono --path ."),
        Some(Adapter::NetCoreDbg)
    );
    assert_eq!(adapter("dotnet run --project src/Outil"), Some(Adapter::NetCoreDbg));
    assert_eq!(adapter("dotnet test"), None);
    assert_eq!(adapter("make && godot --path ."), None);
}

#[test]
fn prepares_a_godot_game_or_a_dotnet_program() {
    assert_eq!(
        dotnet_plan("dotnet build Aera.sln -v quiet --nologo && godot --path . -- --workshop"),
        Some(DotnetPlan {
            build: Some(words(&["build", "Aera.sln"])),
            host: Some("godot".into()),
            project: None,
            args: words(&["--path", ".", "--", "--workshop"]),
        })
    );
    assert_eq!(
        dotnet_plan("godot --path ."),
        Some(DotnetPlan {
            build: None,
            host: Some("godot".into()),
            project: None,
            args: words(&["--path", "."]),
        })
    );
    assert_eq!(
        dotnet_plan("dotnet run -p src/Outil/Outil.csproj -c Release --no-restore -- a b"),
        Some(DotnetPlan {
            build: Some(words(&["build", "src/Outil/Outil.csproj", "-c", "Release"])),
            host: None,
            project: Some("src/Outil/Outil.csproj".into()),
            args: words(&["a", "b"]),
        })
    );
    let outputs: Vec<DotnetOutput> = ["Lib", "Outil", "Tests"]
        .iter()
        .map(|name| DotnetOutput {
            project: name.to_string(),
            path: format!("/p/{name}.dll"),
        })
        .collect();
    assert_eq!(pick_assembly(&outputs, "src/Outil/Outil.csproj"), Some("/p/Outil.dll"));
    assert_eq!(pick_assembly(&outputs, ""), Some("/p/Tests.dll"));
    assert_eq!(pick_assembly(&[], ""), None);
}

#[test]
fn prepares_the_rust_build() {
    assert_eq!(
        cargo_plan("cargo run --bin outil -- --verbose"),
        Some(CargoPlan {
            build: words(&["build", "--bin", "outil"]),
            args: words(&["--verbose"]),
        })
    );
    assert_eq!(
        cargo_plan("cargo test parse --release"),
        Some(CargoPlan {
            build: words(&["test", "--no-run", "--release"]),
            args: words(&["parse"]),
        })
    );
    // `--message-format` saisi par l'utilisateur est retiré : IDEuh ajoute le sien à la compilation.
    assert_eq!(
        cargo_plan("cargo run --message-format=short --bin outil --message-format json -- --verbose"),
        Some(CargoPlan {
            build: words(&["build", "--bin", "outil"]),
            args: words(&["--verbose"]),
        })
    );
    assert_eq!(
        cargo_plan("cargo test --message-format=human parse"),
        Some(CargoPlan {
            build: words(&["test", "--no-run"]),
            args: words(&["parse"]),
        })
    );
}

#[test]
fn builds_the_launch_request() {
    let context = LaunchContext {
        cwd: "/p".into(),
        ..LaunchContext::default()
    };
    let rust = launch_args(
        &config("cargo run --bin outil -- a"),
        Adapter::CodeLldb,
        &LaunchContext {
            program: Some("/p/target/x".into()),
            ..context.clone()
        },
    );
    assert_eq!(
        (&rust["type"], &rust["program"], &rust["args"], &rust["cwd"]),
        (&json!("lldb"), &json!("/p/target/x"), &json!(["a"]), &json!("/p"))
    );

    let js = launch_args(
        &config("npm run dev"),
        Adapter::JsDebug,
        &LaunchContext {
            node_bin: Some("/n/bin".into()),
            path: Some("/n/bin:/usr/bin".into()),
            ..context.clone()
        },
    );
    assert_eq!(js["type"], "pwa-node");
    assert_eq!(js["runtimeExecutable"], "/n/bin/npm");
    assert_eq!(js["runtimeArgs"], json!(["run", "dev"]));
    assert_eq!(js["env"], json!({ "PATH": "/n/bin:/usr/bin" }));

    let godot = launch_args(
        &config("dotnet build A.sln && godot --path ."),
        Adapter::NetCoreDbg,
        &LaunchContext {
            program: Some("/h/.local/bin/godot".into()),
            ..context.clone()
        },
    );
    assert_eq!(godot["type"], "coreclr");
    assert_eq!(godot["program"], "/h/.local/bin/godot");
    assert_eq!(godot["args"], json!(["--path", "."]));
    assert_eq!(godot["cwd"], "/p");

    let pnpm = launch_args(
        &config("pnpm run dev"),
        Adapter::JsDebug,
        &LaunchContext {
            node_bin: Some("/n/bin".into()),
            ..context
        },
    );
    assert_eq!(pnpm["runtimeExecutable"], "pnpm");
    assert_eq!(pnpm["env"], json!(BTreeMap::<String, String>::new()));
}

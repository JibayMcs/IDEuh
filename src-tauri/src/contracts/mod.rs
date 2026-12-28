//! Contrats figés d'IDEuh : ce que d'autres processus voient et que la version native devra
//! reproduire à l'identique. Chaque contrat est comparé à un instantané versionné de
//! `tests/contracts/` (voir son README). Ces tests sont dans la bibliothèque pour être lancés
//! par `cargo test --lib`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::platform::Slash;
use crate::project::{Launch, is_cli_mode, launch_of};
use crate::{hooks, mcp};

/// Variable qui réécrit les instantanés au lieu de les comparer.
const UPDATE_ENV: &str = "IDEUH_UPDATE_CONTRACTS";

/// Premier écart entre l'instantané et la valeur obtenue : où, attendu, obtenu.
fn difference(expected: &Value, actual: &Value, at: &str) -> Option<String> {
    let absent = |v: Option<&Value>| v.map_or("(absent)".into(), Value::to_string);
    let child = |e: Option<&Value>, a: Option<&Value>, at: String| match (e, a) {
        (Some(e), Some(a)) => difference(e, a, &at),
        _ => Some(format!("{at}\n  instantané : {}\n  obtenu : {}", absent(e), absent(a))),
    };
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => e
            .keys()
            .chain(a.keys().filter(|k| !e.contains_key(*k)))
            .find_map(|k| child(e.get(k), a.get(k), format!("{at}.{k}"))),
        (Value::Array(e), Value::Array(a)) => {
            (0..e.len().max(a.len())).find_map(|i| child(e.get(i), a.get(i), format!("{at}[{i}]")))
        }
        _ if expected == actual => None,
        _ => Some(format!("{at}\n  instantané : {expected}\n  obtenu : {actual}")),
    }
}

/// Compare `actual` à l'instantané `tests/contracts/<name>`.
fn check(name: &str, actual: &Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contracts").join(name);
    let help = format!(
        "Si le changement est voulu, mettez l'instantané à jour puis relisez le diff :\n  \
         {UPDATE_ENV}=1 cargo test --lib contracts\n(voir src-tauri/tests/contracts/README.md)"
    );
    if std::env::var(UPDATE_ENV).is_ok_and(|v| v == "1") {
        let text = serde_json::to_string_pretty(actual).unwrap() + "\n";
        std::fs::write(&path, text).unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("instantané illisible {} : {e}\n{help}", path.display()));
    let expected: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("instantané invalide {} : {e}\n{help}", path.display()));
    if let Some(diff) = difference(&expected, actual, "$") {
        panic!("contrat rompu ({name}) en {diff}\n{help}");
    }
}

#[test]
fn mcp_tools_list() {
    check("mcp-tools.json", &mcp::tools_list());
}

#[test]
fn instance_announcement() {
    let base = std::env::temp_dir().join(format!("ideuh-contract-{}", uuid::Uuid::new_v4()));
    let roots = [PathBuf::from("/projets/demo"), PathBuf::from("/projets/api")];
    let socket = Path::new("/run/user/1000/ideuh-4242.sock");
    mcp::write_announcement(&base, &mcp::Instance::new(4242, socket, &roots));
    let files: Vec<String> = std::fs::read_dir(&base)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let content = std::fs::read_to_string(base.join("4242.json")).unwrap();
    crate::test_util::remove_dir(base);
    let registry = mcp::registry_dir();
    let relative = registry.strip_prefix(crate::platform::runtime_dir()).unwrap();
    check(
        "instance.json",
        &json!({
            "directory": format!("<runtime_dir>/{}", relative.slash()),
            "files": files,
            "content": serde_json::from_str::<Value>(&content).unwrap(),
        }),
    );
}

#[test]
fn claude_mcp_config() {
    let config = |libs: Option<&str>| {
        mcp::config_of(
            Path::new("/opt/ideuh"),
            Path::new("/projets/demo"),
            Path::new("/run/user/1000/ideuh-4242.sock"),
            libs.map(str::to_string),
        )
    };
    let parsed = |c: &str| serde_json::from_str::<Value>(c).unwrap();
    check(
        "mcp-config.json",
        &json!({
            "claude": parsed(&config(None)),
            "claudeAppImage": parsed(&config(Some("/tmp/.mount_ideuh/usr/lib"))),
            "codex": mcp::codex_args_of(&config(None)),
            "claudeMcpRemove": mcp::INSTALL_REMOVE_ARGS,
            "claudeMcpAdd": mcp::install_add_args("/usr/local/bin/ideuh"),
            "environment": [
                "IDEUH_PROJECT",
                hooks::SOCKET_ENV,
                hooks::DENY_ENV,
                hooks::ALLOW_MCP_ENV,
            ],
        }),
    );
}

#[test]
fn cli_modes_do_not_start_the_interface() {
    let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let launch = |a: &[&str]| launch_of(argv(a).into_iter());
    for (args, expected) in [
        (&["ideuh", "--hook"][..], Launch::Hook),
        (&["ideuh", "--mcp"], Launch::Mcp),
        (&["ideuh", "--install", "php"], Launch::Install("php".into())),
        (&["ideuh", "--install"], Launch::Install(String::new())),
    ] {
        assert_eq!(launch(args), expected, "{args:?}");
        assert!(is_cli_mode(&argv(args)), "{args:?}");
    }
    // Un mode n'est reconnu qu'en premier argument.
    for args in [
        &[][..],
        &["ideuh"],
        &["ideuh", "."],
        &["ideuh", "--verbose"],
        &["ideuh", ".", "--mcp"],
    ] {
        assert_eq!(launch(args), Launch::Interface, "{args:?}");
        assert!(!is_cli_mode(&argv(args)), "{args:?}");
    }
}

/// La comparaison relève bien un schéma modifié, un champ requis en moins ou un outil ajouté.
#[test]
fn difference_reports_schema_changes() {
    let base = json!({ "tools": [{ "name": "a", "inputSchema": {
        "properties": { "id": { "type": "integer" } }, "required": ["id"]
    } }] });
    assert_eq!(difference(&base, &base.clone(), "$"), None);
    let mut typed = base.clone();
    typed["tools"][0]["inputSchema"]["properties"]["id"]["type"] = json!("string");
    let diff = difference(&base, &typed, "$").unwrap();
    assert!(
        diff.starts_with("$.tools[0].inputSchema.properties.id.type\n"),
        "{diff}"
    );
    let mut optional = base.clone();
    optional["tools"][0]["inputSchema"]["required"] = json!([]);
    assert!(difference(&base, &optional, "$").is_some());
    let mut added = base.clone();
    added["tools"].as_array_mut().unwrap().push(json!({ "name": "b" }));
    assert!(difference(&base, &added, "$").unwrap().contains("(absent)"));
}

//! Contrats figés d'IDEuh : ce que d'autres processus voient et que la version native devra
//! reproduire à l'identique. Chaque contrat est comparé à un instantané versionné de
//! `tests/contracts/` (voir son README). Ces tests sont dans la bibliothèque pour être lancés
//! par `cargo test --lib`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::assistants::{claude, codex};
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

fn snapshot_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contracts").join(name)
}

fn update_help() -> String {
    format!(
        "Si le changement est voulu, mettez l'instantané à jour puis relisez le diff :\n  \
         {UPDATE_ENV}=1 cargo test -p ideuh-core --lib contracts\n(voir crates/ideuh-core/tests/contracts/README.md)"
    )
}

/// Contenu de l'instantané, ou `None` s'il vient d'être réécrit avec `actual` (mise à jour).
fn snapshot(name: &str, actual: &str) -> Option<String> {
    let path = snapshot_path(name);
    if std::env::var(UPDATE_ENV).is_ok_and(|v| v == "1") {
        std::fs::write(&path, actual).unwrap();
        return None;
    }
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("instantané illisible {} : {e}\n{}", path.display(), update_help()));
    // Git peut convertir les fins de ligne à l'extraction (Windows).
    Some(text.replace("\r\n", "\n"))
}

/// Compare `actual` à l'instantané `tests/contracts/<name>`.
pub(crate) fn check(name: &str, actual: &Value) {
    let Some(text) = snapshot(name, &(serde_json::to_string_pretty(actual).unwrap() + "\n")) else {
        return;
    };
    let path = snapshot_path(name);
    let help = update_help();
    let expected: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("instantané invalide {} : {e}\n{help}", path.display()));
    if let Some(diff) = difference(&expected, actual, "$") {
        panic!("contrat rompu ({name}) en {diff}\n{help}");
    }
}

/// Schéma obtenu après toutes les migrations, tel que SQLite le décrit.
#[test]
fn sqlite_schema() {
    let root = std::env::temp_dir().join(format!("ideuh-contract-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = crate::tasks::open_db(&root).unwrap();
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    let objects: Vec<String> = db
        .prepare("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type, name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    drop(db);
    crate::test_util::remove_dir(root);
    let mut actual = format!("-- Schéma de .ideuh/ideuh.db, user_version = {version}\n");
    for object in objects {
        actual += &format!("\n{object};\n");
    }
    let Some(expected) = snapshot("schema.sql", &actual) else {
        return;
    };
    if expected != actual {
        let line = expected.lines().zip(actual.lines()).take_while(|(e, a)| e == a).count();
        panic!(
            "contrat rompu (schema.sql) à la ligne {}\n  instantané : {}\n  obtenu : {}\n{}",
            line + 1,
            expected.lines().nth(line).unwrap_or("(absent)"),
            actual.lines().nth(line).unwrap_or("(absent)"),
            update_help()
        );
    }
}

#[test]
fn mcp_tools_list() {
    // Sans assistant déclaré : les tests qui en déclarent passent avant ou après.
    let _registry = crate::assistants::registry_lock();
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
        mcp::server_of(
            Path::new("/opt/ideuh"),
            Path::new("/projets/demo"),
            Path::new("/run/user/1000/ideuh-4242.sock"),
            libs.map(str::to_string),
        )
    };
    let parsed = |server: &Value| serde_json::from_str::<Value>(&claude::mcp_config(server)).unwrap();
    check(
        "mcp-config.json",
        &json!({
            "claude": parsed(&config(None)),
            "claudeAppImage": parsed(&config(Some("/tmp/.mount_ideuh/usr/lib"))),
            "codex": codex::mcp_options(&config(None)),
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

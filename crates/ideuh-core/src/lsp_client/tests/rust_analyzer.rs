//! Le vrai rust-analyzer (géré par IDEuh, ou à défaut celui du système) sur un petit projet :
//!
//! ```sh
//! cargo test -p ideuh-core --lib rust_analyzer -- --ignored --nocapture
//! ```

use std::process::Command;

use super::super::client::{ClientHost, ClientOptions};
use super::super::position::{Position, Range, TextEdit};
use super::super::{CoreBackend, FormatOptions, Goto, LanguageServers};
use super::*;
use crate::core::executor::block_on;
use crate::core::testing::Recorder;
use crate::core::{AppPaths, Core, CoreParts, WorkspaceId};
use crate::settings::{Settings, SettingsState};
use crate::toolchain;

const MAIN: &str = "fn main() {\n    let été = \"🦀\"; let n = double(21); println!(\"{été}{n}\");\n}\n\nfn double(x: u32) -> u32 {\nx * 2\n}\n";

/// Attend une condition qui dépend de l'indexation du projet.
#[track_caller]
fn wait_long(what: &str, condition: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(120);
    while !condition() {
        assert!(Instant::now() < limit, "jamais arrivé : {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Chemin du serveur du système s'il fonctionne (le relais de rustup existe même sans le composant).
fn system_server() -> Option<PathBuf> {
    let path = toolchain::find_system("rust-analyzer")?;
    let ok = Command::new(&path).arg("--version").output().ok()?.status.success();
    ok.then_some(path)
}

#[test]
#[ignore = "lance le vrai rust-analyzer"]
fn a_small_project_is_analyzed() {
    let mut settings = Settings::default();
    settings.security.bypass_permissions = true;
    if toolchain::installed_path("rust-analyzer", "").is_err() {
        let Some(path) = system_server() else {
            eprintln!("rust-analyzer absent : rien à vérifier");
            return;
        };
        let rust = settings.lsp.0.get_mut("rust").unwrap();
        rust.use_system = true;
        rust.system_path = path.to_string_lossy().into_owned();
    }
    let base = std::env::temp_dir().join(format!("ideuh-lsp-{}", uuid::Uuid::new_v4()));
    let root = base.join("projet été");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let manifest = "[package]\nname = \"essai\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let main = root.join("src/main.rs");
    std::fs::write(&main, MAIN).unwrap();

    let recorder = Arc::new(Recorder::default());
    let core = Core::new(CoreParts {
        paths: AppPaths::under(&base),
        host: recorder.clone(),
        events: recorder,
        settings: SettingsState::new(settings),
    });
    let editor: Arc<Editor> = Default::default();
    let host: Arc<dyn ClientHost> = editor.clone();
    let backend = Arc::new(CoreBackend::new(core, WorkspaceId::from("essai")));
    let servers = LanguageServers::new(&root, backend, host, ClientOptions::default());
    block_on(servers.start());
    servers.open(&main, "rust", MAIN, true);
    wait_long("serveur prêt", || servers.client_for(&main).is_some());
    let client = servers.client_for(&main).unwrap();
    println!("{:?}, colonnes en {:?}", client.status(), client.encoding());

    // `double`, après un accent et un emoji sur la ligne.
    let line = MAIN.lines().nth(1).unwrap();
    let call = Position::new(1, line.find("double").unwrap() as u32);
    let definition = || {
        block_on(client.goto(Goto::Definition, &main, call))
            .unwrap_or_default()
            .pop()
    };
    wait_long("définition", || definition().is_some());
    let found = definition().unwrap();
    assert_eq!(found.path, main);
    let name = Range::new(Position::new(4, 3), Position::new(4, 9));
    assert_eq!(found.range, name);
    assert!(block_on(client.hover(&main, call)).unwrap().is_some());
    assert_eq!(block_on(client.references(&main, call, true)).unwrap().len(), 2);
    assert_eq!(block_on(client.document_symbols(&main)).unwrap().len(), 2);
    let renamed = block_on(client.rename(&main, call, "twice")).unwrap();
    assert!(!renamed.reaches_beyond(&main) && !renamed.steps.is_empty());
    let options = FormatOptions {
        tab_size: 4,
        insert_spaces: true,
    };
    assert!(!block_on(client.format(&main, options)).unwrap().is_empty());

    // Une frappe avant l'emoji, puis une erreur : le serveur suit le même texte.
    let accent = Position::new(1, line.find("été").unwrap() as u32);
    let argument = line.find("21").unwrap() as u32 + "é".len() as u32;
    let edits = [
        TextEdit {
            range: Range::new(accent, accent),
            new_text: "é".into(),
        },
        TextEdit {
            range: Range::new(Position::new(1, argument), Position::new(1, argument + 2)),
            new_text: "\"é\"".into(),
        },
    ];
    servers.change(&main, &edits);
    let mismatch = Range::new(Position::new(1, argument), Position::new(1, argument + 4));
    wait_long("erreur de type", || {
        client.diagnostics(&main).iter().any(|d| d.range == mismatch)
    });

    block_on(servers.shutdown());
    crate::test_util::remove_dir(&base);
}

//! Frontière avec Tauri : hors de l'adaptateur et des commandes, aucun fichier ne l'importe.
//! Les modules pas encore migrés sont listés dans `tauri_exceptions.txt` ; chacun en sort avec
//! sa migration.

use std::collections::BTreeSet;
use std::path::Path;

use regex::Regex;

const EXCEPTIONS: &str = include_str!("tauri_exceptions.txt");

/// Fichiers qui parlent à Tauri par nature.
fn is_adapter(file: &str) -> bool {
    matches!(file, "lib.rs" | "main.rs" | "adapter.rs") || file.starts_with("commands/")
}

/// Ce fichier utilise-t-il Tauri ou un de ses plugins, commentaires exclus ?
fn uses_tauri(source: &str) -> bool {
    let path = Regex::new(r"\btauri(_\w+)?\s*::|\b(use|extern\s+crate)\s+(::)?tauri(_\w+)?\b").unwrap();
    source
        .lines()
        .map(str::trim_start)
        .filter(|l| !l.starts_with("//"))
        .any(|l| path.is_match(l))
}

fn sources(dir: &Path, base: &Path, out: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, base, out);
        } else if path.extension().is_some_and(|e| e == "rs") && uses_tauri(&std::fs::read_to_string(&path).unwrap()) {
            let rel = path.strip_prefix(base).unwrap();
            out.insert(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[test]
fn core_sans_tauri() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut using = BTreeSet::new();
    sources(&base, &base, &mut using);
    // Ce fichier-ci ne contient que des exemples (test suivant).
    using.retain(|f| !is_adapter(f) && f != "core/boundary.rs");

    let listed: Vec<&str> = EXCEPTIONS.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert!(
        listed.is_sorted_by(|a, b| a < b),
        "tauri_exceptions.txt doit être trié et sans doublon"
    );
    let core: Vec<_> = listed.iter().filter(|f| f.starts_with("core/")).collect();
    assert!(
        core.is_empty(),
        "le dossier core/ n'a droit à aucune exception : {core:?}"
    );

    let new: Vec<_> = using.iter().filter(|f| !listed.contains(&f.as_str())).collect();
    assert!(
        new.is_empty(),
        "ces fichiers importent tauri : passer par Core, Host ou commands/ (voir core/README.md) : {new:?}"
    );
    let done: Vec<_> = listed.iter().filter(|f| !using.contains(**f)).collect();
    assert!(
        done.is_empty(),
        "ces fichiers n'importent plus tauri : les retirer de core/tauri_exceptions.txt : {done:?}"
    );
}

#[test]
fn detects_tauri_paths_only() {
    for code in [
        "use tauri::AppHandle;",
        "    #[tauri::command]",
        "use tauri_plugin_dialog::DialogExt;",
        "use tauri;",
        "fn f(app: &tauri::AppHandle) {}",
    ] {
        assert!(uses_tauri(code), "{code}");
    }
    for code in [
        "// comme tauri::Window",
        "/// `src-tauri/src/x.rs`",
        "let u = \"tauri://localhost/\";",
        "crate::core::boundary::uses_tauri(x)",
    ] {
        assert!(!uses_tauri(code), "{code}");
    }
}

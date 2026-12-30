//! Frontière avec Tauri : `ideuh-core` n'en dépend pas, ni de ses plugins, même indirectement.
//! Aucun fichier du cœur ne peut donc l'importer.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::Value;

/// Une crate de Tauri ou de son interface système (`tauri`, `tauri-plugin-*`, `wry`, `tao`).
fn is_tauri(name: &str) -> bool {
    matches!(name, "tauri" | "wry" | "tao") || name.starts_with("tauri-")
}

/// Graphe résolu par Cargo pour toutes les plateformes, tel que l'espace de travail le construit.
fn metadata() -> Value {
    let output = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version=1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("lancement de cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata : {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("sortie de cargo metadata")
}

/// Crates dont dépend `package` (développement et compilation compris), chacune avec celle qui
/// l'amène.
fn dependencies(metadata: &Value, package: &str) -> BTreeMap<String, String> {
    let text = |v: &Value| v.as_str().expect("chaîne").to_string();
    let names: BTreeMap<String, String> = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .map(|p| (text(&p["id"]), text(&p["name"])))
        .collect();
    let nodes: BTreeMap<String, Vec<String>> = metadata["resolve"]["nodes"]
        .as_array()
        .expect("resolve.nodes")
        .iter()
        .map(|n| {
            let deps = n["dependencies"].as_array().expect("dependencies");
            (text(&n["id"]), deps.iter().map(text).collect())
        })
        .collect();
    let root = names
        .iter()
        .find(|(_, name)| *name == package)
        .expect("crate absente")
        .0;
    let (mut found, mut seen, mut queue) = (BTreeMap::new(), BTreeSet::new(), vec![root]);
    while let Some(id) = queue.pop() {
        for dep in &nodes[id] {
            if seen.insert(dep) {
                found.insert(names[dep].clone(), names[id].clone());
                queue.push(dep);
            }
        }
    }
    found
}

#[test]
fn ideuh_core_ne_depend_pas_de_tauri() {
    let metadata = metadata();
    let core = dependencies(&metadata, "ideuh-core");
    assert!(core.contains_key("git2"), "graphe de dépendances incomplet : {core:?}");
    let forbidden: Vec<_> = core.iter().filter(|(name, _)| is_tauri(name)).collect();
    assert!(
        forbidden.is_empty(),
        "ideuh-core ne doit pas dépendre de Tauri (crate, amenée par) : {forbidden:?}\n\
         Passer par Core et Host (voir core/README.md)."
    );
    // Témoin : la recherche suit bien les dépendances indirectes.
    assert!(core.contains_key("libgit2-sys"));
}

/// L'application et les crates ne lisent, à la compilation comme dans leurs tests, aucun dossier
/// disparu avec la version Tauri, ni les scripts de la racine.
#[test]
fn l_application_et_les_crates_ne_lisent_que_les_dossiers_permis() {
    let needles = [
        // Depuis un fichier source (`include_str!`), puis depuis le dossier d'une crate.
        concat!("../../", "src/"),
        concat!("join(\"../", "src"),
        concat!("../", "src-tauri"),
        concat!("../../", "scripts/"),
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut dirs = vec![root.join("native/src"), root.join("crates")];
    let mut readers = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("sources") {
            let path = entry.expect("sources").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && std::fs::read_to_string(&path).is_ok_and(|text| needles.iter().any(|n| text.contains(n)))
            {
                readers.push(path);
            }
        }
    }
    assert!(readers.is_empty(), "lisent hors des dossiers permis : {readers:?}");
}

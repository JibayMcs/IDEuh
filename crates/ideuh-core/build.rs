//! Liste les traductions de `locales/<langue>/<domaine>.json` (racine du dépôt) pour les embarquer
//! dans le cœur : un nouveau domaine est pris sans toucher au code. Voir `src/i18n/mod.rs`.

use std::fmt::Write;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let locales = manifest.join("../../locales");
    let mut out = String::new();
    for lang in ["fr", "en"] {
        let dir = locales.join(lang);
        println!("cargo::rerun-if-changed={}", dir.display());
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{} : {e}", dir.display()))
            .map(|entry| entry.expect("locales").path())
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        writeln!(out, "const {}: &[(&str, &str)] = &[", lang.to_uppercase()).unwrap();
        for file in files {
            println!("cargo::rerun-if-changed={}", file.display());
            let domain = file.file_stem().and_then(|s| s.to_str()).expect("nom de domaine");
            let path = file.to_str().expect("chemin en UTF-8");
            writeln!(out, "    ({domain:?}, include_str!({path:?})),").unwrap();
        }
        out.push_str("];\n");
    }
    let target = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("locales.rs");
    std::fs::write(target, out).expect("écriture de locales.rs");
}

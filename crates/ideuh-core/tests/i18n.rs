//! Vérifie les traductions : mêmes clés et mêmes paramètres en français et en anglais, et toute clé
//! utilisée par la version native et les crates présente dans `locales/`.
//!
//! Trois façons d'utiliser une clé sont reconnues, hors modules de tests :
//! - un appel `t`, `t_with`, `t_count` ou `translate` avec la clé écrite ;
//! - une clé écrite ailleurs (bras d'un `match`, argument d'une fonction) : une chaîne
//!   « domaine.section.cle » dont la section existe ;
//! - une clé construite (`format!("git.banner.{operation}")`) : au moins une clé y répond. Le
//!   retrait d'une seule variante n'est vu que par les tests du code qui la construit.
//!
//! Les clés que seule la version Tauri utilise ne sont pas des erreurs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

/// Clé « domaine.chemin » → texte.
type Texts = BTreeMap<String, String>;

fn flatten(value: &Value, prefix: &str, out: &mut Texts) {
    match value {
        Value::String(text) => {
            out.insert(prefix.to_string(), text.clone());
        }
        Value::Object(map) => {
            for (key, value) in map {
                flatten(value, &format!("{prefix}.{key}"), out);
            }
        }
        other => panic!("{prefix} : texte attendu, {other} trouvé"),
    }
}

/// Écarts entre les deux langues : clé absente de l'une, paramètres différents.
fn compare(fr: &Texts, en: &Texts) -> Vec<String> {
    let mut errors = Vec::new();
    for (a, texts, b, other) in [("fr", fr, "en", en), ("en", en, "fr", fr)] {
        for key in texts.keys().filter(|key| !other.contains_key(*key)) {
            errors.push(format!("{key} : présente en {a}, absente en {b}"));
        }
    }
    let param = Regex::new(r"\{(\w+)\}").unwrap();
    let params = |text: &str| {
        let mut names: Vec<String> = param.captures_iter(text).map(|c| c[1].to_string()).collect();
        names.sort();
        names.join(",")
    };
    for (key, text) in fr {
        if let Some(other) = en.get(key)
            && params(text) != params(other)
        {
            errors.push(format!(
                "{key} : paramètres différents ({{{}}} / {{{}}})",
                params(text),
                params(other)
            ));
        }
    }
    errors
}

/// Chaînes d'un source Rust, commentaires ignorés, avec leur position (celle du guillemet).
fn literals(code: &str) -> Vec<(usize, &str)> {
    let token = Regex::new(concat!(
        r"(?s)//[^\n]*",
        r"|/\*.*?\*/",
        r##"|\bb?r#"(.*?)"#"##,
        r#"|\bb?r"([^"]*)""#,
        r#"|'(?:\\[^']+|[^\\'])'"#,
        r#"|"((?:\\.|[^"\\])*)""#,
    ))
    .unwrap();
    token
        .captures_iter(code)
        .filter_map(|c| {
            let text = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3))?;
            Some((c.get(0)?.start(), text.as_str()))
        })
        .collect()
}

/// Clés utilisées par `code` et absentes de `keys`.
fn unknown_keys(code: &str, keys: &Texts) -> BTreeSet<String> {
    let shape = Regex::new(r"^[a-z][A-Za-z0-9]*(\.[A-Za-z0-9_-]+)+$").unwrap();
    // La clé est le premier argument, ou le second après la langue.
    let call = Regex::new(r"\b(?:t|t_with|t_count|translate)\(\s*(?:[\w.:()]+\s*,\s*)?$").unwrap();
    let hole = Regex::new(r"\\\{[^}]*\}").unwrap();
    let sections: BTreeSet<&str> = keys
        .keys()
        .flat_map(|key| key.match_indices('.').map(|(i, _)| &key[..i]))
        .collect();
    let known = |key: &str| {
        keys.contains_key(key) || keys.contains_key(&format!("{key}_one")) || keys.contains_key(&format!("{key}_other"))
    };
    literals(code)
        .into_iter()
        .filter(|&(at, text)| {
            let Some((domain, _)) = text.split_once('.') else {
                return false;
            };
            if text.contains('{') {
                // Clé construite : seulement si elle commence par un domaine et n'a pas d'espace.
                if !sections.contains(domain) || text.contains([' ', '/', '\n']) {
                    return false;
                }
                let pattern = hole.replace_all(&regex::escape(text), r"[\w-]+").into_owned();
                let pattern = Regex::new(&format!("^{pattern}(\\.|_one$|_other$|$)"));
                return !pattern.is_ok_and(|p| keys.keys().any(|key| p.is_match(key)));
            }
            if !shape.is_match(text) || known(text) {
                return false;
            }
            let mut start = at.saturating_sub(120);
            while !code.is_char_boundary(start) {
                start -= 1;
            }
            let section = &text[..text.rfind('.').unwrap_or(0)];
            call.is_match(&code[start..at]) || (section != domain && sections.contains(section))
        })
        .map(|(_, text)| text.to_string())
        .collect()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn locale(lang: &str) -> Texts {
    let dir = root().join("locales").join(lang);
    let mut texts = Texts::new();
    for entry in std::fs::read_dir(&dir).expect("locales") {
        let path = entry.expect("locales").path();
        if path.extension().is_some_and(|e| e == "json") {
            let domain = path.file_stem().and_then(|s| s.to_str()).expect("domaine");
            let json = std::fs::read_to_string(&path).expect("traductions");
            flatten(&serde_json::from_str(&json).expect("JSON"), domain, &mut texts);
        }
    }
    texts
}

/// Sources Rust sous `dir`, sans les fichiers de tests.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{} : {e}", dir.display())) {
        let path = entry.expect("sources").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

#[test]
fn les_deux_langues_ont_les_memes_cles_et_parametres() {
    let (fr, en) = (locale("fr"), locale("en"));
    assert!(fr.len() > 500, "traductions incomplètes : {}", fr.len());
    let errors = compare(&fr, &en);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn les_cles_utilisees_existent() {
    let keys = locale("fr");
    let mut files = Vec::new();
    sources(&root().join("native/src"), &mut files);
    for entry in std::fs::read_dir(root().join("crates")).expect("crates") {
        let src = entry.expect("crates").path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    assert!(files.len() > 200, "sources incomplètes : {}", files.len());
    let tests = Regex::new(r"#\[cfg\(test\)\]\s*(pub(\(\w+\))? )?mod \w+ \{").unwrap();
    let mut errors = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("source");
        let code = tests.split(&text).next().unwrap_or_default();
        for key in unknown_keys(code, &keys) {
            errors.push(format!("{} : clé inconnue « {key} »", file.display()));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// La vérification elle-même : elle voit une clé retirée, une langue incomplète et des paramètres
/// qui diffèrent.
#[test]
fn les_ecarts_sont_vus() {
    let texts =
        |entries: &[(&str, &str)]| -> Texts { entries.iter().map(|&(k, v)| (k.to_string(), v.to_string())).collect() };
    let fr = texts(&[("d.s.a", "{n} a"), ("d.s.b_one", "b"), ("d.s.b_other", "b")]);
    assert!(compare(&fr, &fr).is_empty());
    let en = texts(&[("d.s.a", "{m} a"), ("d.s.b_one", "b")]);
    let errors = compare(&fr, &en);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].starts_with("d.s.b_other"), "{errors:?}");
    assert!(errors[1].contains("paramètres différents"), "{errors:?}");

    let code = r##"
        // t("d.commentaire")
        t("d.s.a"); t_count("d.s.b", 2, &[]); format!("d.s.{x}"); let c = '"';
        t_with(
            "d.parti", &[]);
        t(lang, "d.coeur", &[]);
        match x { A => "d.s.indirecte", _ => "fichier.txt" }
        format!("d.absente.{x}");
    "##;
    let unknown: Vec<String> = unknown_keys(code, &fr).into_iter().collect();
    assert_eq!(unknown, ["d.absente.{x}", "d.coeur", "d.parti", "d.s.indirecte"]);
}

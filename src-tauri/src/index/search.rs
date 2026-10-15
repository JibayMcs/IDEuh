//! Recherche dans l'index : correspondance approximative des noms (lettres dans l'ordre,
//! débuts de mots favorisés : `gsd` trouve `getSymbolDefinitions`), et définitions exactes.

use std::collections::HashMap;
use std::path::Path;

use super::{FileEntry, SymbolHit};
use crate::platform::Slash;

/// Minuscule d'un caractère (sans allocation ; seul le premier caractère compte pour les
/// rares minuscules en plusieurs caractères).
fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Score d'un nom pour une requête (déjà en minuscules) ; `None` si les lettres n'y sont
/// pas toutes, dans l'ordre. Plus c'est haut, mieux c'est. Sans allocation : appelé pour
/// chaque symbole du projet.
pub fn score(query: &str, name: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let mut total = 0;
    let mut q = query.chars().peekable();
    let mut prev: Option<char> = None;
    let mut last_match: Option<usize> = None;
    let mut len = 0;
    let mut prefix = true;
    let mut exact = true;
    for (i, c) in name.chars().enumerate() {
        len += 1;
        let lc = lower(c);
        match q.peek() {
            Some(&qc) if qc == lc => {
                q.next();
                // Début de mot : début du nom, après `_`, `-`, `.`, ou minuscule puis majuscule.
                let boundary = match prev {
                    None => true,
                    Some(p) => !p.is_alphanumeric() || (p.is_lowercase() && c.is_uppercase()),
                };
                total += if last_match.is_some_and(|l| l + 1 == i) {
                    8
                } else if boundary {
                    10
                } else {
                    1
                };
                if i == 0 {
                    total += 6;
                }
                last_match = Some(i);
            }
            // Un caractère sauté : ni préfixe ni nom exact.
            Some(_) => {
                prefix = false;
                exact = false;
            }
            None => exact = false,
        }
        prev = Some(c);
    }
    if q.peek().is_some() {
        return None;
    }
    if exact {
        // Même casse : encore mieux.
        return Some(if name == query { 1100 } else { 1000 });
    }
    if prefix {
        total += 40;
    }
    // À score égal, les noms courts d'abord.
    Some(total * 4 - len)
}

fn hit(root: &Path, rel: &str, entry: &FileEntry, symbol: &super::Symbol) -> SymbolHit {
    SymbolHit {
        symbol: symbol.clone(),
        path: root.join(rel).slash(),
        language: entry.lang.clone(),
    }
}

/// Meilleurs symboles pour la requête ; `Conteneur.nom` filtre aussi sur le conteneur.
pub fn search(root: &Path, files: &HashMap<String, FileEntry>, query: &str, limit: usize) -> Vec<SymbolHit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    let (container_q, name_q) = match query.rsplit_once('.') {
        Some((c, n)) if !c.is_empty() => (Some(c.to_string()), n.to_string()),
        _ => (None, query.clone()),
    };
    let mut scored: Vec<(i32, &str, &FileEntry, &super::Symbol)> = Vec::new();
    for (rel, entry) in files {
        for symbol in &entry.symbols {
            let Some(mut s) = score(&name_q, &symbol.name) else {
                continue;
            };
            if let Some(cq) = &container_q {
                match symbol.container.as_deref().and_then(|c| score(cq, c)) {
                    Some(c) => s += c / 2,
                    None => continue,
                }
            }
            // Types d'abord, à score égal.
            if symbol.kind.is_type() {
                s += 3;
            }
            scored.push((s, rel, entry, symbol));
        }
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(b.1))
            .then_with(|| a.3.line.cmp(&b.3.line))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, rel, entry, symbol)| hit(root, rel, entry, symbol))
        .collect()
}

/// Définitions nommées exactement `name` ; celles de `language` d'abord.
pub fn definitions(
    root: &Path,
    files: &HashMap<String, FileEntry>,
    name: &str,
    language: Option<&str>,
) -> Vec<SymbolHit> {
    let mut out: Vec<SymbolHit> = files
        .iter()
        .flat_map(|(rel, entry)| {
            entry
                .symbols
                .iter()
                .filter(|s| &*s.name == name)
                .map(move |s| hit(root, rel, entry, s))
        })
        .collect();
    out.sort_by(|a, b| {
        let other = |h: &SymbolHit| language.is_some_and(|l| l != h.language);
        other(a)
            .cmp(&other(b))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.symbol.line.cmp(&b.symbol.line))
    });
    out.truncate(100);
    out
}

#[cfg(test)]
mod tests {
    use super::super::Symbol;
    use super::*;

    #[test]
    fn scores_names() {
        assert!(score("gsd", "getSymbolDefinitions").is_some());
        assert!(score("xyz", "getSymbolDefinitions").is_none());
        // Exact > préfixe > débuts de mots > lettres éparses.
        let exact = score("main", "Main").unwrap();
        let prefix = score("main", "MainMenu").unwrap();
        let humps = score("mm", "MainMenu").unwrap();
        let scattered = score("mm", "summary").unwrap();
        assert!(exact > prefix, "{exact} {prefix}");
        assert!(humps > scattered, "{humps} {scattered}");
        assert!(score("ready", "_Ready").unwrap() > score("ready", "AlreadyDone").unwrap());
    }

    fn entry(lang: &str, symbols: &[(&str, &str, Option<&str>)]) -> FileEntry {
        FileEntry {
            mtime: 0,
            size: 0,
            lang: lang.into(),
            symbols: symbols
                .iter()
                .enumerate()
                .map(|(i, (name, kind, container))| Symbol {
                    name: (*name).into(),
                    kind: serde_json::from_value(serde_json::json!(kind)).unwrap(),
                    container: container.map(Into::into),
                    line: i as u32 + 1,
                    col: 1,
                    end_col: 2,
                })
                .collect(),
        }
    }

    #[test]
    fn searches_and_finds_definitions() {
        let files = HashMap::from([
            (
                "Main.cs".to_string(),
                entry("csharp", &[("Main", "class", None), ("_Ready", "method", Some("Main"))]),
            ),
            (
                "menu.ts".to_string(),
                entry(
                    "typescript",
                    &[("MainMenu", "class", None), ("ready", "function", None)],
                ),
            ),
        ]);
        let root = Path::new("/p");
        let names = |q: &str| -> Vec<String> {
            search(root, &files, q, 10)
                .into_iter()
                .map(|h| h.symbol.name.to_string())
                .collect()
        };
        assert_eq!(names("main"), ["Main", "MainMenu"]);
        assert_eq!(names("main.rea"), ["_Ready"]);
        assert_eq!(names("ready")[0], "ready");
        let defs = definitions(root, &files, "_Ready", Some("csharp"));
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].path, "/p/Main.cs");
        assert_eq!(defs[0].symbol.container.as_deref(), Some("Main"));
    }
}

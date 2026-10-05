//! Recherche de texte dans les fichiers du projet (Ctrl+Maj+F) : mêmes fichiers que
//! Ctrl+P (.gitignore respecté, fichiers cachés inclus, .git exclu), en parallèle.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use ignore::{WalkBuilder, WalkState};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::guard;

const MAX_MATCHES: usize = 5_000;
const MAX_PER_FILE: usize = 500;
const MAX_FILE_SIZE: u64 = 4 * 1024 * 1024;
/// Longueur maximale de l'extrait de ligne renvoyé.
const PREVIEW: usize = 240;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    pub query: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Motifs de fichiers séparés par des virgules (`*.rs, src/**`) ; vide = tout.
    pub include: String,
    pub exclude: String,
}

/// Une occurrence. Colonnes en unités UTF-16 (celles de Monaco et de JavaScript), 1 = début.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub line: u32,
    pub column: u32,
    pub end_column: u32,
    /// Extrait de la ligne, et position de l'occurrence dans cet extrait.
    pub preview: String,
    pub preview_start: u32,
    pub preview_end: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMatches {
    pub path: String,
    pub rel_path: String,
    pub matches: Vec<SearchMatch>,
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub files: Vec<FileMatches>,
    pub total: usize,
    /// Arrêt à MAX_MATCHES occurrences.
    pub truncated: bool,
    /// Une recherche plus récente a remplacé celle-ci.
    pub cancelled: bool,
}

/// Chaque nouvelle recherche invalide la précédente (frappe au clavier).
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn search_text(root: String, query: SearchQuery, app: AppHandle) -> Result<SearchResult> {
    let root = guard::check(&app, &root)?;
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    blocking(move || search(&root, &query, generation)).await
}

pub fn build_regex(q: &SearchQuery) -> Result<Regex> {
    let pattern = if q.regex {
        q.query.clone()
    } else {
        regex::escape(&q.query)
    };
    let pattern = if q.whole_word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!q.case_sensitive)
        .build()
        .map_err(|e| {
            Error::msg(format!(
                "expression régulière invalide : {}",
                e.to_string().lines().last().unwrap_or("")
            ))
        })
}

fn globs(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').map(str::trim).filter(|g| !g.is_empty())
}

pub fn search(root: &Path, q: &SearchQuery, generation: u64) -> Result<SearchResult> {
    if q.query.is_empty() {
        return Ok(SearchResult::default());
    }
    let re = build_regex(q)?;
    let mut overrides = ignore::overrides::OverrideBuilder::new(root);
    for g in globs(&q.include) {
        overrides
            .add(g)
            .map_err(|e| Error::msg(format!("motif « {g} » : {e}")))?;
    }
    for g in globs(&q.exclude) {
        overrides
            .add(&format!("!{g}"))
            .map_err(|e| Error::msg(format!("motif « {g} » : {e}")))?;
    }
    let overrides = overrides.build().map_err(|e| Error::msg(e.to_string()))?;

    let found = Mutex::new(Vec::new());
    let total = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .overrides(overrides)
        .build_parallel()
        .run(|| {
            let re = re.clone();
            let (found, total, stop) = (&found, &total, &stop);
            Box::new(move |entry| {
                if stop.load(Ordering::Relaxed) || GENERATION.load(Ordering::Relaxed) != generation {
                    stop.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                let Ok(entry) = entry else { return WalkState::Continue };
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    return WalkState::Continue;
                }
                if entry.metadata().is_ok_and(|m| m.len() > MAX_FILE_SIZE) {
                    return WalkState::Continue;
                }
                let Ok(bytes) = std::fs::read(entry.path()) else {
                    return WalkState::Continue;
                };
                if bytes[..bytes.len().min(8192)].contains(&0) {
                    return WalkState::Continue; // binaire
                }
                let text = String::from_utf8_lossy(&bytes);
                let matches = matches_in(&re, &text);
                if !matches.is_empty() {
                    if total.fetch_add(matches.len(), Ordering::Relaxed) + matches.len() >= MAX_MATCHES {
                        stop.store(true, Ordering::Relaxed);
                    }
                    let path = entry.path();
                    found.lock().unwrap().push(FileMatches {
                        path: path.to_string_lossy().into_owned(),
                        rel_path: path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned(),
                        matches,
                    });
                }
                WalkState::Continue
            })
        });

    let cancelled = GENERATION.load(Ordering::SeqCst) != generation;
    let mut files = found.into_inner().unwrap();
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let total = files.iter().map(|f| f.matches.len()).sum();
    Ok(SearchResult {
        files,
        total,
        truncated: !cancelled && stop.load(Ordering::Relaxed),
        cancelled,
    })
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn matches_in(re: &Regex, text: &str) -> Vec<SearchMatch> {
    let mut out = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        for m in re.find_iter(line) {
            if m.start() == m.end() {
                continue; // motif vide (ex. `a*`) : aucune occurrence utile
            }
            // Extrait : la ligne entière si elle est courte, sinon une fenêtre autour.
            let (from, to) = if line.len() <= PREVIEW {
                (0, line.len())
            } else {
                let mut from = m.start().saturating_sub(PREVIEW / 3);
                while !line.is_char_boundary(from) {
                    from -= 1;
                }
                let mut to = (from + PREVIEW).max(m.end()).min(line.len());
                while !line.is_char_boundary(to) {
                    to += 1;
                }
                (from, to)
            };
            let lead = line[from..to].len() - line[from..to].trim_start().len();
            let preview = line[from + lead..to].trim_end();
            let in_preview = |b: usize| utf16_len(&line[from + lead..b.max(from + lead)]);
            out.push(SearchMatch {
                line: i as u32 + 1,
                column: utf16_len(&line[..m.start()]) + 1,
                end_column: utf16_len(&line[..m.end()]) + 1,
                preview: preview.to_string(),
                preview_start: in_preview(m.start()),
                preview_end: in_preview(m.end()).min(utf16_len(preview)),
            });
            if out.len() >= MAX_PER_FILE {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(query: &str) -> SearchQuery {
        SearchQuery {
            query: query.into(),
            regex: false,
            case_sensitive: false,
            whole_word: false,
            include: String::new(),
            exclude: String::new(),
        }
    }

    #[test]
    fn columns_are_utf16() {
        let re = build_regex(&q("café")).unwrap();
        let m = &matches_in(&re, "  été 🎉 Café crème\nrien")[0];
        assert_eq!((m.line, m.column, m.end_column), (1, 10, 14));
        assert_eq!(m.preview, "été 🎉 Café crème");
        assert_eq!(
            &m.preview.encode_utf16().collect::<Vec<_>>()[m.preview_start as usize..m.preview_end as usize],
            "Café".encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn options() {
        let text = "Foo foo food\n";
        let mut query = q("foo");
        assert_eq!(matches_in(&build_regex(&query).unwrap(), text).len(), 3);
        query.case_sensitive = true;
        assert_eq!(matches_in(&build_regex(&query).unwrap(), text).len(), 2);
        query.whole_word = true;
        assert_eq!(matches_in(&build_regex(&query).unwrap(), text).len(), 1);
        let mut re = q("fo+d|F.o");
        re.regex = true;
        assert_eq!(
            matches_in(&build_regex(&re).unwrap(), text).len(),
            3,
            "insensible à la casse : Foo, foo, food"
        );
        assert!(build_regex(&SearchQuery { regex: true, ..q("(") }).is_err());
        // Sans regex, les caractères spéciaux sont littéraux.
        assert_eq!(matches_in(&build_regex(&q("f.o")).unwrap(), text).len(), 0);
    }

    #[test]
    fn long_lines_are_windowed() {
        let line = format!("{}NEEDLE{}", "x".repeat(1000), "y".repeat(1000));
        let m = &matches_in(&build_regex(&q("needle")).unwrap(), &line)[0];
        assert!(m.preview.len() <= PREVIEW + 10);
        assert_eq!(&m.preview[m.preview_start as usize..m.preview_end as usize], "NEEDLE");
    }

    #[test]
    fn walks_project() {
        let tmp = std::env::temp_dir().join(format!("ideuh-search-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        git2::Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join("src/a.rs"), "fn alpha() {}\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "alpha\nbeta alpha\n").unwrap();
        std::fs::write(tmp.join("ignored.log"), "alpha").unwrap();
        std::fs::write(tmp.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(tmp.join("bin.dat"), b"alpha\0").unwrap();
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let r = search(&tmp, &q("alpha"), generation).unwrap();
        let files: Vec<_> = r.files.iter().map(|f| (f.rel_path.as_str(), f.matches.len())).collect();
        assert_eq!(files, [("b.txt", 2), ("src/a.rs", 1)]);
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let r = search(
            &tmp,
            &SearchQuery {
                include: "*.rs".into(),
                ..q("alpha")
            },
            generation,
        )
        .unwrap();
        assert_eq!(r.files.len(), 1);
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let r = search(
            &tmp,
            &SearchQuery {
                exclude: "src/**".into(),
                ..q("alpha")
            },
            generation,
        )
        .unwrap();
        assert_eq!(r.files.len(), 1);
        std::fs::remove_dir_all(tmp).unwrap();
    }
}

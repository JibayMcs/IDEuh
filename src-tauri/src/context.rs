//! Jauge de contexte des conversations : taille du contexte actuel (tokens du dernier tour) et
//! poids sur le disque.
//!
//! Le contexte d'un tour est ce que le modèle a lu à ce tour : on prend donc le DERNIER message
//! de l'assistant qui porte un usage, et non le cumul de la conversation. Un `/compact` n'est
//! pris en compte qu'une fois la réponse suivante écrite : tant qu'il n'y en a pas, rien n'est
//! affiché plutôt qu'une taille périmée d'avant la compaction.
//!
//! Les transcripts peuvent peser des dizaines de Mo : on ne lit que leur fin, et le résultat est
//! mis en cache par (chemin, date de modification, taille) pour ne pas relire le fichier à
//! chaque rafraîchissement de la liste.

use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::Value;

/// Fenêtre de contexte standard d'un modèle, en tokens.
pub const WINDOW: i64 = 200_000;
/// Fenêtre étendue (modèles suffixés `[1m]`).
pub const WINDOW_1M: i64 = 1_000_000;

/// Suffixes d'identifiant de modèle qui désignent la fenêtre étendue.
const LONG_CONTEXT_SUFFIXES: &[&str] = &["[1m]", "-1m"];

/// Premier bloc lu depuis la fin d'un fichier ; doublé tant qu'aucun tour n'est trouvé.
const FIRST_CHUNK: u64 = 256 * 1024;
/// Au-delà, on renonce : un fichier sans aucun usage dans ses 32 derniers Mo n'en aura pas.
const MAX_CHUNK: u64 = 32 * 1024 * 1024;

/// Contexte d'une conversation au dernier tour.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// Tokens lus au dernier tour (entrée, cache, sortie).
    pub tokens: i64,
    /// Fenêtre de contexte du modèle, en tokens.
    pub window: i64,
}

/// Fenêtre de contexte d'un modèle Claude : 1M pour un identifiant suffixé `[1m]` (ou `-1m`),
/// 200k sinon.
pub fn claude_window(model: &str) -> i64 {
    let m = model.to_ascii_lowercase();
    if LONG_CONTEXT_SUFFIXES.iter().any(|s| m.ends_with(s)) {
        WINDOW_1M
    } else {
        WINDOW
    }
}

/// Tokens d'un message de l'assistant : entrée, écriture et lecture du cache, sortie.
pub fn claude_tokens(usage: &Value) -> i64 {
    [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .filter_map(|k| usage[*k].as_i64())
    .sum()
}

/// Contexte d'un transcript Claude : dernier message de l'assistant avec usage.
pub fn claude_context(path: &Path) -> Option<ContextUsage> {
    scan_tail(path, claude_step)
}

/// Une ligne du transcript Claude, lue de la fin vers le début. `Some(None)` arrête la recherche
/// (compaction rencontrée avant toute réponse : le contexte est à nouveau à mesurer), `None`
/// passe à la ligne précédente.
fn claude_step(line: &str) -> Option<Option<ContextUsage>> {
    if line.contains("\"subtype\":\"compact_boundary\"") {
        return Some(None);
    }
    if !line.contains("\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "assistant" {
        return None;
    }
    let msg = &v["message"];
    let tokens = claude_tokens(&msg["usage"]);
    // Messages synthétiques (erreurs, interruptions) : sans usage réel.
    if tokens == 0 {
        return None;
    }
    let model = msg["model"].as_str().unwrap_or_default();
    Some(Some(ContextUsage {
        tokens,
        window: claude_window(model),
    }))
}

/// Parcourt un fichier de la fin vers le début, par blocs croissants, jusqu'à ce que `step`
/// trouve une réponse (`Some(x)`) ou que `step` arrête la recherche (`Some(None)` -> `None`).
/// La première ligne d'un bloc, peut-être coupée, est ignorée.
pub(crate) fn scan_tail<T>(path: &Path, mut step: impl FnMut(&str) -> Option<Option<T>>) -> Option<T> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut size = FIRST_CHUNK;
    loop {
        let start = len.saturating_sub(size);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::with_capacity((len - start) as usize);
        f.by_ref().take(len - start).read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let mut lines = text.lines();
        if start > 0 {
            lines.next();
        }
        for line in lines.rev() {
            if let Some(found) = step(line) {
                return found;
            }
        }
        if start == 0 || size >= MAX_CHUNK {
            return None;
        }
        size *= 2;
    }
}

/// Taille totale d'un dossier, sous-dossiers compris (liens symboliques non suivis).
pub fn dir_size(path: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Contexte mis en cache, avec la (mtime, taille) du fichier au moment de la lecture.
type Cached = (SystemTime, u64, Option<ContextUsage>);

/// Cache des contextes, invalidé quand le fichier change.
#[derive(Default)]
pub struct ContextCache(Mutex<HashMap<PathBuf, Cached>>);

impl ContextCache {
    /// Contexte du fichier : la valeur en cache si le fichier n'a pas bougé, sinon `read`
    /// (dont le résultat est alors mis en cache).
    pub fn get(
        &self,
        path: &Path,
        meta: &Metadata,
        read: impl FnOnce(&Path) -> Option<ContextUsage>,
    ) -> Option<ContextUsage> {
        let (Ok(mtime), len) = (meta.modified(), meta.len()) else {
            return read(path);
        };
        if let Some((m, l, v)) = self.0.lock().unwrap().get(path)
            && *m == mtime
            && *l == len
        {
            return *v;
        }
        let value = read(path);
        self.0.lock().unwrap().insert(path.to_path_buf(), (mtime, len, value));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_lines(lines: &[String]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ideuh-context-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        path
    }

    fn answer(model: &str, input: i64, cache_write: i64, cache_read: i64, output: i64) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"model":"{model}","usage":{{"input_tokens":{input},"cache_creation_input_tokens":{cache_write},"cache_read_input_tokens":{cache_read},"output_tokens":{output}}}}}}}"#
        )
    }

    #[test]
    fn counts_the_last_turn_only() {
        let first = answer("claude-opus-5-5", 1, 1000, 0, 10);
        let last = answer("claude-opus-5-5", 2, 500, 40_000, 300);
        let path = write_lines(&[
            r#"{"type":"user","message":{"content":"Salut"}}"#.into(),
            first,
            r#"{"type":"user","message":{"content":"Suite"}}"#.into(),
            last,
        ]);
        let usage = claude_context(&path).unwrap();
        assert_eq!(usage.tokens, 2 + 500 + 40_000 + 300);
        assert_eq!(usage.window, WINDOW);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn long_context_model_has_a_million_tokens() {
        assert_eq!(claude_window("claude-opus-5-5[1m]"), WINDOW_1M);
        assert_eq!(claude_window("claude-sonnet-5-5"), WINDOW);
        let path = write_lines(&[answer("claude-sonnet-5-5[1M]", 5, 0, 0, 5)]);
        assert_eq!(claude_context(&path).unwrap().window, WINDOW_1M);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn compaction_hides_the_stale_size_until_next_answer() {
        let before = answer("claude-opus-5-5", 1, 150_000, 0, 100);
        let boundary = r#"{"type":"system","subtype":"compact_boundary","content":"Compacted"}"#.to_string();
        let path = write_lines(&[before.clone(), boundary.clone()]);
        assert_eq!(claude_context(&path), None);

        let after = answer("claude-opus-5-5", 1, 9_000, 0, 50);
        std::fs::write(&path, format!("{before}\n{boundary}\n{after}\n")).unwrap();
        assert_eq!(claude_context(&path).unwrap().tokens, 9_051);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn prompt_quoting_the_marker_is_not_a_compaction() {
        let quoted = r#"{"type":"user","message":{"content":"le \"subtype\":\"compact_boundary\" du jsonl"}}"#;
        let path = write_lines(&[answer("claude-opus-5-5", 3, 0, 0, 4), quoted.to_string()]);
        assert_eq!(claude_context(&path).unwrap().tokens, 7);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn synthetic_messages_without_usage_are_skipped() {
        let path = write_lines(&[answer("claude-opus-5-5", 3, 0, 0, 4), answer("<synthetic>", 0, 0, 0, 0)]);
        assert_eq!(claude_context(&path).unwrap().tokens, 7);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn finds_an_answer_beyond_the_first_chunk() {
        // Une réponse suivie de plus de 256 Ko de sorties d'outils : le bloc initial ne suffit pas.
        let filler = format!(r#"{{"type":"user","message":{{"content":"{}"}}}}"#, "x".repeat(300_000));
        let path = write_lines(&[answer("claude-opus-5-5", 4, 0, 0, 6), filler]);
        assert_eq!(claude_context(&path).unwrap().tokens, 10);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn cache_reads_again_only_when_the_file_changes() {
        let path = write_lines(&[answer("claude-opus-5-5", 1, 0, 0, 1)]);
        let cache = ContextCache::default();
        let mut reads = 0;
        let meta = std::fs::metadata(&path).unwrap();
        let first = cache.get(&path, &meta, |p| {
            reads += 1;
            claude_context(p)
        });
        let second = cache.get(&path, &meta, |p| {
            reads += 1;
            claude_context(p)
        });
        assert_eq!(first, second);
        assert_eq!(reads, 1);

        std::fs::write(&path, format!("{}\n", answer("claude-opus-5-5", 9, 0, 0, 9))).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let third = cache.get(&path, &meta, |p| {
            reads += 1;
            claude_context(p)
        });
        assert_eq!(reads, 2);
        assert_eq!(third.unwrap().tokens, 18);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn dir_size_counts_nested_files() {
        let dir = std::env::temp_dir().join(format!("ideuh-context-dir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("subagents")).unwrap();
        std::fs::write(dir.join("a.json"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("subagents/b.jsonl"), vec![0u8; 250]).unwrap();
        assert_eq!(dir_size(&dir), 350);
        assert_eq!(dir_size(&dir.join("absent")), 0);
        std::fs::remove_dir_all(dir).ok();
    }
}

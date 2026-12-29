//! Jauge de contexte des conversations : taille du contexte actuel (tokens du dernier tour) et
//! poids sur le disque.
//!
//! Le contexte d'un tour est ce que le modèle a lu à ce tour : on prend donc le DERNIER message
//! de l'assistant qui porte un usage, et non le cumul de la conversation. Un `/compact` n'est
//! pris en compte qu'une fois la réponse suivante écrite : tant qu'il n'y en a pas, rien n'est
//! affiché plutôt qu'une taille périmée d'avant la compaction. Codex n'écrit pas de marqueur de
//! compaction dans son journal : après une compaction, sa taille peut rester périmée jusqu'à
//! son tour suivant (son dernier `token_count` la donne, sans la corriger).
//!
//! La fenêtre d'un transcript Claude n'est pas toujours écrite dans son identifiant de modèle
//! (`[1m]` ou `-1m` seulement pour le contexte étendu). Sans suffixe, elle est déduite : 1M si le
//! contexte a déjà dépassé 200k dans ce transcript ou dans un autre transcript du même modèle
//! (mémorisé par le cache), 200k sinon. Le réglage « Fenêtre de contexte » de Préférences la
//! remplace (auto, 200k, 1M). Un contexte plus grand que sa fenêtre est signalé (`overflow`).
//!
//! Les transcripts peuvent peser des dizaines de Mo : on ne lit que leur fin, et le résultat est
//! mis en cache par (chemin, date de modification, taille) pour ne pas relire le fichier à
//! chaque rafraîchissement de la liste. Le poids du dossier compagnon d'un transcript suit la
//! même clé : une écriture dans un sous-dossier, sans écriture dans le transcript, n'est vue qu'à
//! la prochaine écriture du transcript.

use std::collections::{HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::Value;

use crate::i18n::Lang;
use crate::settings::ContextWindow;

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

/// Contexte d'une conversation au dernier tour, avec sa fenêtre.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// Tokens lus au dernier tour (entrée, cache, sortie).
    pub tokens: i64,
    /// Fenêtre de contexte du modèle, en tokens.
    pub window: i64,
    /// Le contexte dépasse la fenêtre : la fenêtre est mal déduite (voir Préférences).
    pub overflow: bool,
}

/// Seuil d'avertissement de la jauge (part de la fenêtre de contexte).
pub const WARN: f64 = 0.7;
/// Seuil d'alerte, avant l'auto-compactage de Claude Code.
pub const ALERT: f64 = 0.85;

/// Niveau de la jauge de contexte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextLevel {
    Ok,
    Warn,
    Alert,
}

impl ContextUsage {
    /// Part de la fenêtre occupée ; 0 pour une fenêtre inconnue.
    fn ratio(&self) -> f64 {
        if self.window <= 0 {
            return 0.0;
        }
        self.tokens as f64 / self.window as f64
    }

    /// Part de la fenêtre occupée, en pourcentage entier borné à 0-100.
    pub fn percent(&self) -> u32 {
        (self.ratio() * 100.0).round().clamp(0.0, 100.0) as u32
    }

    /// Neutre, avertissement à 70 %, alerte à 85 % (seuils inclus).
    pub fn level(&self) -> ContextLevel {
        match self.ratio() {
            r if r >= ALERT => ContextLevel::Alert,
            r if r >= WARN => ContextLevel::Warn,
            _ => ContextLevel::Ok,
        }
    }
}

/// Nombre de jetons abrégé : « 12 k », « 1,2 M » (« 12K », « 1.2M » en anglais).
pub fn short_tokens(tokens: i64, lang: Lang) -> String {
    // Une décimale au plus ; 999 950 est déjà un million.
    let tenths = |unit: i64| (tokens as f64 * 10.0 / unit as f64).round() as i64;
    let (tenths, unit) = match tokens {
        ..1_000 => return tokens.to_string(),
        1_000..999_950 => (tenths(1_000), "k"),
        _ => (tenths(1_000_000), "M"),
    };
    let (whole, rest) = (tenths / 10, tenths % 10);
    let point = if lang == Lang::Fr { "," } else { "." };
    let number = if rest == 0 {
        whole.to_string()
    } else {
        format!("{whole}{point}{rest}")
    };
    match lang {
        Lang::Fr => format!("{number} {unit}"),
        Lang::En => format!("{number}{}", unit.to_uppercase()),
    }
}

/// Dernier tour d'un transcript ou d'un journal, avant le choix de la fenêtre.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub tokens: i64,
    /// Identifiant du modèle qui a produit le tour (vide pour Codex).
    pub model: String,
    /// Fenêtre que la source donne elle-même (Codex) : elle ne dépend pas du réglage.
    pub window: Option<i64>,
    /// Identifiant suffixé `[1m]` (ou `-1m`) : contexte étendu annoncé par le modèle.
    pub long: bool,
}

/// Identifiant de modèle sans son suffixe de contexte étendu, en minuscules.
pub fn base_model(model: &str) -> String {
    let m = model.to_ascii_lowercase();
    LONG_CONTEXT_SUFFIXES
        .iter()
        .find_map(|s| m.strip_suffix(s))
        .unwrap_or(&m)
        .to_string()
}

/// L'identifiant annonce-t-il le contexte étendu ?
pub fn long_context(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    LONG_CONTEXT_SUFFIXES.iter().any(|s| m.ends_with(s))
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
pub fn claude_context(path: &Path) -> Option<Turn> {
    scan_tail(path, claude_step)
}

/// Une ligne du transcript Claude, lue de la fin vers le début. `Some(None)` arrête la recherche
/// (compaction rencontrée avant toute réponse : le contexte est à nouveau à mesurer), `None`
/// passe à la ligne précédente.
fn claude_step(line: &str) -> Option<Option<Turn>> {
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
    Some(Some(Turn {
        tokens,
        model: model.to_string(),
        window: None,
        long: long_context(model),
    }))
}

/// Parcourt un fichier de la fin vers le début, par blocs croissants, jusqu'à ce que `step`
/// trouve une réponse (`Some(x)`) ou que `step` arrête la recherche (`Some(None)` -> `None`).
/// La première ligne d'un bloc, peut-être coupée, est ignorée.
pub(crate) fn scan_tail<T>(path: &Path, mut step: impl FnMut(&str) -> Option<Option<T>>) -> Option<T> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut size = FIRST_CHUNK;
    // Début des lignes déjà parcourues : chaque tour ne lit que ce qui les précède.
    let mut end = len;
    loop {
        let start = len.saturating_sub(size);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::with_capacity((end - start) as usize);
        f.by_ref().take(end - start).read_to_end(&mut buf).ok()?;
        // Hors du début du fichier, la première ligne peut être coupée : laissée au tour suivant.
        let skip = if start == 0 {
            0
        } else {
            buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |i| i + 1)
        };
        let text = String::from_utf8_lossy(&buf[skip..]);
        for line in text.lines().rev() {
            if let Some(found) = step(line) {
                return found;
            }
        }
        if start == 0 || size >= MAX_CHUNK {
            return None;
        }
        end = start + skip as u64;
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

/// Valeur mise en cache, avec la (mtime, taille) du fichier au moment de la lecture.
type Cached<T> = (SystemTime, u64, T);

/// Caches de la jauge : contexte des transcripts, poids sur le disque, et modèles dont un
/// contexte a dépassé 200k (leurs transcripts sans suffixe sont en 1M).
#[derive(Default, Clone)]
pub struct ContextCache {
    turns: Arc<Mutex<HashMap<PathBuf, Cached<Option<Turn>>>>>,
    weights: Arc<Mutex<HashMap<PathBuf, Cached<u64>>>>,
    large: Arc<Mutex<HashSet<String>>>,
    /// Fichiers vus au dernier listage de chaque projet : le cache est commun à tous les projets
    /// ouverts.
    listed: Arc<Mutex<HashMap<PathBuf, HashSet<PathBuf>>>>,
}

impl ContextCache {
    /// Contexte du fichier : la valeur en cache si le fichier n'a pas bougé, sinon `read`
    /// (dont le résultat est alors mis en cache). Un contexte observé au-delà de 200k apprend
    /// le modèle.
    pub fn get(&self, path: &Path, meta: &Metadata, read: impl FnOnce(&Path) -> Option<Turn>) -> Option<Turn> {
        let (Ok(mtime), len) = (meta.modified(), meta.len()) else {
            return read(path);
        };
        if let Some((m, l, v)) = self.turns.lock().unwrap().get(path)
            && *m == mtime
            && *l == len
        {
            return v.clone();
        }
        let value = read(path);
        if let Some(turn) = value.as_ref().filter(|t| t.window.is_none() && t.tokens > WINDOW) {
            self.large.lock().unwrap().insert(base_model(&turn.model));
        }
        self.turns
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), (mtime, len, value.clone()));
        value
    }

    /// Poids sur le disque d'une conversation : le transcript et son dossier compagnon, mis en
    /// cache sur la clé du transcript (mtime, taille).
    pub fn disk_bytes(&self, path: &Path, meta: &Metadata, companion: Option<&Path>) -> u64 {
        let key = meta.modified().ok().map(|m| (m, meta.len()));
        if let Some((mtime, len)) = key
            && let Some((m, l, bytes)) = self.weights.lock().unwrap().get(path)
            && *m == mtime
            && *l == len
        {
            return *bytes;
        }
        let bytes = meta.len() + companion.map_or(0, dir_size);
        if let Some((mtime, len)) = key {
            self.weights
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), (mtime, len, bytes));
        }
        bytes
    }

    /// Mémorise les modèles dont un contexte a dépassé 200k, parmi `turns`.
    pub fn learn<'a>(&self, turns: impl IntoIterator<Item = &'a Turn>) {
        let mut large = self.large.lock().unwrap();
        for t in turns.into_iter().filter(|t| t.window.is_none() && t.tokens > WINDOW) {
            large.insert(base_model(&t.model));
        }
    }

    /// Fenêtre et dépassement d'un contexte, selon le réglage : la fenêtre que donne la source
    /// (Codex) prime ; sinon le réglage, et en automatique 1M si le modèle l'annonce, si ce
    /// contexte a dépassé 200k, ou si un autre contexte du même modèle l'a dépassé.
    pub fn usage(&self, turn: &Turn, pref: ContextWindow) -> ContextUsage {
        let window = turn.window.unwrap_or_else(|| match pref.fixed() {
            Some(fixed) => fixed,
            None => {
                let known = turn.long || self.large.lock().unwrap().contains(&base_model(&turn.model));
                if known || turn.tokens > WINDOW {
                    WINDOW_1M
                } else {
                    WINDOW
                }
            }
        });
        ContextUsage {
            tokens: turn.tokens,
            window,
            overflow: turn.tokens > window,
        }
    }

    /// `live` : les fichiers actuels du projet `root`. Oublie ceux qu'il avait et n'a plus
    /// (transcripts supprimés, journaux effacés), sans toucher à ceux des autres projets.
    pub fn retain(&self, root: &Path, live: HashSet<PathBuf>) {
        let mut listed = self.listed.lock().unwrap();
        let mut gone = listed.remove(root).unwrap_or_default();
        gone.retain(|p| !live.contains(p) && !listed.values().any(|other| other.contains(p)));
        listed.insert(root.to_path_buf(), live);
        self.turns.lock().unwrap().retain(|p, _| !gone.contains(p));
        self.weights.lock().unwrap().retain(|p, _| !gone.contains(p));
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

    fn turn(tokens: i64, model: &str) -> Turn {
        Turn {
            tokens,
            model: model.into(),
            window: None,
            long: long_context(model),
        }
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
        let t = claude_context(&path).unwrap();
        assert_eq!(t.tokens, 2 + 500 + 40_000 + 300);
        let usage = ContextCache::default().usage(&t, ContextWindow::Auto);
        assert_eq!((usage.tokens, usage.window, usage.overflow), (t.tokens, WINDOW, false));
        std::fs::remove_file(path).ok();
    }

    /// Plusieurs blocs : chaque ligne entière est vue une seule fois, de la fin vers le début.
    #[test]
    fn scan_tail_reads_each_line_once() {
        let lines: Vec<String> = (0..40_000)
            .map(|i| format!("ligne {i:06} {}", "x".repeat(i % 37)))
            .collect();
        let path = write_lines(&lines);
        let mut seen = Vec::new();
        let found: Option<()> = scan_tail(&path, |l| {
            seen.push(l.to_string());
            None
        });
        assert!(found.is_none());
        let expected: Vec<String> = lines.iter().rev().cloned().collect();
        assert_eq!(seen.len(), expected.len());
        assert!(seen == expected, "ordre ou contenu différent");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn suffix_announces_the_long_window() {
        assert!(long_context("claude-opus-5-5[1m]"));
        assert!(!long_context("claude-sonnet-5-5"));
        assert_eq!(base_model("Claude-Opus-5-5[1M]"), "claude-opus-5-5");
        let path = write_lines(&[answer("claude-sonnet-5-5[1M]", 5, 0, 0, 5)]);
        let t = claude_context(&path).unwrap();
        assert_eq!(ContextCache::default().usage(&t, ContextWindow::Auto).window, WINDOW_1M);
        std::fs::remove_file(path).ok();
    }

    /// Sans suffixe, un contexte au-delà de 200k fixe la fenêtre à 1M, et le modèle reste appris
    /// pour les autres transcripts (même modèle, contexte plus petit).
    #[test]
    fn window_is_learned_from_a_context_above_200k() {
        let cache = ContextCache::default();
        let big = turn(964_000, "claude-opus-5-5");
        assert_eq!(cache.usage(&big, ContextWindow::Auto).window, WINDOW_1M);
        let small = turn(50_000, "claude-opus-5-5");
        assert_eq!(
            cache.usage(&small, ContextWindow::Auto).window,
            WINDOW,
            "rien n'est encore appris"
        );
        cache.learn([&big]);
        assert_eq!(cache.usage(&small, ContextWindow::Auto).window, WINDOW_1M);
        assert_eq!(
            cache
                .usage(&turn(50_000, "claude-sonnet-5-5"), ContextWindow::Auto)
                .window,
            WINDOW
        );
    }

    #[test]
    fn the_preference_overrides_and_overflow_is_flagged() {
        let cache = ContextCache::default();
        let t = turn(300_000, "claude-opus-5-5");
        let forced = cache.usage(&t, ContextWindow::K200);
        assert_eq!((forced.window, forced.overflow), (WINDOW, true));
        assert_eq!(cache.usage(&t, ContextWindow::M1).window, WINDOW_1M);
        // Codex : sa fenêtre prime sur le réglage.
        let codex = Turn {
            tokens: 10,
            model: String::new(),
            window: Some(258_000),
            long: false,
        };
        assert_eq!(cache.usage(&codex, ContextWindow::K200).window, 258_000);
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

        // Longueur différente : l'invalidation ne dépend pas de la résolution de la date.
        std::fs::write(&path, format!("{}\n", answer("claude-opus-5-5", 90, 0, 0, 9))).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let third = cache.get(&path, &meta, |p| {
            reads += 1;
            claude_context(p)
        });
        assert_eq!(reads, 2);
        assert_eq!(third.unwrap().tokens, 99);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn disk_weight_is_cached_and_purged_when_gone() {
        let path = write_lines(&[answer("claude-opus-5-5", 1, 0, 0, 1)]);
        let companion = path.with_extension("");
        let companion = companion.as_path();
        std::fs::create_dir_all(companion.join("subagents")).unwrap();
        std::fs::write(companion.join("subagents/a.jsonl"), vec![0u8; 100]).unwrap();
        let cache = ContextCache::default();
        let meta = std::fs::metadata(&path).unwrap();
        let bytes = cache.disk_bytes(&path, &meta, Some(companion));
        assert_eq!(bytes, meta.len() + 100);
        // Même clé : valeur en cache, même si le dossier a changé depuis.
        std::fs::write(companion.join("subagents/b.jsonl"), vec![0u8; 50]).unwrap();
        assert_eq!(cache.disk_bytes(&path, &meta, Some(companion)), bytes);
        let (here, there) = (Path::new("/projet-a"), Path::new("/projet-b"));
        cache.retain(here, HashSet::from([path.clone()]));
        // Lister un autre projet n'efface rien de celui-ci.
        cache.retain(there, HashSet::new());
        assert_eq!(cache.disk_bytes(&path, &meta, Some(companion)), bytes);
        // Disparu de son projet : oublié.
        cache.retain(here, HashSet::new());
        assert!(cache.weights.lock().unwrap().is_empty());
        assert_eq!(cache.disk_bytes(&path, &meta, Some(companion)), meta.len() + 150);
        std::fs::remove_dir_all(companion).ok();
        std::fs::remove_file(path).ok();
    }

    fn at(tokens: i64, window: i64) -> ContextUsage {
        ContextUsage {
            tokens,
            window,
            overflow: tokens > window,
        }
    }

    #[test]
    fn gauge_levels() {
        let level = |tokens, window| at(tokens, window).level();
        assert_eq!(level(139_999, WINDOW), ContextLevel::Ok);
        // Seuils inclus.
        assert_eq!(level(140_000, WINDOW), ContextLevel::Warn);
        assert_eq!(level(169_999, WINDOW), ContextLevel::Warn);
        assert_eq!(level(170_000, WINDOW), ContextLevel::Alert);
        assert_eq!(level(200_000, WINDOW), ContextLevel::Alert);
        // La fenêtre du modèle compte : 170k sur 1M n'est pas une alerte.
        assert_eq!(level(170_000, WINDOW_1M), ContextLevel::Ok);
        assert_eq!(level(850_000, WINDOW_1M), ContextLevel::Alert);
        // Contexte plus grand que sa fenêtre, fenêtre inconnue.
        assert_eq!(level(250_000, WINDOW), ContextLevel::Alert);
        assert_eq!(level(10, 0), ContextLevel::Ok);
    }

    #[test]
    fn gauge_percent_is_rounded_and_bounded() {
        assert_eq!(at(142_000, WINDOW).percent(), 71);
        assert_eq!(at(250_000, WINDOW).percent(), 100);
        assert_eq!(at(-5, WINDOW).percent(), 0);
        assert_eq!(at(10, 0).percent(), 0);
    }

    #[test]
    fn tokens_are_shortened() {
        let fr = [0, 999, 1_000, 12_340, 200_000, 999_950, 1_250_000].map(|n| short_tokens(n, Lang::Fr));
        assert_eq!(fr, ["0", "999", "1 k", "12,3 k", "200 k", "1 M", "1,3 M"]);
        assert_eq!(short_tokens(12_340, Lang::En), "12.3K");
        assert_eq!(short_tokens(1_000_000, Lang::En), "1M");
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

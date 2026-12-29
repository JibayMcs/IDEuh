//! Sessions interactives de Codex CLI (conversations du panneau, tâches) : lues dans ses
//! journaux (`~/.codex/sessions/AAAA/MM/JJ/rollout-…-<id>.jsonl`), sans y écrire, sauf pour
//! mettre une session à la corbeille à la demande de l'utilisateur.
//!
//! Codex choisit lui-même l'identifiant d'une session : une conversation d'IDEuh est rattachée
//! à la première session ouverte dans son dossier après son lancement. Codex n'a pas de hooks
//! utilisables sans validation manuelle : l'état (travaille / au repos) se lit dans le journal,
//! où chaque tour commence par `task_started` et finit par `task_complete`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::core::Core;

use crate::conversations::TailMessage;

/// Dossier de données de Codex (`~/.codex`, ou `CODEX_HOME`).
pub fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
}

/// Session de Codex : en-tête de son journal.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub started: DateTime<Utc>,
    /// Session interactive (`cli`), pas un `codex exec`.
    pub interactive: bool,
}

/// En-têtes déjà lus (un journal ne change pas d'en-tête).
static HEADERS: LazyLock<Mutex<HashMap<PathBuf, Option<Session>>>> = LazyLock::new(Default::default);

fn header(path: &Path) -> Option<Session> {
    if let Some(known) = HEADERS.lock().unwrap().get(path) {
        return known.clone();
    }
    let mut first = String::new();
    BufReader::new(std::fs::File::open(path).ok()?)
        .take(256 * 1024)
        .read_line(&mut first)
        .ok()?;
    let session = parse_header(&first, path);
    // Journal tout juste créé (ligne incomplète) : relu la prochaine fois.
    if session.is_some() {
        HEADERS.lock().unwrap().insert(path.to_path_buf(), session.clone());
    }
    session
}

fn parse_header(line: &str, path: &Path) -> Option<Session> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "session_meta" {
        return None;
    }
    let p = &v["payload"];
    Some(Session {
        id: p["id"].as_str()?.to_string(),
        path: path.to_path_buf(),
        // Chemin résolu (liens symboliques) : comparé à la racine du projet, elle-même résolue.
        cwd: {
            let cwd = PathBuf::from(p["cwd"].as_str()?);
            crate::platform::Canonicalize::canonical(cwd.as_path()).unwrap_or(cwd)
        },
        started: p["timestamp"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_else(Utc::now),
        interactive: p["source"] != "exec",
    })
}

/// Journaux de session, des plus récents aux plus anciens (`days` : jours parcourus au plus).
fn journals(days: usize) -> Vec<PathBuf> {
    codex_home().map(|home| journals_of(&home, days)).unwrap_or_default()
}

/// [`journals`] pour ce dossier de données de Codex.
fn journals_of(home: &Path, days: usize) -> Vec<PathBuf> {
    let root = home.join("sessions");
    let sorted = |dir: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    };
    let mut out = Vec::new();
    let mut seen_days = 0;
    'outer: for year in sorted(&root) {
        for month in sorted(&year) {
            for day in sorted(&month) {
                if seen_days >= days {
                    break 'outer;
                }
                seen_days += 1;
                out.extend(
                    sorted(&day)
                        .into_iter()
                        .filter(|p| p.extension().is_some_and(|x| x == "jsonl")),
                );
            }
        }
    }
    out
}

/// Sessions interactives ouvertes dans `dir`, des plus récentes aux plus anciennes.
pub fn sessions_in(dir: &Path) -> Vec<Session> {
    journals(120)
        .iter()
        .filter_map(|p| header(p))
        .filter(|s| s.interactive && s.cwd == dir)
        .collect()
}

/// Journal d'une session par son identifiant.
pub fn journal_of(id: &str) -> Option<PathBuf> {
    journals(120)
        .into_iter()
        .find(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(id)))
}

/// Met à la corbeille le journal de la session `id`, reconnu à son en-tête et non à son nom.
pub(crate) fn delete_from(home: &Path, id: &str, trash: &crate::assistants::Trash) -> crate::error::Result<()> {
    for path in journals_of(home, usize::MAX) {
        if header(&path).is_some_and(|s| s.id == id) {
            trash(&path)?;
            HEADERS.lock().unwrap().remove(&path);
        }
    }
    Ok(())
}

/// Message de l'utilisateur ajouté par Codex lui-même (consignes AGENTS.md, contexte).
fn injected(text: &str) -> bool {
    text.starts_with('<') || text.starts_with("# AGENTS.md instructions")
}

/// Texte d'un message du journal (`response_item` de type `message`), avec son rôle.
fn message(v: &Value) -> Option<(String, String)> {
    if v["type"] != "response_item" || v["payload"]["type"] != "message" {
        return None;
    }
    let role = v["payload"]["role"].as_str()?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let text = v["payload"]["content"]
        .as_array()?
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim();
    (!text.is_empty() && !injected(text)).then(|| (role.to_string(), text.to_string()))
}

/// Titre d'une session : son premier message.
pub fn title(path: &Path) -> Option<String> {
    let reader = BufReader::new(std::fs::File::open(path).ok()?);
    for line in reader.lines().map_while(std::result::Result::ok).take(400) {
        if !line.contains("\"role\":\"user\"") {
            continue;
        }
        if let Some((_, text)) = serde_json::from_str(&line).ok().as_ref().and_then(message) {
            let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
            let first = first.trim_start_matches('#').trim();
            return Some(if first.chars().count() > 60 {
                format!("{}…", first.chars().take(60).collect::<String>().trim_end())
            } else {
                first.to_string()
            });
        }
    }
    None
}

/// Fin de journal lue pour l'aperçu et l'état.
const TAIL_BYTES: u64 = 3_000_000;

fn tail_lines(path: &Path, bytes: u64) -> Vec<String> {
    let Ok(mut f) = std::fs::File::open(path) else {
        return vec![];
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(bytes);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    String::from_utf8_lossy(&buf)
        .lines()
        .skip(usize::from(start > 0))
        .map(String::from)
        .collect()
}

/// Derniers messages d'une session (tes messages et les réponses de Codex).
pub fn tail_messages(path: &Path, limit: usize) -> Vec<TailMessage> {
    let mut out: Vec<TailMessage> = tail_lines(path, TAIL_BYTES)
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| message(&v))
        .map(|(role, text)| TailMessage { role, text })
        .collect();
    let skip = out.len().saturating_sub(limit);
    out.split_off(skip)
}

/// Contexte d'une session Codex : dernier `token_count` du journal qui rapporte un usage.
/// Codex ne l'expose pas toujours : `None` alors, et rien n'est affiché.
pub fn context_of(path: &Path) -> Option<crate::context::Turn> {
    crate::context::scan_tail(path, codex_step)
}

/// Une ligne du journal, lue de la fin vers le début (voir `context::scan_tail`).
fn codex_step(line: &str) -> Option<Option<crate::context::Turn>> {
    if !line.contains("\"token_count\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let info = &v["payload"]["info"];
    // `input_tokens` compte déjà le cache lu ; la sortie s'ajoute au contexte du tour.
    let last = &info["last_token_usage"];
    let tokens = last["input_tokens"].as_i64()? + last["output_tokens"].as_i64().unwrap_or(0);
    let window = info["model_context_window"].as_i64()?;
    Some(Some(crate::context::Turn {
        tokens,
        model: String::new(),
        window: Some(window),
        long: false,
    }))
}

/// Codex travaille-t-il ? Dernier début ou fin de tour du journal ; `None` sans tour.
fn working(path: &Path) -> Option<bool> {
    tail_lines(path, 400_000).iter().rev().find_map(|l| {
        if !l.contains("\"type\":\"event_msg\"") {
            return None;
        }
        let v: Value = serde_json::from_str(l).ok()?;
        match v["payload"]["type"].as_str()? {
            "task_started" => Some(true),
            "task_complete" | "turn_aborted" => Some(false),
            _ => None,
        }
    })
}

/// Quota de l'abonnement ChatGPT vu par Codex : dernières limites notées dans ses journaux
/// (chaque tour les rapporte), au format du quota de Claude.
pub fn usage() -> crate::error::Result<crate::claude_cli::Usage> {
    for path in journals(14).iter().take(40) {
        let found = tail_lines(path, 600_000).iter().rev().find_map(|l| {
            if !l.contains("\"rate_limits\"") {
                return None;
            }
            let v: Value = serde_json::from_str(l).ok()?;
            let r = &v["payload"]["rate_limits"];
            r.is_object().then(|| r.clone())
        });
        if let Some(r) = found {
            return Ok(usage_of(&r));
        }
    }
    Err(crate::error::Error::msg(
        "quota de Codex inconnu : il apparaît après un premier échange avec Codex",
    ))
}

fn usage_of(r: &Value) -> crate::claude_cli::Usage {
    let limit = |w: &Value| -> Option<crate::claude_cli::UsageLimit> {
        let minutes = w["window_minutes"].as_i64()?;
        let label = match minutes {
            300 => "Current session".to_string(),
            10080 => "Current week".to_string(),
            m if m % 1440 == 0 => format!("{} j", m / 1440),
            m => format!("{} h", m / 60),
        };
        let resets = w["resets_at"]
            .as_i64()
            .and_then(|t| DateTime::<Utc>::from_timestamp(t, 0))
            .map(|t| t.with_timezone(&chrono::Local).format("%b %-d, %-I:%M%P").to_string());
        Some(crate::claude_cli::UsageLimit {
            label,
            percent: w["used_percent"].as_f64()?.round().clamp(0.0, 100.0) as u32,
            resets,
        })
    };
    crate::claude_cli::Usage {
        plan: format!("Codex ({})", r["plan_type"].as_str().unwrap_or("?")),
        limits: [&r["primary"], &r["secondary"]].into_iter().filter_map(limit).collect(),
        details: String::new(),
    }
}

/// Suivi des sessions Codex lancées : conversation (ou session de tâche) → génération du suivi.
static FOLLOWED: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);

/// Suit la session Codex lancée pour la conversation `id` dans `cwd` : rattache son journal
/// (`bind`, appelé avec l'identifiant de Codex quand il apparaît), puis émet son état comme les
/// hooks de Claude (`claude:hook` : SessionStart, UserPromptSubmit, Stop). `known` : session
/// déjà rattachée (reprise).
pub fn follow(core: &Core, id: &str, cwd: &Path, known: Option<String>, bind: impl Fn(&str) + Send + 'static) {
    let generation = {
        let mut followed = FOLLOWED.lock().unwrap();
        let g = followed.get(id).copied().unwrap_or(0) + 1;
        followed.insert(id.to_string(), g);
        g
    };
    let (core, id, cwd) = (core.clone(), id.to_string(), cwd.to_path_buf());
    let launched = Utc::now() - chrono::Duration::seconds(5);
    std::thread::spawn(move || {
        let emit = |event: &str| {
            let event = crate::hooks::HookEvent {
                session_id: id.clone(),
                event: event.into(),
                message: None,
                notification_type: None,
            };
            crate::hooks::announce(&core, event);
        };
        // L'interface de Codex s'affiche : la session peut recevoir du texte.
        std::thread::sleep(Duration::from_millis(1500));
        emit("SessionStart");
        let mut journal = known.as_deref().and_then(journal_of);
        let mut state: Option<bool> = None;
        let mut seen: Option<(SystemTime, u64)> = None;
        let started = std::time::Instant::now();
        // Suivi arrêté par un nouveau lancement, ou au bout d'une journée.
        while FOLLOWED.lock().unwrap().get(&id) == Some(&generation) && started.elapsed() < Duration::from_secs(86_400)
        {
            std::thread::sleep(Duration::from_secs(1));
            if journal.is_none() {
                let claimed = claimed_sessions();
                journal = sessions_in(&cwd)
                    .into_iter()
                    .filter(|s| s.started >= launched && !claimed.contains(&s.id))
                    .min_by_key(|s| s.started)
                    .map(|s| {
                        bind(&s.id);
                        s.path
                    });
                continue;
            }
            let path = journal.as_ref().unwrap();
            let meta = std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()));
            let stamp = meta.and_then(|(m, l)| Some((m?, l)));
            if stamp == seen {
                continue;
            }
            seen = stamp;
            let now = working(path);
            if now != state {
                state = now;
                match now {
                    Some(true) => emit("UserPromptSubmit"),
                    Some(false) => emit("Stop"),
                    None => {}
                }
            }
        }
    });
}

/// Sessions de Codex déjà rattachées à une conversation ou une tâche (registre en mémoire,
/// complété par les index des projets au moment du rattachement).
static CLAIMED: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Default::default);

pub fn claim(id: &str) {
    CLAIMED.lock().unwrap().insert(id.to_string());
}

fn claimed_sessions() -> std::collections::HashSet<String> {
    CLAIMED.lock().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_codex_journal() {
        let path = std::env::temp_dir().join(format!("ideuh-codex-{}.jsonl", uuid::Uuid::new_v4()));
        let lines = [
            r#"{"type":"session_meta","payload":{"id":"abc","cwd":"/p","source":"cli","timestamp":"2026-10-15T10:00:00Z"}}"#,
            r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
            r##"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n..."}]}}"##,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"consignes"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Ajoute un saut au joueur"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"C'est fait."}]}}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let s = header(&path).unwrap();
        assert_eq!(
            (s.id.as_str(), s.cwd.as_path(), s.interactive),
            ("abc", Path::new("/p"), true)
        );
        assert_eq!(title(&path).as_deref(), Some("Ajoute un saut au joueur"));
        let tail = tail_messages(&path, 10);
        assert_eq!(tail.len(), 2);
        assert_eq!(
            (tail[1].role.as_str(), tail[1].text.as_str()),
            ("assistant", "C'est fait.")
        );
        assert_eq!(working(&path), Some(true));
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(
            &mut f,
            b"\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n",
        )
        .unwrap();
        assert_eq!(working(&path), Some(false));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn deletes_only_the_journal_of_the_session() {
        let home = std::env::temp_dir().join(format!("ideuh-codex-home-{}", uuid::Uuid::new_v4()));
        let day = home.join("sessions/2026/12/21");
        std::fs::create_dir_all(&day).unwrap();
        let write = |id: &str| {
            let path = day.join(format!("rollout-2026-12-21T10-00-00-{id}.jsonl"));
            let header = format!(r#"{{"type":"session_meta","payload":{{"id":"{id}","cwd":"/p","source":"cli"}}}}"#);
            std::fs::write(&path, header + "\n").unwrap();
            path
        };
        // Le second nom finit comme le premier : seul l'en-tête les distingue.
        let (target, _other) = (write("abc"), write("1-abc"));
        let removed = std::cell::RefCell::new(Vec::new());
        let trash = |path: &Path| {
            removed.borrow_mut().push(path.to_path_buf());
            Ok(())
        };
        for id in ["", "bc", "inconnue"] {
            delete_from(&home, id, &trash).unwrap();
        }
        assert!(removed.borrow().is_empty());
        delete_from(&home, "abc", &trash).unwrap();
        assert_eq!(removed.take(), [target]);
        crate::test_util::remove_dir(home);
    }

    #[test]
    fn reads_codex_context_from_last_token_count() {
        let path = std::env::temp_dir().join(format!("ideuh-codex-ctx-{}.jsonl", uuid::Uuid::new_v4()));
        let lines = [
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":1000,"output_tokens":10},"model_context_window":272000}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":3671,"cached_input_tokens":2944,"output_tokens":42},"model_context_window":272000}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":null}}}"#,
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let usage = context_of(&path).unwrap();
        assert_eq!(usage.tokens, 3671 + 42);
        assert_eq!(usage.window, Some(272_000));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn reads_codex_limits() {
        let r = serde_json::json!({
            "primary": { "used_percent": 2.4, "window_minutes": 300, "resets_at": 1792102741 },
            "secondary": { "used_percent": 0.0, "window_minutes": 10080, "resets_at": 1792664778 },
            "plan_type": "plus"
        });
        let u = usage_of(&r);
        assert_eq!(u.plan, "Codex (plus)");
        let got: Vec<(&str, u32)> = u.limits.iter().map(|l| (l.label.as_str(), l.percent)).collect();
        assert_eq!(got, [("Current session", 2), ("Current week", 0)]);
        assert!(u.limits[0].resets.as_deref().is_some_and(|r| r.contains(':')));
    }
}

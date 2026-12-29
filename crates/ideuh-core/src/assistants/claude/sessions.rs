//! Sessions de Claude Code : binaire, dossier et transcripts, lus sans jamais y écrire
//! (`~/.claude/projects/<chemin encodé>/<id>.jsonl`), sauf pour mettre une session à la corbeille
//! à la demande de l'utilisateur.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::assistants::{StoredSession, Trash, valid_session};
use crate::conversations::TailMessage;
use crate::error::{Error, Result};
use crate::platform::Slash;

/// Claude Code range les sessions dans `~/.claude/projects/` en remplaçant
/// tout caractère non alphanumérique du chemin du projet par `-`.
pub fn encode_project_path(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Dossier de données de Claude Code (`~/.claude`, ou `CLAUDE_CONFIG_DIR`).
pub fn claude_home() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
}

pub fn claude_sessions_dir(root: &Path) -> Option<PathBuf> {
    Some(claude_home()?.join("projects").join(encode_project_path(root)))
}

pub fn transcript_path(root: &Path, id: &str) -> Option<PathBuf> {
    claude_sessions_dir(root).map(|d| d.join(format!("{id}.jsonl")))
}

/// Binaire de Claude à lancer, ou une erreur qui dit pourquoi il est introuvable (plutôt que
/// l'échec obscur du lancement) : lien `~/.local/bin/claude` cassé, Claude Code absent.
pub fn claude_program(configured: &str) -> Result<String> {
    let program = resolve_claude(configured);
    let path = Path::new(&program);
    if path.is_absolute() && path.is_file() {
        return Ok(program);
    }
    if !configured.trim().is_empty() {
        return Err(Error::msg(format!(
            "claude introuvable : « {program} » (Préférences > Claude > binaire) n'existe pas"
        )));
    }
    if let Some(link) = dirs::home_dir().map(|h| h.join(".local/bin/claude"))
        && std::fs::symlink_metadata(&link).is_ok()
        && !link.exists()
    {
        let target = std::fs::read_link(&link)
            .map(|t| t.display().to_string())
            .unwrap_or_default();
        return Err(Error::msg(format!(
            "claude introuvable : {} pointe vers {target}, qui n'existe plus. Réparez le lien (ln -sfn \
             ~/.local/share/claude/versions/<version> ~/.local/bin/claude) ou réinstallez Claude Code \
             (curl -fsSL https://claude.ai/install.sh | bash).",
            link.display()
        )));
    }
    #[cfg(unix)]
    let install = "curl -fsSL https://claude.ai/install.sh | bash";
    #[cfg(windows)]
    let install = "dans PowerShell : irm https://claude.ai/install.ps1 | iex";
    Err(Error::msg(format!(
        "claude introuvable (PATH, ~/.local/bin, ~/.claude/local…) : installez Claude Code \
         ({install}) ou indiquez son chemin dans Préférences > Claude."
    )))
}

/// Trouve le binaire `claude`. Une app lancée depuis le bureau n'hérite pas forcément
/// du PATH du shell (ex. `~/.local/bin`), d'où les emplacements de repli.
pub fn resolve_claude(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.trim().to_string();
    }
    if let Ok(p) = std::env::var("IDEUH_CLAUDE_BIN") {
        return p;
    }
    if let Some(paths) = crate::process::user_path()
        && let Some(candidate) = crate::platform::find_in(std::env::split_paths(&paths), "claude")
    {
        return candidate.slash();
    }
    #[cfg(unix)]
    const USER_PATHS: [&str; 4] = [
        ".local/bin/claude",
        ".claude/local/claude",
        ".npm-global/bin/claude",
        ".bun/bin/claude",
    ];
    // Installateur natif (`~/.local/bin/claude.exe`), npm, bun.
    #[cfg(windows)]
    const USER_PATHS: [&str; 4] = [
        ".local/bin/claude.exe",
        ".claude/local/claude.exe",
        "AppData/Roaming/npm/claude.cmd",
        ".bun/bin/claude.exe",
    ];
    if let Some(home) = dirs::home_dir() {
        for rel in USER_PATHS {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return candidate.slash();
            }
        }
    }
    "claude".into()
}

/// Transcripts présents dans `dir`, un par session.
pub(crate) fn sessions_from(dir: &Path) -> Vec<StoredSession> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "jsonl") {
                return None;
            }
            let meta = e.metadata().ok()?;
            Some(StoredSession {
                id: path.file_stem()?.slash(),
                started: meta.created().ok().map(DateTime::<Utc>::from),
                path,
            })
        })
        .collect()
}

/// Met à la corbeille une session de `dir` : son dossier compagnon (`<id>/`), puis son transcript.
/// Le transcript part en dernier : après un échec, la conversation est encore dans la liste.
pub(super) fn delete_from(dir: &Path, id: &str, trash: &Trash) -> Result<()> {
    if !valid_session(id) {
        return Err(Error::msg(format!("identifiant de session invalide : « {id} »")));
    }
    for path in [dir.join(id), dir.join(format!("{id}.jsonl"))] {
        if std::fs::symlink_metadata(&path).is_ok() {
            trash(&path)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    summary: Option<String>,
    #[serde(rename = "lastPrompt")]
    last_prompt: Option<String>,
}

/// Fin de transcript lue pour l'aperçu : assez pour une dizaine d'échanges, même longs.
const TAIL_BYTES: u64 = 3_000_000;

/// Derniers messages d'une conversation (tes messages et les réponses de Claude, sans le détail
/// des outils ni les messages internes), lus à la fin de son transcript.
pub fn tail_messages(path: &Path, limit: usize) -> Vec<TailMessage> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = File::open(path) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL_BYTES);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let text = String::from_utf8_lossy(&buf);
    // Première ligne peut-être coupée : ignorée.
    let lines = text.lines().skip(usize::from(start > 0));
    let mut out: Vec<TailMessage> = Vec::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let role = v["type"].as_str().unwrap_or("");
        if !(role == "user" || role == "assistant") || v["isMeta"].as_bool() == Some(true) {
            continue;
        }
        let content = &v["message"]["content"];
        let text = match content {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(items) => items
                .iter()
                .filter(|i| i["type"] == "text")
                .filter_map(|i| i["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let text = text.trim();
        // Sorties de commandes et rappels du système : pas des messages.
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        out.push(TailMessage {
            role: role.to_string(),
            text: text.to_string(),
        });
    }
    let skip = out.len().saturating_sub(limit);
    out.split_off(skip)
}

/// Déduit un titre lisible d'un transcript, par ordre de préférence :
/// titre personnalisé (`/rename`) > titre généré par Claude > résumé > premier prompt.
pub(super) fn transcript_title(path: &Path) -> Option<String> {
    let reader = BufReader::new(File::open(path).ok()?);
    let (mut custom, mut ai, mut summary, mut prompt) = (None, None, None, None);
    for line in reader.lines().map_while(std::result::Result::ok) {
        // Filtre bon marché avant de parser : la plupart des lignes sont des messages volumineux.
        let interesting = line.contains("custom-title")
            || line.contains("ai-title")
            || line.contains("\"summary\"")
            || (prompt.is_none() && line.contains("last-prompt"));
        if !interesting {
            continue;
        }
        let Ok(l) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        match l.kind.as_deref() {
            Some("custom-title") => custom = l.custom_title.or(custom),
            Some("ai-title") => ai = l.ai_title.or(ai),
            Some("summary") => summary = l.summary.or(summary),
            Some("last-prompt") if prompt.is_none() => prompt = l.last_prompt,
            _ => {}
        }
    }
    custom
        .or(ai)
        .or(summary)
        .or(prompt.map(|p| truncate(p.lines().next().unwrap_or_default(), 60)))
        .filter(|t| !t.trim().is_empty())
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>().trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tail_keeps_prompts_and_answers() {
        let path = std::env::temp_dir().join(format!("ideuh-tail-{}.jsonl", uuid::Uuid::new_v4()));
        let lines = [
            r#"{"type":"user","message":{"content":"Corrige le bug"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Je regarde."},{"type":"tool_use","name":"Read"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"interne"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"C'est corrigé."}]}}"#,
            r#"{"type":"summary","summary":"x"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let tail = tail_messages(&path, 10);
        let got: Vec<(&str, &str)> = tail.iter().map(|m| (m.role.as_str(), m.text.as_str())).collect();
        assert_eq!(
            got,
            [
                ("user", "Corrige le bug"),
                ("assistant", "Je regarde."),
                ("assistant", "C'est corrigé.")
            ]
        );
        assert_eq!(tail_messages(&path, 1).len(), 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn deletes_only_the_files_of_the_session() {
        let base = tempdir("suppression");
        let dir = base.join("projects/-p");
        std::fs::create_dir_all(dir.join("abc/subagents")).unwrap();
        for file in [
            "abc.jsonl",
            "abc/subagents/a.jsonl",
            "abcd.jsonl",
            "autre.jsonl",
            "abc.txt",
        ] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        let removed = std::cell::RefCell::new(Vec::new());
        let trash = |path: &Path| {
            removed.borrow_mut().push(path.to_path_buf());
            Ok(())
        };
        delete_from(&dir, "abc", &trash).unwrap();
        assert_eq!(removed.take(), [dir.join("abc"), dir.join("abc.jsonl")]);
        // Session sans fichier : rien à faire.
        delete_from(&dir, "inconnue", &trash).unwrap();
        // Un identifiant qui sortirait du dossier, ou le viserait en entier, est refusé.
        for id in ["", ".", "..", "../-p", "a/b", "a\\b", "/etc"] {
            assert!(delete_from(&dir, id, &trash).is_err(), "{id:?}");
        }
        assert!(removed.take().is_empty());
        // Corbeille en échec sur le dossier compagnon : le transcript reste.
        let calls = std::cell::Cell::new(0);
        let failing = |_: &Path| {
            calls.set(calls.get() + 1);
            Err(Error::msg("pas de corbeille"))
        };
        assert!(delete_from(&dir, "abc", &failing).is_err());
        assert_eq!(calls.get(), 1);
        crate::test_util::remove_dir(base);
    }

    fn tempdir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ideuh-{name}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn encodes_like_claude_code() {
        assert_eq!(
            encode_project_path(Path::new("/home/me/Programming/Rust/IDEuh")),
            "-home-me-Programming-Rust-IDEuh"
        );
        assert_eq!(encode_project_path(Path::new("/tmp/.mount_x")), "-tmp--mount-x");
    }

    #[test]
    fn title_priority() {
        let tmp = std::env::temp_dir().join(format!("ideuh-conv-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(
            &tmp,
            concat!(
                r#"{"type":"last-prompt","lastPrompt":"Premier prompt\nsuite"}"#,
                "\n",
                r#"{"type":"user","message":{"content":"ignore"}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Premier prompt"));

        let mut f = std::fs::OpenOptions::new().append(true).open(&tmp).unwrap();
        writeln!(f, r#"{{"type":"ai-title","aiTitle":"Titre IA"}}"#).unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Titre IA"));
        writeln!(f, r#"{{"type":"custom-title","customTitle":"Mon titre"}}"#).unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Mon titre"));
        std::fs::remove_file(tmp).unwrap();
    }
}

//! État des sessions Claude (travaille / attend / au repos) via les hooks de Claude Code.
//!
//! Les sessions lancées par IDEuh reçoivent, via `--settings`, des hooks qui exécutent
//! `ideuh --hook`. Ce relais lit l'événement sur stdin et le transmet à l'application
//! par un socket Unix local, dont le chemin est passé dans `IDEUH_HOOK_SOCKET`.
//! Les hooks de l'utilisateur restent actifs : Claude fusionne les sources de réglages.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

pub const SOCKET_ENV: &str = "IDEUH_HOOK_SOCKET";

/// Événements suivis. `PreToolUse` sert à repasser en « travaille » après une permission accordée.
const EVENTS: [&str; 6] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "Notification",
    "Stop",
    "SessionEnd",
];

/// Ce qui circule sur le socket (et est émis vers le frontend).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HookEvent {
    pub session_id: String,
    pub event: String,
    /// Texte des notifications (« Claude needs your permission to use Bash »…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Chemin du socket de cette instance d'IDEuh.
pub struct HookSocket(pub PathBuf);

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join(format!("ideuh-{}.sock", std::process::id()))
}

/// Démarre l'écoute. Un échec n'empêche pas l'application de fonctionner :
/// on perd seulement les indicateurs d'état.
pub fn start(app: &AppHandle) -> Option<HookSocket> {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hooks Claude désactivés : {e}");
            return None;
        }
    };
    let app = app.clone();
    std::thread::Builder::new()
        .name("claude-hooks".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if BufReader::new(stream).read_line(&mut line).is_ok()
                    && let Ok(event) = serde_json::from_str::<HookEvent>(&line)
                {
                    let _ = app.emit("claude:hook", event);
                }
            }
        })
        .ok()?;
    Some(HookSocket(path))
}

impl Drop for HookSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// JSON à passer à `claude --settings` pour brancher nos hooks.
pub fn settings_json() -> Option<String> {
    settings_value().map(|v| v.to_string())
}

/// Réglages (hooks d'état) à passer à Claude par `--settings`, à compléter au besoin.
pub fn settings_value() -> Option<serde_json::Value> {
    let exe = std::env::current_exe().ok()?;
    let command = format!("{} --hook", shell_quote(&exe.to_string_lossy()));
    let hook =
        serde_json::json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }]);
    let hooks: serde_json::Map<String, serde_json::Value> =
        EVENTS.iter().map(|e| (e.to_string(), hook.clone())).collect();
    Some(serde_json::json!({ "hooks": hooks }))
}

/// Extrait l'essentiel de l'entrée d'un hook (qui peut être volumineuse : prompt, sortie d'outil…).
fn parse_input(input: &str) -> Option<HookEvent> {
    #[derive(Deserialize)]
    struct Input {
        session_id: String,
        hook_event_name: String,
        message: Option<String>,
    }
    let i: Input = serde_json::from_str(input).ok()?;
    Some(HookEvent {
        session_id: i.session_id,
        event: i.hook_event_name,
        message: i.message,
    })
}

/// Point d'entrée de `ideuh --hook`. N'écrit rien sur stdout (pour certains événements,
/// Claude l'ajouterait au contexte) et sort toujours en succès pour ne jamais bloquer Claude.
pub fn relay() {
    let mut input = String::new();
    let _ = std::io::stdin().take(16 * 1024 * 1024).read_to_string(&mut input);
    let (Some(event), Some(path)) = (parse_input(&input), std::env::var_os(SOCKET_ENV)) else {
        return;
    };
    if let Ok(mut stream) = UnixStream::connect(path) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        if let Ok(line) = serde_json::to_string(&event) {
            let _ = writeln!(stream, "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hook_input() {
        let e = parse_input(
            r#"{"session_id":"abc","transcript_path":"/x","cwd":"/p","hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}"#,
        )
        .unwrap();
        assert_eq!(e.session_id, "abc");
        assert_eq!(e.event, "Notification");
        assert_eq!(e.message.as_deref(), Some("Claude needs your permission to use Bash"));
        assert!(parse_input("pas du json").is_none());
    }

    #[test]
    fn settings_reference_all_events() {
        let json: serde_json::Value = serde_json::from_str(&settings_json().unwrap()).unwrap();
        for e in EVENTS {
            let cmd = json["hooks"][e][0]["hooks"][0]["command"].as_str().unwrap();
            assert!(cmd.ends_with("' --hook"), "{cmd}");
        }
    }

    #[test]
    fn quotes_paths_for_the_shell() {
        assert_eq!(shell_quote("/opt/my app/ideuh"), "'/opt/my app/ideuh'");
        assert_eq!(shell_quote("/it's"), r"'/it'\''s'");
    }

    #[test]
    fn relay_roundtrip_over_socket() {
        let path = std::env::temp_dir().join(format!("ideuh-test-{}.sock", uuid::Uuid::new_v4()));
        let listener = UnixListener::bind(&path).unwrap();
        let event = HookEvent {
            session_id: "s1".into(),
            event: "Stop".into(),
            message: None,
        };
        let mut client = UnixStream::connect(&path).unwrap();
        writeln!(client, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<HookEvent>(&line).unwrap(), event);
        std::fs::remove_file(path).unwrap();
    }
}

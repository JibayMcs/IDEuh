//! État des sessions d'agent (travaille / attend / au repos) annoncé par leurs hooks.
//!
//! Les hooks installés par l'assistant ([`crate::assistants::Assistant::install_hooks`])
//! exécutent `ideuh --hook`. Ce relais lit l'événement sur stdin et le transmet à
//! l'application par un socket Unix local, dont le chemin est passé dans `IDEUH_HOOK_SOCKET`.

use crate::platform::net::{UnixListener, UnixStream};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::assistants::AssistantRegistry;
use crate::core::{Core, CoreEvent};

pub const SOCKET_ENV: &str = "IDEUH_HOOK_SOCKET";
/// Motifs de chemins (JSON, relatifs au dossier de la session) qu'un agent de l'orchestrateur
/// ne doit pas modifier : zones verrouillées par d'autres tâches en cours.
pub const DENY_ENV: &str = "IDEUH_DENY_PATHS";
/// Présent : les outils MCP sont permis d'office (agent de tâche, personne pour accorder une
/// permission ; réglage `[tasks] allow_mcp`).
pub const ALLOW_MCP_ENV: &str = "IDEUH_ALLOW_MCP";
/// Ce qui circule sur le socket (et est émis vers le frontend).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HookEvent {
    pub session_id: String,
    pub event: String,
    /// Texte des notifications (« Claude needs your permission to use Bash »…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Nature d'une notification (`permission_prompt`, `idle_prompt`…), selon la version de
    /// Claude Code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_type: Option<String>,
}

#[derive(Deserialize)]
struct McpRequest {
    mcp: crate::mcp::Call,
}

/// Chemin du socket de cette instance d'IDEuh.
pub struct HookSocket(pub PathBuf);

fn socket_path() -> PathBuf {
    crate::platform::runtime_dir().join(format!("ideuh-{}.sock", std::process::id()))
}

/// Événement d'une session d'agent : annoncé à l'interface, puis suite automatique : nœud rendu par
/// l'utilisateur (orchestrator/takeover.rs), enchaînement d'une tâche (tasks/auto.rs).
pub(crate) fn announce(core: &Core, event: HookEvent) {
    core.emit(CoreEvent::ClaudeHook(event.clone()));
    crate::orchestrator::takeover::on_hook(core, &event);
    crate::tasks::auto::on_hook(core, &event);
    // Après l'enchaînement des tâches, qui note que la session peut recevoir du texte.
    crate::handoff::on_hook(core, &event);
}

/// Démarre l'écoute. Un échec n'empêche pas l'application de fonctionner :
/// on perd seulement les indicateurs d'état.
///
/// `mcp` répond aux appels d'outils du MCP, chacun sur son fil (mcp.rs).
pub fn start(core: &Core, mcp: impl Fn(crate::mcp::Call, UnixStream) + Clone + Send + 'static) -> Option<HookSocket> {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hooks Claude désactivés : {e}");
            return None;
        }
    };
    let core = core.clone();
    let answer = mcp;
    std::thread::Builder::new()
        .name("claude-hooks".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                if let Ok(event) = serde_json::from_str::<HookEvent>(&line) {
                    announce(&core, event);
                } else if let Ok(McpRequest { mcp }) = serde_json::from_str(&line) {
                    // Appel d'outil du MCP (mcp.rs) : il peut attendre l'utilisateur.
                    let answer = answer.clone();
                    std::thread::spawn(move || answer(mcp, stream));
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

/// Point d'entrée de `ideuh --hook`. N'écrit rien sur stdout (pour certains événements,
/// l'agent l'ajouterait au contexte) sauf quand l'assistant rend une décision (écriture
/// verrouillée, outil MCP permis), et sort toujours en succès pour ne jamais bloquer l'agent.
pub fn relay() {
    let mut input = String::new();
    let _ = std::io::stdin().take(16 * 1024 * 1024).read_to_string(&mut input);
    let deny = std::env::var(DENY_ENV).ok();
    let allow_mcp = std::env::var_os(ALLOW_MCP_ENV).is_some();
    let outcome = AssistantRegistry::shared()
        .iter()
        .filter(|a| a.capabilities().hooks)
        .map(|a| a.hook(&input, deny.as_deref(), allow_mcp))
        .find(|o| o.event.is_some() || o.reply.is_some())
        .unwrap_or_default();
    if let Some(reply) = outcome.reply {
        println!("{reply}");
    }
    let (Some(event), Some(path)) = (outcome.event, std::env::var_os(SOCKET_ENV)) else {
        return;
    };
    if let Ok(mut stream) = UnixStream::connect(path) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        if let Ok(line) = serde_json::to_string(&event) {
            let _ = writeln!(stream, "{line}");
        }
    }
}

/// Ce que le relais fait d'un événement, d'après l'assistant qui l'a envoyé.
#[derive(Debug, Default)]
pub struct HookOutcome {
    /// Ligne JSON à écrire sur stdout (décision de permission).
    pub reply: Option<serde_json::Value>,
    /// Événement à transmettre à IDEuh.
    pub event: Option<HookEvent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_roundtrip_over_socket() {
        let path = std::env::temp_dir().join(format!("ideuh-test-{}.sock", uuid::Uuid::new_v4()));
        let listener = UnixListener::bind(&path).unwrap();
        let event = HookEvent {
            session_id: "s1".into(),
            event: "Stop".into(),
            message: None,
            notification_type: None,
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

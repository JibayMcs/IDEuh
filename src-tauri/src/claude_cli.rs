//! Informations tirées de Claude Code hors des sessions : état des serveurs MCP
//! (`claude mcp list`) et commandes slash propres à l'utilisateur, au projet et aux plugins.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::error::{Error, Result};
use crate::guard;

// ---------------------------------------------------------------------------
// Serveurs MCP
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum McpState {
    Connected,
    Failed,
    NeedsAuth,
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub name: String,
    /// Commande ou URL du serveur.
    pub target: String,
    pub state: McpState,
    /// Texte d'état de Claude (« Connected », « Failed to connect — … »).
    pub detail: String,
}

/// Délai maximal de `claude mcp list` : il lance chaque serveur pour le tester.
const MCP_LIST_TIMEOUT: Duration = Duration::from_secs(60);

/// Une ligne de `claude mcp list` : `nom: cible - ✔ Connected`. Le nom peut contenir
/// des « : » (`plugin:x:y`), la raison d'un échec des tirets : on coupe sur le premier
/// « : » suivi d'une espace, puis sur le premier « - » suivi d'un symbole d'état.
fn parse_mcp_line(line: &str) -> Option<McpServer> {
    let (name, rest) = line.split_once(": ")?;
    let cut = rest
        .match_indices(" - ")
        .map(|(i, _)| i)
        .find(|&i| rest[i + 3..].chars().next().is_some_and(|c| !c.is_alphanumeric()))?;
    let target = rest[..cut].trim().to_string();
    let status = rest[cut + 3..].trim();
    // Retire le symbole (✔, ✘, ⚠, !…) devant le texte.
    let detail = status.trim_start_matches(|c: char| !c.is_alphanumeric()).trim().to_string();
    let lower = detail.to_lowercase();
    let state = if lower.starts_with("connected") {
        McpState::Connected
    } else if lower.contains("auth") {
        McpState::NeedsAuth
    } else if lower.contains("fail") || lower.contains("error") {
        McpState::Failed
    } else {
        McpState::Unknown
    };
    Some(McpServer {
        name: name.trim().to_string(),
        target,
        state,
        detail,
    })
}

pub fn parse_mcp_list(output: &str) -> Vec<McpServer> {
    output.lines().filter_map(parse_mcp_line).collect()
}

/// Lance `claude` hors session (variables d'une session Claude parente retirées).
fn claude_command(binary: &str, root: &Path) -> Command {
    let mut cmd = Command::new(crate::conversations::resolve_claude(binary));
    cmd.current_dir(root).env("NO_COLOR", "1").stdin(Stdio::null());
    for var in crate::pty::PARENT_SESSION_VARS {
        cmd.env_remove(var);
    }
    cmd
}

fn run_with_timeout(mut cmd: Command, timeout: Duration, what: &str) -> Result<String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::msg(format!("lancement de claude impossible : {e}")))?;
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::msg(format!("{what} : pas de réponse au bout de {} s", timeout.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        return Err(Error::msg(format!("{what} : {}", err.trim())));
    }
    Ok(out)
}

/// État des serveurs MCP vus par Claude depuis le projet (≈ 4 s : chaque serveur est lancé).
#[tauri::command]
pub async fn mcp_list(
    root: String,
    app: AppHandle,
    settings: State<'_, crate::settings::SettingsState>,
) -> Result<Vec<McpServer>> {
    let root = guard::check(&app, &root)?;
    let binary = settings.get().claude.binary;
    tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = claude_command(&binary, &root);
        cmd.args(["mcp", "list"]);
        run_with_timeout(cmd, MCP_LIST_TIMEOUT, "claude mcp list").map(|out| parse_mcp_list(&out))
    })
    .await
    .map_err(|e| Error::msg(e.to_string()))?
}

// ---------------------------------------------------------------------------
// Quota de l'abonnement (`/usage`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageLimit {
    /// Libellé de Claude : « Current session », « Current week (all models) »…
    pub label: String,
    pub percent: u32,
    /// Échéance telle qu'écrite par Claude (« Oct 5, 1:49pm (Europe/Paris) »).
    pub resets: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// Première ligne (abonnement ou clé d'API).
    pub plan: String,
    pub limits: Vec<UsageLimit>,
    /// Le reste du texte (« What's contributing to your limits usage? »…).
    pub details: String,
}

/// `Current session: 48% used · resets Oct 5, 1:49pm (Europe/Paris)`.
fn parse_usage_line(line: &str) -> Option<UsageLimit> {
    let (label, rest) = line.split_once(": ")?;
    let (percent, rest) = rest.split_once("% used")?;
    let percent = percent.trim().parse::<f32>().ok()?.round() as u32;
    let resets = rest
        .split_once("resets ")
        .map(|(_, r)| r.trim().to_string())
        .filter(|r| !r.is_empty());
    Some(UsageLimit {
        label: label.trim().to_string(),
        percent,
        resets,
    })
}

pub fn parse_usage(text: &str) -> Usage {
    let mut usage = Usage::default();
    let mut details = Vec::new();
    for line in text.lines() {
        if let Some(limit) = parse_usage_line(line) {
            usage.limits.push(limit);
        } else if usage.plan.is_empty() && !line.trim().is_empty() && usage.limits.is_empty() {
            usage.plan = line.trim().to_string();
        } else if !usage.limits.is_empty() {
            details.push(line);
        }
    }
    usage.details = details.join("\n").trim().to_string();
    usage
}

/// Quota de l'abonnement, comme `/usage` dans Claude : `claude -p "/usage"` exécute la
/// commande localement (aucune requête au modèle, aucun coût) en ≈ 1 s, sans transcript.
#[tauri::command]
pub async fn claude_usage(settings: State<'_, crate::settings::SettingsState>) -> Result<Usage> {
    let binary = settings.get().claude.binary;
    tauri::async_runtime::spawn_blocking(move || {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let mut cmd = claude_command(&binary, &home);
        cmd.args(["-p", "/usage", "--output-format", "json", "--no-session-persistence"])
            .args(["--strict-mcp-config", "--setting-sources", ""]);
        let out = run_with_timeout(cmd, Duration::from_secs(30), "claude /usage")?;
        let json: serde_json::Value = serde_json::from_str(out.trim())
            .map_err(|_| Error::msg(format!("claude /usage : réponse inattendue : {}", out.chars().take(200).collect::<String>())))?;
        let text = json.get("result").and_then(|r| r.as_str()).unwrap_or_default();
        if json.get("is_error").and_then(|e| e.as_bool()) == Some(true) {
            return Err(Error::msg(format!("claude /usage : {text}")));
        }
        let usage = parse_usage(text);
        if usage.limits.is_empty() {
            return Err(Error::msg(format!("claude /usage : aucune limite trouvée ({})", text.lines().next().unwrap_or(""))));
        }
        Ok(usage)
    })
    .await
    .map_err(|e| Error::msg(e.to_string()))?
}

// ---------------------------------------------------------------------------
// Commandes slash personnalisées
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommand {
    /// Nom sans la barre oblique (`deploy`, `plugin:skill`).
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
    /// « projet », « utilisateur » ou « plugin <nom> ».
    pub source: String,
    /// `skill` ou `command`.
    pub kind: &'static str,
}

/// Clés de premier niveau de l'en-tête YAML (`---`), sans dépendre d'un parseur YAML :
/// valeurs sur une ligne (guillemets retirés) ou blocs `>` / `|`.
fn frontmatter(text: &str) -> (HashMap<String, String>, &str) {
    let mut map = HashMap::new();
    let Some(rest) = text.strip_prefix("---") else {
        return (map, text);
    };
    let Some(end) = rest.find("\n---") else {
        return (map, text);
    };
    let body = rest[end + 4..].trim_start_matches(|c| c != '\n').trim_start();
    let mut lines = rest[..end].lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let mut value = value.trim().to_string();
        if value.starts_with('>') || value.starts_with('|') {
            let mut block = Vec::new();
            while let Some(next) = lines.peek().filter(|l| l.starts_with([' ', '\t']) || l.trim().is_empty()) {
                block.push(next.trim().to_string());
                lines.next();
            }
            value = block.join(" ").trim().to_string();
        } else if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"')) || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = value[1..value.len() - 1].replace("\\\"", "\"");
        }
        map.insert(key.trim().to_string(), value);
    }
    (map, body)
}

fn read_command(path: &Path, name: String, source: &str, kind: &'static str) -> Option<CustomCommand> {
    let text = std::fs::read_to_string(path).ok()?;
    let (meta, body) = frontmatter(&text);
    if meta.get("user-invocable").is_some_and(|v| v == "false") {
        return None;
    }
    let description = meta.get("description").cloned().filter(|d| !d.is_empty()).unwrap_or_else(|| {
        body.lines()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .to_string()
    });
    Some(CustomCommand {
        name,
        description,
        argument_hint: meta.get("argument-hint").cloned().filter(|h| !h.is_empty()),
        source: source.to_string(),
        kind,
    })
}

/// `commands/**/*.md` : le nom suit l'arborescence (`frontend/test.md` → `frontend:test`).
fn scan_commands(dir: &Path, prefix: &str, source: &str, out: &mut Vec<CustomCommand>) {
    fn walk(dir: &Path, base: &Path, prefix: &str, source: &str, out: &mut Vec<CustomCommand>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, prefix, source, out);
            } else if path.extension().is_some_and(|e| e == "md") {
                let rel = path.strip_prefix(base).unwrap().with_extension("");
                let name = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join(":");
                out.extend(read_command(&path, format!("{prefix}{name}"), source, "command"));
            }
        }
    }
    walk(dir, dir, prefix, source, out);
}

/// `skills/<nom>/SKILL.md`.
fn scan_skills(dir: &Path, prefix: &str, source: &str, out: &mut Vec<CustomCommand>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let file = entry.path().join("SKILL.md");
        if !file.is_file() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        let name = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| frontmatter(&t).0.get("name").cloned())
            .filter(|n| !n.is_empty())
            .unwrap_or(dir_name);
        out.extend(read_command(&file, format!("{prefix}{name}"), source, "skill"));
    }
}

/// Plugins installés et non désactivés (`enabledPlugins` des réglages de Claude).
fn installed_plugins(claude_dir: &Path) -> Vec<(String, PathBuf)> {
    let read = |p: PathBuf| -> Option<serde_json::Value> { serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok() };
    let Some(installed) = read(claude_dir.join("plugins/installed_plugins.json")) else {
        return vec![];
    };
    let enabled = read(claude_dir.join("settings.json"))
        .and_then(|s| s.get("enabledPlugins").cloned())
        .unwrap_or_default();
    let Some(plugins) = installed.get("plugins").and_then(|p| p.as_object()) else {
        return vec![];
    };
    plugins
        .iter()
        .filter(|(key, _)| enabled.get(key.as_str()).and_then(|v| v.as_bool()) != Some(false))
        .filter_map(|(key, installs)| {
            let path = installs.as_array()?.last()?.get("installPath")?.as_str()?;
            let name = key.split('@').next().unwrap_or(key).to_string();
            Some((name, PathBuf::from(path)))
        })
        .collect()
}

pub fn custom_commands(root: &Path, claude_dir: Option<&Path>) -> Vec<CustomCommand> {
    let mut found = Vec::new();
    if let Some(claude_dir) = claude_dir {
        for (plugin, path) in installed_plugins(claude_dir) {
            let source = format!("plugin {plugin}");
            let prefix = format!("{plugin}:");
            scan_commands(&path.join("commands"), &prefix, &source, &mut found);
            scan_skills(&path.join("skills"), &prefix, &source, &mut found);
        }
        scan_commands(&claude_dir.join("commands"), "", "utilisateur", &mut found);
        scan_skills(&claude_dir.join("skills"), "", "utilisateur", &mut found);
    }
    scan_commands(&root.join(".claude/commands"), "", "projet", &mut found);
    scan_skills(&root.join(".claude/skills"), "", "projet", &mut found);
    // Même nom : le projet l'emporte sur l'utilisateur, qui l'emporte sur les plugins.
    let by_name: BTreeMap<String, CustomCommand> = found.into_iter().map(|c| (c.name.clone(), c)).collect();
    by_name.into_values().collect()
}

#[tauri::command]
pub async fn claude_custom_commands(root: String, app: AppHandle) -> Result<Vec<CustomCommand>> {
    let root = guard::check(&app, &root)?;
    let claude_dir = dirs::home_dir().map(|h| h.join(".claude"));
    tauri::async_runtime::spawn_blocking(move || custom_commands(&root, claude_dir.as_deref()))
        .await
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mcp_list() {
        let out = "Checking MCP server health…\n\n\
            semble: uvx --from semble[mcp]==0.5.3 semble - ✔ Connected\n\
            plugin:mempalace:mempalace: mempalace-mcp  - ✔ Connected\n\
            trek: npx mcp-remote https://travel.example/mcp - ✘ Failed to connect — CONNECTION_CLOSED: Connection closed\n\
            organize-it: https://oi.example/api/mcp (HTTP) - ⚠ Needs authentication\n";
        let list = parse_mcp_list(out);
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].name, "semble");
        assert_eq!(list[0].target, "uvx --from semble[mcp]==0.5.3 semble");
        assert_eq!(list[0].state, McpState::Connected);
        assert_eq!(list[1].name, "plugin:mempalace:mempalace");
        assert_eq!(list[1].target, "mempalace-mcp");
        assert_eq!(list[2].state, McpState::Failed);
        assert_eq!(list[2].target, "npx mcp-remote https://travel.example/mcp");
        assert!(list[2].detail.starts_with("Failed to connect — CONNECTION_CLOSED"));
        assert_eq!(list[3].state, McpState::NeedsAuth);
        assert_eq!(list[3].target, "https://oi.example/api/mcp (HTTP)");
    }

    #[test]
    fn parses_usage() {
        let text = "You are currently using your subscription to power your Claude Code usage\n\n\
            Current session: 48% used · resets Oct 5, 1:49pm (Europe/Paris)\n\
            Current week (all models): 28% used · resets Oct 5, 1:59pm (Europe/Paris)\n\
            Current week (Fable): 43.6% used\n\n\
            What's contributing to your limits usage?\n  93% of your usage was at >150k context\n";
        let u = parse_usage(text);
        assert!(u.plan.starts_with("You are currently using your subscription"));
        assert_eq!(u.limits.len(), 3);
        assert_eq!(u.limits[0].label, "Current session");
        assert_eq!(u.limits[0].percent, 48);
        assert_eq!(u.limits[0].resets.as_deref(), Some("Oct 5, 1:49pm (Europe/Paris)"));
        assert_eq!(u.limits[2].percent, 44);
        assert_eq!(u.limits[2].resets, None);
        assert!(u.details.starts_with("What's contributing"));
        assert!(u.details.contains(">150k context"));
    }

    #[test]
    fn reads_frontmatter() {
        let (m, body) = frontmatter("---\nname: x\ndescription: \"Fait \\\"ceci\\\"\"\nargument-hint: [cible]\n---\n\n# Titre\n");
        assert_eq!(m["description"], "Fait \"ceci\"");
        assert_eq!(m["argument-hint"], "[cible]");
        assert_eq!(body, "# Titre\n");
        let (m, _) = frontmatter("---\ndescription: >\n  Ligne un\n  ligne deux\nname: y\n---\n");
        assert_eq!(m["description"], "Ligne un ligne deux");
        assert_eq!(m["name"], "y");
    }

    #[test]
    fn scans_project_and_user_commands() {
        let tmp = std::env::temp_dir().join(format!("ideuh-cmds-{}", uuid::Uuid::new_v4()));
        let user = tmp.join("home/.claude");
        let project = tmp.join("projet");
        let write = |p: PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write(user.join("skills/revue/SKILL.md"), "---\nname: revue\ndescription: Revue perso\n---\n");
        write(user.join("skills/cache/SKILL.md"), "---\ndescription: Interne\nuser-invocable: false\n---\n");
        write(project.join(".claude/commands/front/test.md"), "Lance les tests du front\n");
        write(project.join(".claude/skills/revue/SKILL.md"), "---\ndescription: Revue du projet\n---\n");
        write(user.join("plugins/cache/p/1/commands/aide.md"), "---\ndescription: Aide\nargument-hint: <sujet>\n---\n");
        write(
            user.join("plugins/installed_plugins.json"),
            &format!(r#"{{"plugins":{{"p@m":[{{"installPath":"{}"}}]}}}}"#, user.join("plugins/cache/p/1").display()),
        );
        let list = custom_commands(&project, Some(&user));
        let names: Vec<_> = list.iter().map(|c| (c.name.as_str(), c.source.as_str())).collect();
        assert_eq!(names, [("front:test", "projet"), ("p:aide", "plugin p"), ("revue", "projet")]);
        assert_eq!(list[0].description, "Lance les tests du front");
        assert_eq!(list[1].argument_hint.as_deref(), Some("<sujet>"));
        std::fs::remove_dir_all(tmp).unwrap();
    }
}

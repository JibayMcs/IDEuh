//! Informations tirées de Claude Code hors des sessions : état des serveurs MCP
//! (`claude mcp list`) et commandes slash propres à l'utilisateur, au projet et aux plugins.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Serialize;

use crate::assistants::claude::sessions as claude;
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Canonicalize;
use crate::platform::Slash;
use crate::process::{Run, child_env};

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
    let detail = status
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim()
        .to_string();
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

/// `claude` lancé hors session (variables d'une session Claude parente retirées).
pub fn claude_command(binary: &str, root: &Path) -> Command {
    let mut cmd = Command::new(claude::resolve_claude(binary));
    cmd.current_dir(root).env("NO_COLOR", "1");
    child_env(&mut cmd);
    cmd
}

// ---------------------------------------------------------------------------
// Appels ponctuels `claude -p`
// ---------------------------------------------------------------------------

/// Outils accordés à un appel ponctuel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tools {
    /// Aucun outil : le modèle ne voit que la consigne.
    None,
    /// Lecture du dépôt (Read, Grep, Glob), sans écriture ni shell.
    ReadOnly,
}

/// Appel `claude -p` sans session, sans MCP ni réglages utilisateur : consigne sur stdin,
/// réponse sur stdout (texte brut, ou JSON avec `schema` pour une sortie structurée). Les autres
/// assistants (`engine`) répondent au même format ([`crate::assistants::Assistant::run_oneshot`]).
pub struct Oneshot<'a> {
    /// Nom de l'appel dans les messages d'erreur (« Planner », « relecture »…).
    pub what: &'a str,
    pub engine: crate::assistants::AssistantId,
    /// Effort de raisonnement (vide = celui par défaut de l'outil).
    pub effort: &'a str,
    pub model: &'a str,
    pub tools: Tools,
    /// `Some` : `--output-format json`, avec `--json-schema` si non vide.
    pub schema: Option<&'a str>,
    pub timeout: Duration,
    pub cancel: Option<&'a crate::process::Cancel>,
    /// Appel noté dans l'historique (`turns`) du projet : nature et rattachement.
    pub record: Option<(&'a Path, crate::turns::TurnKind, crate::turns::Turn)>,
}

impl Oneshot<'_> {
    /// Lance l'appel dans `cwd` avec son assistant, le note dans l'historique et rend la sortie
    /// standard.
    pub fn run(&self, settings: &crate::settings::Settings, cwd: &Path, prompt: &str) -> Result<String> {
        let assistant = self.engine.assistant();
        let model = assistant.oneshot_model(self.model, &settings.assistants.codex_model);
        let started = crate::turns::now_ms();
        let out = assistant.run_oneshot(self, settings, cwd, prompt);
        if let Some((root, kind, turn)) = &self.record {
            use crate::turns::{Outcome, Usage};
            let (outcome, usage) = match &out {
                Ok(stdout) => {
                    let failed = self.schema.is_some() && json_reply(stdout, self.what).is_err();
                    let outcome = if failed { Outcome::Error } else { Outcome::Done };
                    (outcome, Usage::from_reply_text(stdout))
                }
                Err(e) if e.is_cancelled() => (Outcome::Cancelled, Usage::default()),
                Err(_) => (Outcome::Error, Usage::default()),
            };
            let turn = crate::turns::Turn {
                executor: self.engine.as_str().into(),
                model: assistant.recorded_model(model, turn.model.clone()),
                ..turn.clone()
            };
            crate::turns::record(root, *kind, &turn, started, outcome, &usage);
        }
        out
    }

    /// `claude -p`, pour [`crate::assistants::Claude`].
    pub(crate) fn run_print(&self, settings: &crate::settings::Settings, cwd: &Path, prompt: &str) -> Result<String> {
        claude::claude_program(&settings.claude.binary)?;
        let mut cmd = claude_command(&settings.claude.binary, cwd);
        cmd.args(["-p", "--model", self.model]);
        if !self.effort.trim().is_empty() {
            cmd.args(["--effort", self.effort.trim()]);
        }
        match self.tools {
            Tools::None => cmd.args(["--tools", ""]),
            Tools::ReadOnly => cmd.args(["--tools", "Read,Grep,Glob", "--permission-mode", "dontAsk"]),
        };
        cmd.args([
            "--no-session-persistence",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ]);
        match self.schema {
            None => cmd.args(["--output-format", "text"]),
            Some("") => cmd.args(["--output-format", "json"]),
            Some(schema) => cmd.args(["--output-format", "json", "--json-schema", schema]),
        };
        let mut run = Run::new(self.what, self.timeout).stdin(prompt.as_bytes());
        if let Some(cancel) = self.cancel {
            run = run.cancel(cancel);
        }
        run.exec(cmd).map(|o| o.stdout)
    }
}

/// Réponse JSON de `claude -p --output-format json` ; erreur si Claude signale un échec.
fn json_reply(stdout: &str, what: &str) -> Result<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|e| {
        Error::msg(format!(
            "{what} : réponse illisible ({e}) : {}",
            stdout.trim().chars().take(200).collect::<String>()
        ))
    })?;
    if v["is_error"].as_bool() == Some(true) {
        return Err(Error::msg(format!(
            "{what} : {}",
            v["result"].as_str().unwrap_or("échec de Claude")
        )));
    }
    Ok(v)
}

/// Texte final (`result`) d'une réponse JSON.
pub fn reply_text(stdout: &str, what: &str) -> Result<String> {
    Ok(json_reply(stdout, what)?["result"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string())
}

/// Sortie structurée (`--json-schema`) d'une réponse JSON : `structured_output`, ou à défaut
/// le texte final s'il est lui-même du JSON.
pub fn reply_structured<T: serde::de::DeserializeOwned>(stdout: &str, what: &str) -> Result<T> {
    let v = json_reply(stdout, what)?;
    let structured = if v["structured_output"].is_object() {
        v["structured_output"].clone()
    } else {
        serde_json::from_str(v["result"].as_str().unwrap_or(""))
            .map_err(|_| Error::msg(format!("{what} : sortie structurée absente")))?
    };
    serde_json::from_value(structured).map_err(|e| Error::msg(format!("{what} : sortie mal formée ({e})")))
}

/// État des serveurs MCP vus par Claude depuis le projet (≈ 4 s : chaque serveur est lancé).
pub async fn mcp_list(core: &Core, root: &str) -> Result<Vec<McpServer>> {
    let root = guard::check(core, root)?;
    let binary = core.settings.get().claude.binary;
    blocking(move || {
        let mut cmd = claude_command(&binary, &root);
        cmd.args(["mcp", "list"]);
        Run::new("claude mcp list", MCP_LIST_TIMEOUT)
            .exec(cmd)
            .map(|out| parse_mcp_list(&out.stdout))
    })
    .await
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
/// Lecture bloquante.
pub fn read_usage(binary: &str) -> Result<Usage> {
    {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let mut cmd = claude_command(binary, &home);
        cmd.args(["-p", "/usage", "--output-format", "json", "--no-session-persistence"])
            .args(["--strict-mcp-config", "--setting-sources", ""]);
        let out = Run::new("claude /usage", Duration::from_secs(30)).exec(cmd)?.stdout;
        let text = reply_text(&out, "claude /usage")?;
        let usage = parse_usage(&text);
        if usage.limits.is_empty() {
            return Err(Error::msg(format!(
                "claude /usage : aucune limite trouvée ({})",
                text.lines().next().unwrap_or("")
            )));
        }
        Ok(usage)
    }
}

// ---------------------------------------------------------------------------
// Confiance accordée aux projets
// ---------------------------------------------------------------------------

/// Fichier de configuration globale de Claude Code (`~/.claude.json`, ou dans
/// `CLAUDE_CONFIG_DIR`), où il note les dossiers auxquels l'utilisateur fait confiance.
fn global_config() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join(".claude.json")),
        None => dirs::home_dir().map(|h| h.join(".claude.json")),
    }
}

/// Marque `root` comme dossier de confiance pour Claude Code, comme le ferait « Yes, I trust
/// this folder » : la question ne revient plus pour le projet ni ses sous-dossiers (dont les
/// worktrees des tâches). Rien n'est fait si un dossier parent est déjà de confiance, ni pour
/// la racine ou le dossier personnel, dont la confiance couvrirait tout le reste.
/// Renvoie vrai si le fichier a été modifié.
pub fn trust_in(config: &Path, root: &Path, home: Option<&Path>) -> Result<bool> {
    let root = root.canonical().unwrap_or_else(|_| root.to_path_buf());
    if root.parent().is_none() || home.is_some_and(|h| root == h || h.starts_with(&root)) {
        return Ok(false);
    }
    let text = match std::fs::read_to_string(config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(e.into()),
    };
    let mut json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| Error::msg(format!("{} illisible : {e}", config.display())))?;
    let trusted = |p: &Path| json["projects"][p.slash().as_str()]["hasTrustDialogAccepted"] == true;
    if root.ancestors().any(trusted) {
        return Ok(false);
    }
    let Some(obj) = json.as_object_mut() else {
        return Err(Error::msg(format!("{} : format inattendu", config.display())));
    };
    let projects = obj
        .entry("projects")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| Error::msg("projets de Claude : format inattendu"))?;
    let entry = projects
        .entry(root.slash())
        .or_insert_with(|| serde_json::json!({ "allowedTools": [] }));
    entry["hasTrustDialogAccepted"] = serde_json::Value::Bool(true);
    // Écriture atomique : Claude relit ce fichier à tout moment.
    let tmp = config.with_extension(format!("json.ideuh-{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&json)? + "\n")?;
    std::fs::rename(&tmp, config)?;
    Ok(true)
}

/// Confiance au projet ouvert avant d'y lancer une session interactive (réglage
/// `[claude] trust_projects`) ; un échec n'empêche pas la session (Claude posera la question).
pub fn ensure_trusted(root: &Path, settings: &crate::settings::Settings) {
    if !settings.claude.trust_projects {
        return;
    }
    if let Some(config) = global_config()
        && let Err(e) = trust_in(&config, root, dirs::home_dir().as_deref())
    {
        eprintln!("[ideuh] confiance de Claude pour {} : {e}", root.display());
    }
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
pub(crate) fn frontmatter(text: &str) -> (HashMap<String, String>, &str) {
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
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut value = value.trim().to_string();
        if value.starts_with('>') || value.starts_with('|') {
            let mut block = Vec::new();
            while let Some(next) = lines
                .peek()
                .filter(|l| l.starts_with([' ', '\t']) || l.trim().is_empty())
            {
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

/// Première ligne non vide, sans ses `#` : description d'un fichier qui n'en déclare pas.
pub(crate) fn first_line(body: &str) -> String {
    body.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn read_command(path: &Path, name: String, source: &str, kind: &'static str) -> Option<CustomCommand> {
    let text = std::fs::read_to_string(path).ok()?;
    let (meta, body) = frontmatter(&text);
    if meta.get("user-invocable").is_some_and(|v| v == "false") {
        return None;
    }
    let description = meta
        .get("description")
        .cloned()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| first_line(body));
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
                let name = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(":");
                out.extend(read_command(&path, format!("{prefix}{name}"), source, "command"));
            }
        }
    }
    walk(dir, dir, prefix, source, out);
}

/// Les `<nom>/SKILL.md` présents sous `dir`, triés par nom de dossier. Un lien cassé ou un
/// dossier nommé `SKILL.md` en fait partie : à l'appelant de vérifier qu'il s'agit d'un fichier.
pub(crate) fn skill_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|entry| (entry.file_name().slash(), entry.path().join("SKILL.md")))
        .filter(|(_, file)| file.symlink_metadata().is_ok())
        .collect();
    files.sort();
    files
}

/// `skills/<nom>/SKILL.md`.
fn scan_skills(dir: &Path, prefix: &str, source: &str, out: &mut Vec<CustomCommand>) {
    for (dir_name, file) in skill_files(dir) {
        if !file.is_file() {
            continue;
        }
        let name = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| frontmatter(&t).0.get("name").cloned())
            .filter(|n| !n.is_empty())
            .unwrap_or(dir_name);
        out.extend(read_command(&file, format!("{prefix}{name}"), source, "skill"));
    }
}

fn read_json(path: PathBuf) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Tous les `installPath` de `installed_plugins.json`, plugins désactivés compris.
pub(crate) fn plugin_install_paths(claude_dir: &Path) -> Vec<PathBuf> {
    let installed = read_json(claude_dir.join("plugins/installed_plugins.json"));
    let plugins = installed.as_ref().and_then(|i| i.get("plugins")?.as_object());
    plugins
        .into_iter()
        .flat_map(|plugins| plugins.values())
        .filter_map(|installs| installs.as_array())
        .flatten()
        .filter_map(|install| install.get("installPath")?.as_str())
        .map(PathBuf::from)
        .collect()
}

/// Plugins installés et non désactivés (`enabledPlugins` des réglages de Claude).
pub(crate) fn installed_plugins(claude_dir: &Path) -> Vec<(String, PathBuf)> {
    let Some(installed) = read_json(claude_dir.join("plugins/installed_plugins.json")) else {
        return vec![];
    };
    let enabled = read_json(claude_dir.join("settings.json"))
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

/// Commandes et skills du plugin intégré d'IDEuh sous `dir`, sous le préfixe `prefix`
/// (`ideuh:`), source « IDEuh ».
pub fn plugin_commands(dir: &Path, prefix: &str) -> Vec<CustomCommand> {
    let mut found = Vec::new();
    scan_commands(&dir.join("commands"), prefix, "IDEuh", &mut found);
    scan_skills(&dir.join("skills"), prefix, "IDEuh", &mut found);
    found
}

/// `builtin` : dossier du plugin intégré d'IDEuh (voir handoff.rs), source « IDEuh ».
pub fn custom_commands(root: &Path, claude_dir: Option<&Path>, builtin: Option<&Path>) -> Vec<CustomCommand> {
    let mut found = Vec::new();
    if let Some(dir) = builtin {
        found.extend(plugin_commands(dir, "ideuh:"));
    }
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

/// Commandes proposées à l'autocomplétion dans le projet `root`, plugin intégré compris.
pub async fn project_commands(core: &Core, root: &str) -> Result<Vec<CustomCommand>> {
    let root = guard::check(core, root)?;
    let claude_dir = core.paths.claude.clone();
    // Plugin désactivé : rien n'est généré, et ses commandes disparaissent de l'autocomplétion.
    let plugin_enabled = core.settings.get().plugins.claude_enabled;
    let core = core.clone();
    // Lecture et écriture disque du plugin : dans le bloc bloquant, pas dans le runtime async.
    blocking(move || {
        let builtin = if plugin_enabled {
            crate::handoff::ensure_plugin(&core, &root).ok()
        } else {
            None
        };
        Ok(custom_commands(&root, claude_dir.as_deref(), builtin.as_deref()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_oneshot_replies() {
        assert_eq!(reply_text(r#"{"is_error":false,"result":" ok\n"}"#, "x").unwrap(), "ok");
        let err = reply_text(r#"{"is_error":true,"result":"quota"}"#, "x").unwrap_err();
        assert_eq!(err.to_string(), "x : quota");
        assert!(reply_text("Error: boom", "x").unwrap_err().to_string().contains("boom"));
        // Sortie structurée absente : repli sur le texte final, s'il est du JSON.
        let v: serde_json::Value = reply_structured(r#"{"result":"{\"a\":1}"}"#, "x").unwrap();
        assert_eq!(v["a"], 1);
        assert!(reply_structured::<serde_json::Value>(r#"{"result":"non"}"#, "x").is_err());
    }

    #[test]
    fn trusts_projects_once() {
        let dir = std::env::temp_dir().join(format!("ideuh-trust-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("home/code/projet/sous")).unwrap();
        // Forme longue du dossier temporaire (sous Windows, il peut être en 8.3 : RUNNER~1), comme
        // la racine d'un projet ouvert dans IDEuh.
        let dir = dir.canonical().unwrap();
        let (home, project) = (dir.join("home"), dir.join("home/code/projet"));
        let config = dir.join(".claude.json");
        std::fs::write(
            &config,
            r#"{"numStartups": 3, "projects": {"/autre": {"hasTrustDialogAccepted": false}}}"#,
        )
        .unwrap();

        assert!(trust_in(&config, &project, Some(&home)).unwrap());
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        let key = project.canonical().unwrap().slash();
        assert_eq!(json["projects"][&key]["hasTrustDialogAccepted"], true);
        // Le reste du fichier est conservé, dans le même ordre.
        assert_eq!(json["numStartups"], 3);
        assert_eq!(json.as_object().unwrap().keys().next().unwrap(), "numStartups");
        // Déjà de confiance (lui ou un parent) : rien à écrire.
        assert!(!trust_in(&config, &project, Some(&home)).unwrap());
        assert!(!trust_in(&config, &project.join("sous"), Some(&home)).unwrap());
        // Dossier personnel ou racine : jamais automatiquement.
        assert!(!trust_in(&config, &home, Some(&home)).unwrap());
        assert!(!trust_in(&config, Path::new("/"), Some(&home)).unwrap());
        crate::test_util::remove_dir(dir);
    }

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
        let (m, body) =
            frontmatter("---\nname: x\ndescription: \"Fait \\\"ceci\\\"\"\nargument-hint: [cible]\n---\n\n# Titre\n");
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
        write(
            user.join("skills/revue/SKILL.md"),
            "---\nname: revue\ndescription: Revue perso\n---\n",
        );
        write(
            user.join("skills/cache/SKILL.md"),
            "---\ndescription: Interne\nuser-invocable: false\n---\n",
        );
        write(
            project.join(".claude/commands/front/test.md"),
            "Lance les tests du front\n",
        );
        write(
            project.join(".claude/skills/revue/SKILL.md"),
            "---\ndescription: Revue du projet\n---\n",
        );
        write(
            user.join("plugins/cache/p/1/commands/aide.md"),
            "---\ndescription: Aide\nargument-hint: <sujet>\n---\n",
        );
        write(
            user.join("plugins/installed_plugins.json"),
            &format!(
                r#"{{"plugins":{{"p@m":[{{"installPath":"{}"}}]}}}}"#,
                user.join("plugins/cache/p/1").slash()
            ),
        );
        let list = custom_commands(&project, Some(&user), None);
        let names: Vec<_> = list.iter().map(|c| (c.name.as_str(), c.source.as_str())).collect();
        assert_eq!(
            names,
            [("front:test", "projet"), ("p:aide", "plugin p"), ("revue", "projet")]
        );
        assert_eq!(list[0].description, "Lance les tests du front");
        assert_eq!(list[1].argument_hint.as_deref(), Some("<sujet>"));
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn builtin_plugin_commands_are_listed_with_ideuh_source() {
        let base = std::env::temp_dir().join(format!("ideuh-claude-cli-builtin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        std::fs::create_dir_all(&root).unwrap();
        let plugin = crate::handoff::ensure_plugin_in(&base, None, &root).unwrap();
        let list = custom_commands(&root, None, Some(&plugin));
        let names: Vec<_> = list.iter().map(|c| (c.name.as_str(), c.source.as_str())).collect();
        assert_eq!(
            names,
            [
                ("ideuh:handoff", "IDEuh"),
                ("ideuh:ideuh", "IDEuh"),
                ("ideuh:reprise", "IDEuh")
            ]
        );
        assert_eq!(plugin_commands(&plugin, "ideuh:").len(), 3);
        assert!(!list[0].description.is_empty());
        crate::test_util::remove_dir(base);
    }
}

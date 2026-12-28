//! Codex CLI : binaire, appels ponctuels (`codex exec`) à la place de `claude -p` (Planner,
//! relecture, exploration, message de commit) quand le réglage du rôle le demande.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use crate::assistants::AssistantId;
use crate::core::Core;
use crate::error::{Error, Result};

/// Codex CLI : chemin des réglages, sinon recherché dans le PATH et les dossiers d'outils.
pub(crate) fn program(configured: &str) -> Result<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        return Ok(configured.into());
    }
    crate::tasks::find_in_path("codex").ok_or_else(|| {
        Error::msg(
            "Codex CLI introuvable : installez-le (npm install -g @openai/codex) ou indiquez son \
             chemin dans Préférences > Assistants",
        )
    })
}

/// Serveur Ollama joignable (adresse de `OLLAMA_HOST`, sinon locale par défaut).
pub(crate) fn ollama_ready() -> Result<()> {
    let host = std::env::var("OLLAMA_HOST").unwrap_or_default();
    let host = host.trim().trim_start_matches("http://");
    let addr = if host.is_empty() { "127.0.0.1:11434" } else { host };
    let reachable = std::net::ToSocketAddrs::to_socket_addrs(addr)
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok());
    if reachable {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "Ollama ne répond pas ({addr}) : lancez « ollama serve » (ou le service ollama), puis relancez"
        )))
    }
}

/// Commande `codex exec` de base : dossier, environnement, modèle, fournisseur local.
pub(crate) fn exec_command(
    settings: &crate::settings::Settings,
    engine: AssistantId,
    cwd: &Path,
    model: Option<&str>,
) -> Result<Command> {
    if engine == AssistantId::LOCAL {
        ollama_ready()?;
    }
    let mut cmd = Command::new(program(&settings.tasks.codex_binary)?);
    cmd.current_dir(cwd);
    crate::process::child_env(&mut cmd);
    cmd.arg("exec");
    cmd.args(["--json", "--skip-git-repo-check"]);
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        cmd.args(["-m", model.trim()]);
    }
    if engine == AssistantId::LOCAL {
        cmd.args(["-c", "model_provider=\"ollama\""]);
    }
    Ok(cmd)
}

/// Options d'une session interactive de Codex : modèle, mode sans restriction, serveur MCP
/// d'IDEuh (orchestrateur pilotable depuis la conversation).
pub(crate) fn interactive_args(
    core: &Core,
    root: &Path,
    settings: &crate::settings::Settings,
    model: Option<&str>,
    bypass: bool,
) -> Vec<String> {
    let mut args = Vec::new();
    let model = model.unwrap_or(&settings.assistants.codex_model).trim();
    if !model.is_empty() {
        args.extend(["-m".to_string(), model.to_string()]);
    }
    if bypass {
        args.push("--dangerously-bypass-approvals-and-sandbox".into());
    }
    args.extend(crate::mcp::codex_config_args(core, root));
    args
}

/// Marque `dir` comme dossier de confiance pour Codex (`[projects."<dir>"] trust_level =
/// "trusted"` de ~/.codex/config.toml), comme en répondant oui à sa question au premier
/// lancement. Rien si un dossier parent l'est déjà, ni pour la racine ou le dossier personnel.
/// Ajouté en fin de fichier : le reste (commentaires compris) n'est pas réécrit.
pub(crate) fn trust_in(config: &Path, dir: &Path, home: Option<&Path>) -> Result<bool> {
    use crate::platform::{Canonicalize, Slash};
    // Dossier absent : on canonise son ancêtre existant le plus proche, pour comparer aux
    // chemins déjà enregistrés (sous Windows, un nom court comme RUNNER~1 sinon reste tel quel).
    let dir = dir
        .ancestors()
        .find_map(|a| {
            let rest = dir.strip_prefix(a).ok()?;
            let c = a.canonical().ok()?;
            Some(if rest.as_os_str().is_empty() { c } else { c.join(rest) })
        })
        .unwrap_or_else(|| dir.to_path_buf());
    if dir.parent().is_none() || home.is_some_and(|h| dir == h || h.starts_with(&dir)) {
        return Ok(false);
    }
    let text = match std::fs::read_to_string(config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let parsed: toml::Table =
        toml::from_str(&text).map_err(|e| Error::msg(format!("{} illisible : {e}", config.display())))?;
    let trusted = |p: &Path| {
        parsed
            .get("projects")
            .and_then(|t| t.get(p.slash().as_str()))
            .and_then(|t| t.get("trust_level"))
            .and_then(|v| v.as_str())
            == Some("trusted")
    };
    if dir.ancestors().any(trusted) {
        return Ok(false);
    }
    let key = toml::Value::String(dir.slash()).to_string();
    let sep = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let text = format!("{text}{sep}\n[projects.{key}]\ntrust_level = \"trusted\"\n");
    if let Some(parent) = config.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = config.with_extension(format!("toml.ideuh-{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, config)?;
    Ok(true)
}

/// Confiance de Codex pour `dir`, si le réglage `claude.trust_projects` le permet.
pub(crate) fn ensure_trusted(dir: &Path, settings: &crate::settings::Settings) {
    if !settings.claude.trust_projects {
        return;
    }
    let Some(config) = crate::codex_sessions::codex_home().map(|h| h.join("config.toml")) else {
        return;
    };
    if let Err(e) = trust_in(&config, dir, dirs::home_dir().as_deref()) {
        eprintln!("[ideuh] confiance de Codex pour {} : {e}", dir.display());
    }
}

/// Schéma accepté par la sortie structurée de Codex (mode strict) : chaque objet ferme ses
/// propriétés et les exige toutes, les facultatives devenant « ou null ».
pub(crate) fn strict_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if k == "properties" {
                    continue;
                }
                out.insert(k.clone(), strict_schema(v));
            }
            if let Some(Value::Object(props)) = map.get("properties") {
                let required: Vec<&str> = map
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|r| r.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mut strict = serde_json::Map::new();
                for (name, prop) in props {
                    let mut prop = strict_schema(prop);
                    if !required.contains(&name.as_str()) {
                        prop = nullable(prop);
                    }
                    strict.insert(name.clone(), prop);
                }
                out.insert(
                    "required".into(),
                    Value::from(props.keys().cloned().collect::<Vec<_>>()),
                );
                out.insert("properties".into(), Value::Object(strict));
                out.insert("additionalProperties".into(), Value::Bool(false));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strict_schema).collect()),
        other => other.clone(),
    }
}

fn nullable(mut prop: Value) -> Value {
    if let Some(t) = prop.get("type").cloned() {
        let types = match t {
            Value::String(s) => vec![Value::String(s), json!("null")],
            Value::Array(mut a) => {
                a.push(json!("null"));
                a
            }
            other => vec![other],
        };
        prop["type"] = Value::Array(types);
        // Une énumération doit aussi admettre null.
        if let Some(Value::Array(values)) = prop.get_mut("enum") {
            values.push(Value::Null);
        }
    }
    prop
}

/// Retire les champs null (champs facultatifs non remplis) avant la lecture par serde.
pub(crate) fn strip_nulls(v: Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_nulls).collect()),
        other => other,
    }
}

/// Fin d'un `codex exec --json` : dernier message de l'agent, jetons, ou l'erreur.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ExecReply {
    pub text: String,
    pub error: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

pub(crate) fn read_events(stdout: &str) -> ExecReply {
    let mut reply = ExecReply::default();
    let mut done = false;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str().unwrap_or("") {
            "item.completed" if v["item"]["type"] == "agent_message" => {
                reply.text = v["item"]["text"].as_str().unwrap_or("").to_string();
            }
            "turn.completed" => {
                done = true;
                let u = &v["usage"];
                reply.input_tokens = u["input_tokens"].as_i64();
                reply.output_tokens = u["output_tokens"].as_i64();
            }
            "turn.failed" => {
                reply.error = Some(v["error"]["message"].as_str().unwrap_or("échec de Codex").to_string());
            }
            "error" if reply.error.is_none() => reply.error = v["message"].as_str().map(String::from),
            _ => {}
        }
    }
    if !done && reply.error.is_none() {
        reply.error = Some("Codex s'est arrêté sans réponse".into());
    }
    reply
}

/// Appel ponctuel en lecture seule. Rend la sortie au format de `claude -p` (texte brut, ou
/// JSON `result` / `structured_output` avec `schema`) : les appelants n'ont pas à savoir qui a
/// répondu.
#[allow(clippy::too_many_arguments)]
pub(crate) fn oneshot(
    settings: &crate::settings::Settings,
    engine: AssistantId,
    what: &str,
    model: Option<&str>,
    effort: &str,
    schema: Option<&str>,
    timeout: Duration,
    cancel: Option<&crate::process::Cancel>,
    cwd: &Path,
    prompt: &str,
) -> Result<String> {
    let mut cmd = exec_command(settings, engine, cwd, model)?;
    // Lecture seule, jamais de question (personne pour répondre), rien dans l'historique de
    // Codex.
    cmd.args(["-s", "read-only", "-c", "approval_policy=\"never\"", "--ephemeral"]);
    if !effort.trim().is_empty() {
        cmd.args([
            "-c",
            &format!(
                "model_reasoning_effort={}",
                toml::Value::String(effort.trim().to_string())
            ),
        ]);
    }
    let schema_file = match schema.filter(|s| !s.is_empty()) {
        Some(s) => {
            let value: Value = serde_json::from_str(s)?;
            let dir = crate::platform::runtime_dir().join("ideuh").join("codex-schemas");
            std::fs::create_dir_all(&dir)?;
            let file = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
            std::fs::write(&file, serde_json::to_string(&strict_schema(&value))?)?;
            cmd.arg("--output-schema").arg(&file);
            Some(file)
        }
        None => None,
    };
    let mut run = crate::process::Run::new(what, timeout).stdin(prompt.as_bytes());
    if let Some(cancel) = cancel {
        run = run.cancel(cancel);
    }
    let out = run.exec(cmd);
    if let Some(f) = schema_file {
        let _ = std::fs::remove_file(f);
    }
    let reply = read_events(&out?.stdout);
    let usage = json!({ "input_tokens": reply.input_tokens, "output_tokens": reply.output_tokens });
    if let Some(e) = reply.error {
        // Texte brut attendu : l'erreur tout de suite ; JSON : signalée comme par Claude.
        return match schema {
            None => Err(Error::msg(format!("{what} : {e}"))),
            Some(_) => Ok(json!({ "is_error": true, "result": e, "usage": usage }).to_string()),
        };
    }
    match schema {
        None => Ok(reply.text),
        Some("") => Ok(json!({ "is_error": false, "result": reply.text, "usage": usage }).to_string()),
        Some(_) => {
            let structured = serde_json::from_str::<Value>(reply.text.trim())
                .map(strip_nulls)
                .unwrap_or(Value::Null);
            Ok(json!({
                "is_error": false,
                "result": reply.text,
                "structured_output": structured,
                "usage": usage,
            })
            .to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_schemas_strict() {
        let schema = json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "tasks": { "type": "array", "items": { "type": "object", "properties": {
                    "id": { "type": "string" },
                    "command": { "type": "string" },
                    "risk": { "type": "string", "enum": ["low", "high"] }
                }, "required": ["id"] } }
            },
            "required": ["title", "tasks"]
        });
        let strict = strict_schema(&schema);
        assert_eq!(strict["additionalProperties"], false);
        let item = &strict["properties"]["tasks"]["items"];
        assert_eq!(item["required"], json!(["id", "command", "risk"]));
        assert_eq!(item["properties"]["command"]["type"], json!(["string", "null"]));
        assert_eq!(item["properties"]["risk"]["enum"], json!(["low", "high", null]));
        assert_eq!(item["properties"]["id"]["type"], "string");
        assert_eq!(
            strip_nulls(json!({ "a": null, "b": [{ "c": null, "d": 1 }] })),
            json!({ "b": [{ "d": 1 }] })
        );
    }

    #[test]
    fn reads_exec_events() {
        let out = [
            r#"{"type":"thread.started","thread_id":"t"}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"premier"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"ok\":true}"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":3}}"#,
        ]
        .join("\n");
        let r = read_events(&out);
        assert_eq!(
            (r.text.as_str(), r.input_tokens, r.error),
            ("{\"ok\":true}", Some(10), None)
        );
        let failed = read_events(r#"{"type":"turn.failed","error":{"message":"quota"}}"#);
        assert_eq!(failed.error.as_deref(), Some("quota"));
        assert!(read_events("").error.is_some());
    }

    /// Appel réel à Codex (réseau, compte) : `cargo test codex_live -- --ignored`.
    #[test]
    #[ignore]
    fn codex_live_structured_reply() {
        let schema = r#"{"type":"object","properties":{"answer":{"type":"string"},"note":{"type":"string"}},"required":["answer"]}"#;
        let out = oneshot(
            &crate::settings::Settings::default(),
            AssistantId::CODEX,
            "test",
            None,
            "",
            Some(schema),
            Duration::from_secs(180),
            None,
            &std::env::temp_dir(),
            "Réponds avec answer = \"ok\".",
        )
        .unwrap();
        #[derive(serde::Deserialize)]
        struct Reply {
            answer: String,
        }
        let r: Reply = crate::claude_cli::reply_structured(&out, "test").unwrap();
        assert_eq!(r.answer, "ok");
    }

    #[test]
    fn trusts_projects_for_codex() {
        let dir = std::env::temp_dir().join(format!("ideuh-codex-trust-{}", uuid::Uuid::new_v4()));
        let project = dir.join("jeu");
        std::fs::create_dir_all(&project).unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "# mes réglages\nmodel = \"gpt-5.5\"").unwrap();
        assert!(trust_in(&config, &project, None).unwrap());
        assert!(!trust_in(&config, &project, None).unwrap(), "déjà de confiance");
        assert!(
            !trust_in(&config, &project.join("sous"), None).unwrap(),
            "parent de confiance"
        );
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("# mes réglages"));
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5.5"));
        crate::test_util::remove_dir(dir);
    }
}

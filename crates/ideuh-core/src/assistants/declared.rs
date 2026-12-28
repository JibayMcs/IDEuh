//! Assistants déclarés par configuration (`[[assistants.custom]]` des réglages) : une commande
//! décrite par un gabarit, et un format de flux parmi ceux que le cœur sait lire.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Assistant, AssistantId, Capabilities, Chat, ConversationSession, HeadlessTurn, LogEntry, SessionCommand,
    TaskSession, TurnEvent, TurnReader, claude, codex, first_line, some_model,
};
use crate::claude_cli::Oneshot;
use crate::core::Core;
use crate::error::{Error, Result};
use crate::settings::{Assistants, Rung, Settings};
use crate::tasks::Autonomy;

/// Déclaration d'un assistant, telle qu'écrite dans les réglages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Declaration {
    pub id: String,
    /// Nom affiché ; vide = l'identifiant.
    pub name: String,
    /// Nom cherché dans le PATH, ou chemin.
    pub binary: String,
    /// Format de la sortie : [`STREAMS`].
    pub stream: String,
    /// Arguments d'un tour sans interface.
    pub command: Vec<String>,
    /// Arguments d'un tour qui reprend une session.
    pub resume_command: Vec<String>,
    /// Arguments d'un appel ponctuel en lecture seule (Planner, relecture, exploration).
    pub oneshot_command: Vec<String>,
    /// Arguments d'une session dans un terminal, neuve puis reprise.
    pub interactive_command: Vec<String>,
    pub interactive_resume_command: Vec<String>,
    /// Arguments mis à la place de `{autonomy}`.
    pub auto_args: Vec<String>,
    pub edits_args: Vec<String>,
    pub bypass_args: Vec<String>,
    /// Variables d'environnement, « NOM=valeur » (liste : la casse des noms est gardée).
    pub env: Vec<String>,
    /// Modèle par défaut.
    pub model: String,
    /// Modèles proposés ; vide = ceux de l'échelle.
    pub models: Vec<String>,
    pub ladder: Vec<Rung>,
    /// Capacités : [`CAPABILITIES`].
    pub capabilities: Vec<String>,
}

/// Formats de flux lus par le cœur : `claude -p --output-format stream-json`,
/// `codex exec --json`, ou texte brut avec le code de sortie.
pub const STREAMS: [&str; 3] = ["claude", "codex", "text"];
/// Capacités qu'un assistant déclaré peut annoncer (ni hooks, ni quotas, ni bubblewrap : le
/// cœur ne sait les fournir que pour les assistants intégrés).
pub const CAPABILITIES: [&str; 3] = ["resume", "mcp", "effort"];
/// Variables d'un gabarit ; `{autonomy}` occupe un argument à lui seul.
const VARIABLES: [&str; 7] = ["prompt", "model", "effort", "session", "cwd", "mcp_config", "autonomy"];
/// Sortie gardée d'un tour en texte brut (fin du texte).
const TEXT_KEPT: usize = 20_000;

/// Identifiant acceptable : minuscules, chiffres, `-` et `_`, commençant par une lettre.
pub(super) fn valid_id(id: &str) -> bool {
    id.len() <= 40
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Identifiant de session utilisable dans un nom de fichier.
fn valid_session(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Variables `{nom}` d'un argument (les accolades d'un JSON littéral n'en sont pas).
fn variables(arg: &str) -> impl Iterator<Item = &str> {
    arg.split('{').skip(1).filter_map(|part| {
        let (name, _) = part.split_once('}')?;
        (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(name)
    })
}

impl Declaration {
    /// Refus d'une déclaration invalide, avec la raison (l'identifiant est vérifié à part, par
    /// le registre pour les doublons).
    ///
    /// Lecture seule des appels ponctuels (relecture, planification) : IDEuh ne la contrôle pas.
    /// Elle repose entièrement sur `oneshot_command`, que cette validation ne peut pas juger : un
    /// gabarit qui écrit (sans option de lecture seule de l'outil) écrit pendant une relecture.
    /// Vérifier ce gabarit à la main avant de le déclarer.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !valid_id(&self.id) {
            return Err(format!(
                "identifiant « {} » invalide (minuscules, chiffres, - et _, 40 caractères au plus, une lettre d'abord)",
                self.id
            ));
        }
        if [AssistantId::CLAUDE, AssistantId::CODEX, AssistantId::LOCAL]
            .iter()
            .any(|b| b.as_str() == self.id)
        {
            return Err(format!("identifiant « {} » réservé à un assistant intégré", self.id));
        }
        if self.binary.trim().is_empty() {
            return Err("binary manquant".into());
        }
        if !STREAMS.contains(&self.stream.as_str()) {
            return Err(format!(
                "stream « {} » inconnu (formats : {})",
                self.stream,
                STREAMS.join(", ")
            ));
        }
        if let Some(c) = self.capabilities.iter().find(|c| !CAPABILITIES.contains(&c.as_str())) {
            return Err(format!(
                "capacité « {c} » inconnue (capacités : {})",
                CAPABILITIES.join(", ")
            ));
        }
        if self.command.is_empty() {
            return Err("command manquant".into());
        }
        if !self.command.iter().any(|a| a.contains("{prompt}")) {
            return Err("command doit contenir {prompt}".into());
        }
        // Sans lui, la session d'une tâche s'ouvrirait sans sa consigne.
        if !self.interactive_command.is_empty() && !self.interactive_command.iter().any(|a| a.contains("{prompt}")) {
            return Err("interactive_command doit contenir {prompt}".into());
        }
        let templates = [
            &self.command,
            &self.resume_command,
            &self.oneshot_command,
            &self.interactive_command,
            &self.interactive_resume_command,
            &self.env,
        ];
        for arg in templates.into_iter().flatten() {
            for name in variables(arg) {
                if !VARIABLES.contains(&name) {
                    return Err(format!("variable {{{name}}} inconnue dans « {arg} »"));
                }
                if name == "autonomy" && arg != "{autonomy}" {
                    return Err("{autonomy} occupe un argument à lui seul".into());
                }
                let needed = match name {
                    "effort" => Some("effort"),
                    "mcp_config" => Some("mcp"),
                    _ => None,
                };
                if let Some(c) = needed.filter(|c| !self.has(c)) {
                    return Err(format!("{{{name}}} demande la capacité « {c} »"));
                }
            }
        }
        if self.has("resume") {
            if self.stream == "text" {
                return Err(
                    "capacité « resume » : impossible en texte brut, la session n'y est pas annoncée \
                            (stream claude ou codex)"
                        .into(),
                );
            }
            if !self.resume_command.iter().any(|a| a.contains("{session}"))
                || !self.resume_command.iter().any(|a| a.contains("{prompt}"))
            {
                return Err("capacité « resume » : resume_command doit contenir {session} et {prompt}".into());
            }
        } else if !self.resume_command.is_empty() {
            return Err("resume_command demande la capacité « resume »".into());
        }
        if self.has("resume") {
            if !self.interactive_resume_command.iter().any(|a| a.contains("{session}")) {
                return Err("capacité « resume » : interactive_resume_command doit contenir {session}".into());
            }
        } else if !self.interactive_resume_command.is_empty() {
            return Err("interactive_resume_command demande la capacité « resume »".into());
        }
        let autonomy_args = [&self.auto_args, &self.edits_args, &self.bypass_args];
        if autonomy_args.iter().any(|a| !a.is_empty()) && !self.command.iter().any(|a| a == "{autonomy}") {
            return Err("auto_args, edits_args et bypass_args demandent {autonomy} dans command".into());
        }
        for entry in &self.env {
            let ok = entry
                .split_once('=')
                .is_some_and(|(k, _)| !k.is_empty() && !k.contains(char::is_whitespace));
            if !ok {
                return Err(format!("env « {entry} » : attendu « NOM=valeur »"));
            }
        }
        Ok(())
    }

    fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }
}

/// Raison du refus de chaque déclaration, dans l'ordre ; `None` : acceptée. La première qui prend
/// un identifiant le garde, même invalide.
pub(crate) fn refusals(declarations: &[Declaration]) -> Vec<Option<String>> {
    let mut seen = HashSet::new();
    declarations
        .iter()
        .map(|d| {
            let first = seen.insert(d.id.as_str());
            match d.validate() {
                Err(e) => Some(e),
                Ok(()) => (!first).then(|| format!("identifiant « {} » déjà déclaré", d.id)),
            }
        })
        .collect()
}

/// Valeurs des variables d'un gabarit ; vide : l'argument qui la porte est retiré.
#[derive(Default)]
struct Values<'a> {
    prompt: &'a str,
    model: &'a str,
    effort: &'a str,
    session: &'a str,
    cwd: &'a str,
    mcp_config: &'a str,
}

impl Values<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        Some(match name {
            "prompt" => self.prompt,
            "model" => self.model,
            "effort" => self.effort,
            "session" => self.session,
            "cwd" => self.cwd,
            "mcp_config" => self.mcp_config,
            _ => return None,
        })
    }

    /// Argument rempli, en une passe (une consigne qui contient `{model}` n'est pas relue) ;
    /// `None` : une de ses variables est vide.
    fn fill(&self, arg: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = arg;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.split_once('}').and_then(|(n, tail)| Some((self.get(n)?, tail))) {
                Some(("", _)) => return None,
                Some((value, tail)) => {
                    out.push_str(value);
                    rest = tail;
                }
                None => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        Some(out)
    }

    /// Arguments d'un gabarit. Un argument réduit à une variable vide retire aussi l'option qui
    /// le précède (`--model {model}`).
    fn expand(&self, template: &[String], autonomy: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut option_before = false;
        for arg in template {
            if arg == "{autonomy}" {
                out.extend_from_slice(autonomy);
                option_before = false;
                continue;
            }
            match self.fill(arg) {
                Some(filled) => {
                    option_before = arg.starts_with('-') && !arg.contains('=') && !arg.contains('{');
                    out.push(filled);
                }
                None => {
                    if option_before && arg.starts_with('{') && arg.ends_with('}') {
                        out.pop();
                    }
                    option_before = false;
                }
            }
        }
        out
    }
}

/// Assistant d'une déclaration ; une déclaration invalide reste au registre, pour que les
/// réglages et les graphes qui la nomment restent lisibles, mais refuse tout lancement.
pub struct Declared {
    id: AssistantId,
    name: String,
    declaration: Declaration,
    problem: Option<String>,
}

impl Declared {
    /// `id` : celui de la déclaration, déjà vérifié par [`valid_id`].
    pub(super) fn new(id: AssistantId, declaration: Declaration) -> Self {
        let name = some_model(&declaration.name).unwrap_or_else(|| id.to_string());
        let problem = declaration.validate().err();
        Self {
            id,
            name,
            declaration,
            problem,
        }
    }

    fn check(&self) -> Result<()> {
        match &self.problem {
            Some(p) => Err(Error::msg(format!(
                "assistant « {} » : déclaration invalide : {p}",
                self.id
            ))),
            None => Ok(()),
        }
    }

    fn program(&self) -> Result<PathBuf> {
        let binary = self.declaration.binary.trim();
        let binary = match binary.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().map_or_else(|| binary.into(), |h| h.join(rest)),
            None => PathBuf::from(binary),
        };
        if binary.components().count() > 1 {
            return Ok(binary);
        }
        crate::tasks::find_in_path(&self.declaration.binary).ok_or_else(|| {
            Error::msg(format!(
                "assistant « {} » : « {} » introuvable dans le PATH",
                self.id, self.declaration.binary
            ))
        })
    }

    /// Commande d'un gabarit rempli, dans `cwd`.
    fn command(&self, template: &[String], autonomy: &[String], values: &Values, cwd: &Path) -> Result<Command> {
        let mut cmd = Command::new(self.program()?);
        cmd.current_dir(cwd);
        crate::process::child_env(&mut cmd);
        cmd.args(values.expand(template, autonomy));
        for (name, value) in self.env(values) {
            cmd.env(name, value);
        }
        Ok(cmd)
    }

    fn env(&self, values: &Values) -> Vec<(String, String)> {
        self.declaration
            .env
            .iter()
            .filter_map(|e| e.split_once('='))
            .filter_map(|(k, v)| Some((k.to_string(), values.fill(v)?)))
            .collect()
    }

    /// Écrit la configuration MCP d'IDEuh dans un fichier, si le gabarit la demande.
    fn mcp_file(&self, template: &[String], config: Option<&str>, key: &str) -> Result<String> {
        let wanted = template
            .iter()
            .chain(&self.declaration.env)
            .any(|a| a.contains("{mcp_config}"));
        let Some(config) = config.filter(|_| wanted) else {
            return Ok(String::new());
        };
        if !valid_session(key) {
            return Err(Error::msg(format!(
                "assistant « {} » : identifiant de session « {key} » invalide (lettres, chiffres, - et _)",
                self.id
            )));
        }
        let dir = crate::platform::runtime_dir().join("ideuh").join("declared-mcp");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}-{key}.json", self.id));
        std::fs::write(&file, config)?;
        Ok(file.to_string_lossy().into_owned())
    }

    /// Avertissement d'une reprise de `known` que la déclaration ne permet pas.
    fn resume_warning(&self, known: Option<&str>) -> Option<String> {
        let known = known.filter(|_| !self.capabilities().resume)?;
        Some(format!(
            "assistant « {} » : reprise de la session {known} impossible (capacité « resume » non déclarée), \
             session neuve",
            self.id
        ))
    }

    /// Session à reprendre dans un terminal ; sans la capacité `resume`, aucune : une session neuve
    /// est ouverte, et le journal le dit.
    fn resumable<'a>(&self, known: Option<&'a str>) -> Option<&'a str> {
        match self.resume_warning(known) {
            Some(warning) => {
                eprintln!("[ideuh] {warning}");
                None
            }
            None => known,
        }
    }

    /// Gabarit d'une session dans un terminal, reprise ou neuve.
    fn terminal_template(&self, resume: bool) -> Result<&[String]> {
        let d = &self.declaration;
        let template = if resume {
            &d.interactive_resume_command
        } else {
            &d.interactive_command
        };
        if template.is_empty() {
            return Err(Error::msg(format!("{} : pas de session interactive", self.name)));
        }
        Ok(template)
    }

    fn session_command(&self, template: &[String], autonomy: &[String], values: &Values) -> Result<SessionCommand> {
        Ok(SessionCommand {
            program: self.program()?.to_string_lossy().into_owned(),
            args: values.expand(template, autonomy),
            env: self.env(values),
            plugin: false,
        })
    }

    /// Modèle connu de la déclaration (un alias de Claude n'est gardé que dans ce cas).
    fn knows(&self, model: &str) -> bool {
        let d = &self.declaration;
        d.model == model || d.models.iter().any(|m| m == model) || d.ladder.iter().any(|r| r.model == model)
    }
}

impl Assistant for Declared {
    fn id(&self) -> AssistantId {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: self.declaration.has("resume"),
            mcp: self.declaration.has("mcp"),
            effort: self.declaration.has("effort"),
            ..Default::default()
        }
    }

    fn declared(&self) -> bool {
        true
    }

    fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    fn autonomy_args(&self, _settings: &Settings, autonomy: Autonomy, _shared: Option<&Path>) -> Result<Vec<String>> {
        Ok(match autonomy {
            Autonomy::Auto => &self.declaration.auto_args,
            Autonomy::Edits => &self.declaration.edits_args,
            Autonomy::Bypass => &self.declaration.bypass_args,
        }
        .clone())
    }

    fn turn_command(&self, turn: &HeadlessTurn) -> Result<Command> {
        self.check()?;
        let row = turn.row;
        let shared = crate::tasks::storage::shared_target_for(turn.root, &turn.settings.tasks);
        let resumed = row.executor_session.as_deref().filter(|_| self.capabilities().resume);
        // Sans session à reprendre, chaque tour repart de zéro : règles du worktree et consigne
        // de la tâche rappelées.
        let prompt = match resumed {
            Some(_) => turn.prompt.to_string(),
            None => {
                let system = crate::tasks::agent_system_prompt(
                    row,
                    turn.task,
                    shared.as_deref(),
                    turn.system_extra,
                    turn.read_only,
                );
                let task = if turn.prompt.contains(&row.prompt) {
                    String::new()
                } else {
                    format!("Tâche :\n{}\n\n---\n\n", row.prompt)
                };
                format!("{system}\n\n---\n\n{task}{}", turn.prompt)
            }
        };
        let template = match resumed {
            Some(_) => &self.declaration.resume_command,
            None => &self.declaration.command,
        };
        let model = row
            .model
            .as_deref()
            .and_then(some_model)
            .unwrap_or_else(|| self.declaration.model.trim().to_string());
        let mcp_config = self.mcp_file(template, turn.mcp, &row.session_id)?;
        let values = Values {
            prompt: &prompt,
            model: &model,
            effort: turn.effort.filter(|_| self.capabilities().effort).unwrap_or(""),
            session: resumed.unwrap_or(&row.session_id),
            cwd: &turn.task.cwd,
            mcp_config: &mcp_config,
        };
        let autonomy = self.autonomy_args(turn.settings, row.autonomy, shared.as_deref())?;
        let mut cmd = self.command(template, &autonomy, &values, Path::new(&turn.task.cwd))?;
        cmd.env(crate::hooks::DENY_ENV, serde_json::to_string(turn.denied)?);
        Ok(cmd)
    }

    fn interactive(&self) -> bool {
        !self.declaration.interactive_command.is_empty()
    }

    fn process_name(&self) -> Option<String> {
        let name = Path::new(self.declaration.binary.trim()).file_name()?.to_str()?;
        // Linux coupe le nom d'un processus à 15 octets (`/proc/<pid>/comm`).
        let end = if cfg!(target_os = "linux") {
            name.floor_char_boundary(15)
        } else {
            name.len()
        };
        self.interactive().then(|| name[..end].to_string())
    }

    fn reader(&self) -> Box<dyn TurnReader> {
        match self.declaration.stream.as_str() {
            "claude" => Box::new(ClaudeStream {
                inner: claude::Claude.reader(),
                resume: self.capabilities().resume,
            }),
            "codex" => Box::new(codex::Reader::default()),
            _ => Box::new(Text::default()),
        }
    }

    fn log_entries(&self, line: &Value) -> Vec<LogEntry> {
        match self.declaration.stream.as_str() {
            "claude" => claude::Claude.log_entries(line),
            "codex" => codex::log_entries(line),
            _ => vec![],
        }
    }

    fn read_chat(&self, line: &Value, chat: &mut Chat) -> bool {
        match self.declaration.stream.as_str() {
            "claude" => claude::Claude.read_chat(line, chat),
            _ => chat.push_steps(self.log_entries(line)),
        }
    }

    fn session_started(&self, _cwd: &Path, _session: &str, own: Option<&str>) -> bool {
        self.capabilities().resume && own.is_some()
    }

    fn run_oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String> {
        self.check()?;
        let model = self.oneshot_model(call.model, &settings.assistants.codex_model);
        let template = &self.declaration.oneshot_command;
        if template.is_empty() {
            return Err(Error::msg(format!(
                "{} : l'assistant « {} » n'a pas d'appel ponctuel en lecture seule (oneshot_command \
                 de sa déclaration)",
                call.what, self.id
            )));
        }
        let schema = call.schema.filter(|s| !s.is_empty());
        let prompt = match schema {
            None => prompt.to_string(),
            Some(s) => format!("{prompt}\n\nRéponds uniquement par un objet JSON conforme à ce schéma :\n{s}"),
        };
        let values = Values {
            prompt: &prompt,
            model: model.as_deref().unwrap_or(""),
            effort: if self.capabilities().effort {
                call.effort.trim()
            } else {
                ""
            },
            session: "",
            cwd: &cwd.to_string_lossy(),
            mcp_config: "",
        };
        let cmd = self.command(template, &[], &values, cwd)?;
        let mut run = crate::process::Run::new(call.what, call.timeout);
        // Sans {prompt} dans le gabarit, la consigne est donnée sur l'entrée standard.
        if !template.iter().any(|a| a.contains("{prompt}")) {
            run = run.stdin(prompt.as_bytes());
        }
        if let Some(cancel) = call.cancel {
            run = run.cancel(cancel);
        }
        let stdout = run.exec(cmd)?.stdout;
        let mut reader = self.reader();
        let mut events: Vec<TurnEvent> = stdout.lines().flat_map(|l| reader.feed_line(l)).collect();
        events.extend(reader.finish(true));
        let done = events.into_iter().rev().find_map(|e| match e {
            TurnEvent::Done { ok, text, .. } => Some((ok, text)),
            _ => None,
        });
        let (ok, text) = done.ok_or_else(|| {
            Error::msg(format!(
                "{} : réponse illisible{}",
                call.what,
                reader.last_error().map(|e| format!(" ({e})")).unwrap_or_default()
            ))
        })?;
        match call.schema {
            None if ok => Ok(text),
            None => Err(Error::msg(format!("{} : {text}", call.what))),
            Some(_) => {
                // Même forme que `claude -p --output-format json`.
                let structured = schema.and_then(|_| json_object(&text));
                Ok(json!({ "is_error": !ok, "result": text, "structured_output": structured }).to_string())
            }
        }
    }

    fn agent_model(&self, model: &str) -> Option<String> {
        some_model(model).filter(|m| !claude::is_alias(m) || self.knows(m))
    }

    fn oneshot_model(&self, model: &str, _default: &str) -> Option<String> {
        self.agent_model(model).or_else(|| some_model(&self.declaration.model))
    }

    fn ladder<'a>(&'a self, _settings: &'a Assistants) -> &'a [Rung] {
        &self.declaration.ladder
    }

    fn models(&self, settings: &Assistants) -> Vec<String> {
        if self.declaration.models.is_empty() {
            super::ladder_models(self.ladder(settings))
        } else {
            self.declaration.models.clone()
        }
    }

    /// Session de terminal : une session neuve, ou la reprise de `session.resume` quand IDEuh la
    /// connaît (gabarit `interactive_resume_command`, capacité `resume` ; sans elle, session neuve
    /// et avertissement au journal). L'outil n'annonce pas ses sessions de terminal : IDEuh ne sait donc pas en reprendre une seule
    /// de lui-même ([`Assistant::tool_session`]).
    fn interactive_command(&self, core: &Core, session: &ConversationSession) -> Result<SessionCommand> {
        self.check()?;
        let d = &self.declaration;
        let resumed = self.resumable(session.resume);
        let template = self.terminal_template(resumed.is_some())?;
        let config = self
            .capabilities()
            .mcp
            .then(|| mcp_config(core, session.root))
            .flatten();
        let mcp_file = self.mcp_file(template, config.as_deref(), session.id)?;
        let values = Values {
            model: d.model.trim(),
            session: resumed.unwrap_or(session.id),
            cwd: &session.root.to_string_lossy(),
            mcp_config: &mcp_file,
            ..Default::default()
        };
        let autonomy: &[String] = if session.bypass { &d.bypass_args } else { &[] };
        self.session_command(template, autonomy, &values)
    }

    fn tool_session<'a>(&self, _id: &'a str, recorded: Option<&'a str>) -> Option<&'a str> {
        recorded
    }

    /// Session d'une tâche : reprise de celle de son agent s'il en a annoncé une, sinon neuve
    /// avec la consigne.
    fn task_command(&self, session: &TaskSession) -> Result<SessionCommand> {
        self.check()?;
        let (row, task, settings) = (session.row, session.task, session.settings);
        // Sans reprise possible : session neuve, avec la consigne.
        let resumed = self.resumable(row.executor_session.as_deref());
        let template = self.terminal_template(resumed.is_some())?;
        let shared = crate::tasks::storage::shared_target_for(session.root, &settings.tasks);
        let prompt = if resumed.is_none() && !row.prompt.is_empty() {
            let system = crate::tasks::agent_system_prompt(row, task, shared.as_deref(), "", session.read_only);
            format!("{system}\n\n---\n\n{}", row.prompt)
        } else {
            String::new()
        };
        let model = row
            .model
            .as_deref()
            .and_then(|m| self.agent_model(m))
            .unwrap_or_else(|| self.declaration.model.trim().to_string());
        let values = Values {
            prompt: &prompt,
            model: &model,
            session: resumed.unwrap_or(&row.session_id),
            cwd: &task.cwd,
            ..Default::default()
        };
        let autonomy = self.autonomy_args(settings, row.autonomy, shared.as_deref())?;
        self.session_command(template, &autonomy, &values)
    }
}

/// Contenu de la variable `{mcp_config}` : le serveur d'IDEuh, au format `mcpServers`.
pub(crate) fn mcp_config(core: &Core, root: &Path) -> Option<String> {
    crate::mcp::conversation_server(core, root).map(|server| claude::mcp_config(&server))
}

/// Premier objet JSON d'un texte (réponse entourée de prose ou d'un bloc de code).
fn json_object(text: &str) -> Option<Value> {
    let (start, end) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// Flux de Claude Code d'un autre outil : la session est celle qu'il annonce à son démarrage.
struct ClaudeStream {
    inner: Box<dyn TurnReader>,
    resume: bool,
}

impl TurnReader for ClaudeStream {
    fn feed(&mut self, v: &Value) -> Vec<TurnEvent> {
        if self.resume && v["type"] == "system" && v["subtype"] == "init" {
            return v["session_id"]
                .as_str()
                .map(|id| TurnEvent::Session(id.to_string()))
                .into_iter()
                .collect();
        }
        self.inner.feed(v)
    }
}

/// Texte brut : chaque ligne est une activité, la sortie entière la réponse, et le code de
/// sortie dit la réussite.
#[derive(Default)]
struct Text {
    output: String,
    error: Option<String>,
}

impl TurnReader for Text {
    fn feed(&mut self, _line: &Value) -> Vec<TurnEvent> {
        vec![]
    }

    fn feed_line(&mut self, line: &str) -> Vec<TurnEvent> {
        self.output.push_str(line);
        self.output.push('\n');
        if self.output.len() > 2 * TEXT_KEPT {
            let cut = self.output.ceil_char_boundary(self.output.len() - TEXT_KEPT);
            self.output.drain(..cut);
        }
        let activity = first_line(line, 120);
        (!activity.is_empty())
            .then_some(TurnEvent::Activity(activity))
            .into_iter()
            .collect()
    }

    fn finish(&mut self, success: bool) -> Vec<TurnEvent> {
        let text = self.output.trim().to_string();
        if success {
            return vec![TurnEvent::Done {
                ok: true,
                text,
                usage: Default::default(),
            }];
        }
        let lines: Vec<&str> = text.lines().rev().take(8).collect();
        self.error = Some(lines.into_iter().rev().collect::<Vec<_>>().join("\n")).filter(|t: &String| !t.is_empty());
        vec![]
    }

    fn last_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Ligne du journal : marquée, pour que le détail du nœud la retrouve.
    fn journal<'a>(&self, line: &'a str) -> Cow<'a, str> {
        Cow::Owned(json!({ "type": super::TEXT_LINE, "text": line }).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn valid() -> Declaration {
        Declaration {
            id: "agent".into(),
            binary: "agent".into(),
            stream: "text".into(),
            command: strings(&["run", "{prompt}"]),
            ..Default::default()
        }
    }

    #[test]
    fn refuses_invalid_declarations() {
        assert_eq!(valid().validate(), Ok(()));
        let refused = |change: fn(&mut Declaration), expected: &str| {
            let mut d = valid();
            change(&mut d);
            let err = d.validate().unwrap_err();
            assert!(err.contains(expected), "{err} (attendu : {expected})");
        };
        refused(|d| d.id = "Mon Agent".into(), "identifiant");
        refused(|d| d.id = "codex".into(), "réservé");
        refused(|d| d.binary = " ".into(), "binary");
        refused(|d| d.stream = "xml".into(), "stream « xml » inconnu");
        refused(|d| d.command = vec![], "command manquant");
        refused(|d| d.command = vec!["run".into()], "{prompt}");
        refused(
            |d| d.interactive_command = vec!["chat".into()],
            "interactive_command doit contenir {prompt}",
        );
        refused(|d| d.command.push("{modele}".into()), "variable {modele} inconnue");
        refused(|d| d.command.push("{effort}".into()), "capacité « effort »");
        refused(|d| d.command.push("--mcp={mcp_config}".into()), "capacité « mcp »");
        refused(
            |d| d.capabilities = vec!["quotas".into()],
            "capacité « quotas » inconnue",
        );
        refused(|d| d.capabilities = vec!["resume".into()], "texte brut");
        refused(|d| d.resume_command = vec!["{prompt}".into()], "resume_command");
        refused(
            |d| d.interactive_resume_command = vec!["{session}".into()],
            "interactive_resume_command demande",
        );
        refused(|d| d.bypass_args = vec!["--yolo".into()], "{autonomy}");
        refused(|d| d.env = vec!["SANS_VALEUR".into()], "NOM=valeur");
        // Des accolades littérales (JSON) ne sont pas des variables.
        let mut d = valid();
        d.command.push(r#"{"a": 1}"#.into());
        assert_eq!(d.validate(), Ok(()));
    }

    #[test]
    fn resume_needs_a_terminal_template() {
        let mut d = valid();
        d.stream = "claude".into();
        d.capabilities = strings(&["resume"]);
        d.resume_command = strings(&["{session}", "{prompt}"]);
        for template in [vec![], strings(&["chat"])] {
            d.interactive_resume_command = template;
            let err = d.validate().unwrap_err();
            assert!(
                err.contains("interactive_resume_command doit contenir {session}"),
                "{err}"
            );
        }
        d.interactive_resume_command = strings(&["chat", "{session}"]);
        assert_eq!(d.validate(), Ok(()));
    }

    /// Consigne qu'un shell interpréterait.
    const HOSTILE: &str = "a ; $(rm -rf ~) `id` \"double\" 'simple' {model} && b\nligne 2 | c > d";

    /// Déclaration avec reprise, dont les gabarits passent par `/bin/sh`.
    fn hostile_declaration() -> Declaration {
        let mut d = valid();
        d.binary = "/bin/sh".into();
        d.stream = "claude".into();
        d.model = "qwen".into();
        d.capabilities = strings(&["resume"]);
        let print = |marker| strings(&["-c", r#"printf '%s\0' "$@""#, "sh", marker, "{prompt}"]);
        d.command = print("neuf");
        d.resume_command = print("reprise");
        d.resume_command.push("{session}".into());
        d.interactive_command = print("neuf");
        d.interactive_resume_command = strings(&["chat", "{session}"]);
        d.env = strings(&["P={prompt}", "M=x-{model}", "VIDE={effort}", "S={session}"]);
        d.capabilities.push("effort".into());
        d
    }

    #[cfg(unix)]
    fn env_of(cmd: &Command, name: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| *k == name)
            .and_then(|(_, v)| Some(v?.to_string_lossy().into_owned()))
    }

    #[cfg(unix)]
    #[test]
    fn turn_keeps_a_hostile_prompt_in_one_argument() {
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), hostile_declaration());
        assert_eq!(declared.problem(), None);
        let mut fixture = super::super::testing::TaskFixture::new(HOSTILE);
        let run = |fixture: &super::super::testing::TaskFixture| {
            let mut cmd = declared
                .turn_command(&HeadlessTurn {
                    settings: &fixture.settings,
                    root: Path::new(&fixture.task.worktree),
                    row: &fixture.row,
                    task: &fixture.task,
                    prompt: HOSTILE,
                    effort: None,
                    system_extra: "",
                    read_only: &[],
                    denied: &[],
                    hook_socket: None,
                    env: &[],
                    mcp: None,
                })
                .unwrap();
            let out = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
            let args: Vec<String> = out.split_terminator('\0').map(String::from).collect();
            (cmd, args)
        };
        // Tour neuf : la consigne du système précède, dans le même argument.
        let (_, args) = run(&fixture);
        assert_eq!(args.len(), 2, "{args:?}");
        assert_eq!(args[0], "neuf");
        assert!(args[1].ends_with(HOSTILE), "{}", args[1]);
        fixture.row.executor_session = Some("th-1".into());
        let (cmd, args) = run(&fixture);
        assert_eq!(args, ["reprise", HOSTILE, "th-1"]);
        assert_eq!(env_of(&cmd, "P").as_deref(), Some(HOSTILE));
        assert_eq!(env_of(&cmd, "M").as_deref(), Some("x-qwen"));
        assert_eq!(env_of(&cmd, "S").as_deref(), Some("th-1"));
        assert_eq!(env_of(&cmd, "VIDE"), None);
    }

    #[test]
    fn task_session_resumes_or_starts_with_the_prompt() {
        let mut fixture = super::super::testing::TaskFixture::new(HOSTILE);
        let id = AssistantId::stored("agent").unwrap();
        let declared = Declared::new(id, hostile_declaration());
        let command = declared.task_command(&fixture.session()).unwrap();
        assert_eq!(command.args.len(), 5, "{:?}", command.args);
        let prompt = &command.args[4];
        assert!(prompt.ends_with(HOSTILE), "{prompt}");
        let env = |name: &str| command.env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        assert_eq!(env("P"), Some(prompt.as_str()));
        assert_eq!(env("M"), Some("x-qwen"));
        assert_eq!(env("S"), Some("s-1"));
        assert_eq!(env("VIDE"), None);

        fixture.row.executor_session = Some("th-1".into());
        let command = declared.task_command(&fixture.session()).unwrap();
        assert_eq!(command.args, ["chat", "th-1"]);

        // Aucune reprise possible : session neuve, avec la consigne.
        let mut d = hostile_declaration();
        d.capabilities = strings(&["effort"]);
        d.resume_command = vec![];
        d.interactive_resume_command = vec![];
        let declared = Declared::new(id, d);
        let command = declared.task_command(&fixture.session()).unwrap();
        assert_eq!(command.args[3], "neuf");
        let session = command.env.iter().find(|(k, _)| k == "S").map(|(_, v)| v.as_str());
        assert_eq!(session, Some("s-1"));
        assert!(declared.resume_warning(Some("th-1")).is_some());
        assert!(command.args[4].ends_with(HOSTILE), "{:?}", command.args);
    }

    #[test]
    fn expands_templates() {
        let values = Values {
            prompt: "écris {model}",
            model: "",
            session: "s1",
            ..Default::default()
        };
        let template = strings(&[
            "-p",
            "{prompt}",
            "--model",
            "{model}",
            "--effort={effort}",
            "{autonomy}",
            "--session",
            "{session}",
            r#"{"x": 1}"#,
        ]);
        assert_eq!(
            values.expand(&template, &strings(&["--yes"])),
            ["-p", "écris {model}", "--yes", "--session", "s1", r#"{"x": 1}"#]
        );
    }

    #[test]
    fn keeps_models_it_knows() {
        let mut d = valid();
        d.model = "qwen".into();
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), d.clone());
        assert_eq!(declared.agent_model("sonnet"), None);
        assert_eq!(declared.agent_model("llama").as_deref(), Some("llama"));
        assert_eq!(declared.oneshot_model("opus", "gpt-6").as_deref(), Some("qwen"));
        d.models = strings(&["sonnet"]);
        let declared = Declared::new(declared.id(), d);
        assert_eq!(declared.agent_model("sonnet").as_deref(), Some("sonnet"));
    }

    #[test]
    fn invalid_declaration_refuses_to_run() {
        let mut d = valid();
        d.stream = "xml".into();
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), d);
        assert!(declared.problem().unwrap().contains("xml"));
        let err = declared.check().unwrap_err().to_string();
        assert!(err.starts_with("assistant « agent » : déclaration invalide"), "{err}");
    }

    #[test]
    fn opens_a_conversation() {
        let base = std::env::temp_dir().join(format!("ideuh-declared-conv-{}", uuid::Uuid::new_v4()));
        let (core, _) = crate::core::testing::core_in(&base);
        let settings = Settings::default();
        let session = ConversationSession {
            settings: &settings,
            root: &base,
            id: "s-1",
            resume: None,
            bypass: true,
        };
        let mut d = valid();
        d.binary = "/opt/agent".into();
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), d.clone());
        assert!(!declared.interactive());
        assert!(declared.interactive_command(&core, &session).is_err());
        d.interactive_command = strings(&[
            "chat",
            "--session",
            "{session}",
            "--model",
            "{model}",
            "{autonomy}",
            "{prompt}",
        ]);
        d.bypass_args = strings(&["--yes"]);
        d.command.push("{autonomy}".into());
        let declared = Declared::new(declared.id(), d);
        let command = declared.interactive_command(&core, &session).unwrap();
        assert_eq!(command.program, "/opt/agent");
        assert_eq!(command.args, ["chat", "--session", "s-1", "--yes"]);
        assert_eq!(declared.resume_warning(None), None);

        // Reprise demandée sans la capacité « resume » : session neuve, sous l'identifiant d'IDEuh.
        let known = ConversationSession {
            resume: Some("th-1"),
            ..session
        };
        let command = declared.interactive_command(&core, &known).unwrap();
        assert_eq!(command.args, ["chat", "--session", "s-1", "--yes"]);
        let warning = declared.resume_warning(known.resume).unwrap();
        assert!(
            warning.contains("th-1") && warning.contains("session neuve"),
            "{warning}"
        );

        // Avec la capacité : reprise, sans avertissement.
        let declared = Declared::new(declared.id(), hostile_declaration());
        let command = declared.interactive_command(&core, &known).unwrap();
        assert_eq!(command.args, ["chat", "th-1"]);
        assert_eq!(declared.resume_warning(known.resume), None);
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn refuses_a_session_id_unfit_for_a_file_name() {
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), valid());
        let template = strings(&["--mcp", "{mcp_config}"]);
        for key in ["", "..", "../x", "a/b", r"a\b", "a.b", "é"] {
            let err = declared.mcp_file(&template, Some("{}"), key).unwrap_err().to_string();
            assert!(err.contains("identifiant de session"), "{key} : {err}");
        }
        assert!(valid_session("0b9c1f5e-7d1a-4c1e-9a53-2f1f3f0c8d11"));
        assert!(valid_session("Th_1"));
        // Sans configuration MCP à écrire, l'identifiant ne nomme aucun fichier.
        assert_eq!(declared.mcp_file(&[], Some("{}"), "../x").unwrap(), "");
    }

    #[test]
    fn text_keeps_the_end_of_a_long_output() {
        let mut reader = Text::default();
        // « € » : 3 octets ; la coupe, à TEXT_KEPT de la fin, tombe au milieu d'un caractère.
        let line = "€".repeat(2 * TEXT_KEPT / 3 + 1);
        assert!(!line.is_char_boundary(line.len() + 1 - TEXT_KEPT));
        reader.feed_line(&line);
        assert!(reader.output.len() <= TEXT_KEPT, "{}", reader.output.len());
        assert!(reader.output.len() > TEXT_KEPT - 3, "{}", reader.output.len());
        reader.feed_line("fin");
        let events = reader.finish(true);
        let [TurnEvent::Done { ok: true, text, .. }] = &events[..] else {
            panic!("{events:?}");
        };
        assert!(text.starts_with('€') && text.ends_with("€\nfin"));
    }

    #[test]
    fn text_failure_keeps_the_last_eight_lines() {
        let mut reader = Text::default();
        for i in 1..=12 {
            reader.feed_line(&format!("étape {i}"));
        }
        assert!(reader.finish(false).is_empty());
        let expected: Vec<String> = (5..=12).map(|i| format!("étape {i}")).collect();
        assert_eq!(reader.last_error(), Some(expected.join("\n").as_str()));
    }

    /// Lance `script` comme le ferait un tour, et lit sa sortie par le lecteur de l'assistant.
    #[cfg(unix)]
    fn turn(declaration: Declaration, script: &str) -> (Vec<TurnEvent>, Option<String>) {
        let id = AssistantId::stored(&declaration.id).unwrap();
        let mut declaration = declaration;
        declaration.binary = "/bin/sh".into();
        let declared = Declared::new(id, declaration);
        assert_eq!(declared.problem(), None);
        let out = Command::new("/bin/sh").args(["-c", script]).output().unwrap();
        let mut reader = declared.reader();
        let mut events: Vec<TurnEvent> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .flat_map(|l| reader.feed_line(l))
            .collect();
        events.extend(reader.finish(out.status.success()));
        (events, reader.last_error().map(String::from))
    }

    #[cfg(unix)]
    #[test]
    fn reads_every_stream_format() {
        let mut d = valid();
        d.stream = "claude".into();
        d.capabilities = strings(&["resume"]);
        d.resume_command = strings(&["{session}", "{prompt}"]);
        d.interactive_resume_command = strings(&["{session}"]);
        let (events, _) = turn(
            d.clone(),
            r#"echo '{"type":"system","subtype":"init","session_id":"s-9"}'
               echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Fait."}]}}'
               echo '{"type":"result","is_error":false,"result":"ok"}'"#,
        );
        assert_eq!(events[0], TurnEvent::Session("s-9".into()));
        assert_eq!(events[1], TurnEvent::Activity("Fait.".into()));
        assert!(matches!(&events[2], TurnEvent::Done { ok: true, text, .. } if text == "ok"));

        d.stream = "codex".into();
        let (events, _) = turn(
            d,
            r#"echo '{"type":"thread.started","thread_id":"th-1"}'
               echo '{"type":"item.completed","item":{"type":"agent_message","text":"Corrigé"}}'
               echo '{"type":"turn.completed","usage":{"input_tokens":3,"output_tokens":1}}'"#,
        );
        assert_eq!(events[0], TurnEvent::Session("th-1".into()));
        assert!(matches!(&events[2], TurnEvent::Done { ok: true, text, .. } if text == "Corrigé"));

        let (events, _) = turn(valid(), "echo 'je lis'; echo; echo 'terminé'");
        assert_eq!(events[0], TurnEvent::Activity("je lis".into()));
        assert!(matches!(events.last(), Some(TurnEvent::Done { ok: true, text, .. }) if text.ends_with("terminé")));
        // Code de sortie non nul : pas de fin de tour, la sortie explique l'échec.
        let (events, error) = turn(valid(), "echo 'modèle absent'; exit 2");
        assert!(!events.iter().any(|e| matches!(e, TurnEvent::Done { .. })));
        assert_eq!(error.as_deref(), Some("modèle absent"));
    }

    #[cfg(unix)]
    #[test]
    fn oneshot_answers_like_claude() {
        let mut d = valid();
        d.binary = "/bin/sh".into();
        d.oneshot_command = strings(&["-c", r#"echo 'Voici : {"ok": true}'"#]);
        let declared = Declared::new(AssistantId::stored("agent").unwrap(), d.clone());
        let call = |schema| Oneshot {
            what: "relecture",
            engine: declared.id(),
            effort: "",
            model: "",
            tools: crate::claude_cli::Tools::ReadOnly,
            schema,
            timeout: std::time::Duration::from_secs(10),
            cancel: None,
            record: None,
        };
        let out = declared
            .run_oneshot(&call(Some("{}")), &Settings::default(), &std::env::temp_dir(), "?")
            .unwrap();
        let reply: Value = crate::claude_cli::reply_structured(&out, "relecture").unwrap();
        assert_eq!(reply["ok"], true);
        d.oneshot_command = vec![];
        let declared = Declared::new(declared.id(), d);
        let err = declared
            .run_oneshot(&call(None), &Settings::default(), &std::env::temp_dir(), "?")
            .unwrap_err()
            .to_string();
        assert!(err.contains("oneshot_command"), "{err}");
    }
}

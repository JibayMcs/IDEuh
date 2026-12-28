//! Lancement de Claude Code : sessions dans un terminal (conversations, tâches) et options
//! communes avec les agents sans interface.

use std::path::Path;

use super::{hooks, sessions};
use crate::assistants::{ConversationSession, SessionCommand, TaskSession};
use crate::core::Core;
use crate::error::Result;
use crate::tasks::{Autonomy, TaskInfo, TaskRow};

/// Conversation : `--resume` si Claude a déjà un transcript, sinon `--session-id` pour démarrer
/// une session neuve avec l'identifiant choisi par IDEuh. `mcp` et `hooks` : options qui
/// branchent le serveur MCP d'IDEuh et les hooks d'état.
pub(super) fn conversation(
    core: &Core,
    session: &ConversationSession,
    mcp: Vec<String>,
    hooks: Vec<String>,
) -> Result<SessionCommand> {
    let (settings, root, id) = (session.settings, session.root, session.id);
    let has_transcript = sessions::transcript_path(root, id).is_some_and(|p| p.exists());
    crate::claude_cli::ensure_trusted(root, settings);
    let flag = if has_transcript { "--resume" } else { "--session-id" };
    let mut args = vec![flag.to_string(), id.to_string()];
    args.extend(settings.claude.launch_args(session.bypass)?);
    // Orchestrateur pilotable depuis la conversation (outils mcp__ideuh__*), en plus des
    // serveurs MCP de l'utilisateur.
    args.extend(mcp);
    // Plugin intégré d'IDEuh (/ideuh:handoff, /ideuh:reprise), sans rien installer.
    let plugin_args = crate::handoff::launch_args(core, root, settings.plugins.claude_enabled);
    let plugin = !plugin_args.is_empty();
    args.extend(plugin_args);
    // Hooks d'état (travaille / attend), ajoutés à ceux de l'utilisateur.
    args.extend(hooks);
    Ok(SessionCommand {
        program: sessions::claude_program(&settings.claude.binary)?,
        args,
        env: Vec::new(),
        plugin,
    })
}

/// Session d'une tâche : reprise si Claude a déjà un transcript, sinon nouvelle session lancée
/// avec la consigne.
pub(super) fn task(session: &TaskSession) -> Result<SessionCommand> {
    let (row, task, settings) = (session.row, session.task, session.settings);
    // Confiance au projet : couvre aussi les worktrees des tâches, qui sont dedans.
    crate::claude_cli::ensure_trusted(session.root, settings);
    let flag = if task.started { "--resume" } else { "--session-id" };
    let mut args = vec![flag.to_string(), row.session_id.clone()];
    let (options, _) = agent_options(row, task, settings, "", false, session.read_only)?;
    args.extend(options);
    // Première ouverture : la consigne part comme premier message de la session.
    if !task.started && !row.prompt.is_empty() {
        args.push(row.prompt.clone());
    }
    let env = if settings.tasks.allow_mcp {
        vec![(crate::hooks::ALLOW_MCP_ENV.to_string(), "1".to_string())]
    } else {
        Vec::new()
    };
    Ok(SessionCommand {
        program: sessions::claude_program(&settings.claude.binary)?,
        args,
        env,
        plugin: false,
    })
}

/// Options de Claude pour l'agent d'une tâche (modèle, autonomie, hooks, consigne système),
/// communes à la session interactive et à l'agent sans interface de l'orchestrateur.
/// `extra_prompt` complète la consigne système (critères d'acceptation…). `headless` :
/// agent sans interface, personne pour accorder une permission. `read_only` : dossiers résolus
/// (`orchestrator::read_only_dirs`), ouverts en lecture seule à l'agent.
pub(crate) fn agent_options(
    row: &TaskRow,
    task: &TaskInfo,
    settings: &crate::settings::Settings,
    extra_prompt: &str,
    headless: bool,
    read_only: &[String],
) -> Result<(Vec<String>, bool)> {
    let mut args = Vec::new();
    if let Some(model) = &row.model {
        args.extend(["--model".to_string(), model.clone()]);
    }
    let bypass = row.autonomy == Autonomy::Bypass;
    args.extend(super::permission_args(settings, row.autonomy, headless)?);
    // Hooks d'état (travaille / attend) et, en mode auto, bac à sable de Claude Code.
    let mut extra = hooks::settings_value().unwrap_or_else(|| serde_json::json!({}));
    // Dossiers en lecture seule : ouverts à Claude sans qu'il puisse y écrire (règle `Edit`
    // refusée, et bac à sable en lecture seule en mode auto). Essai réel sous Linux, autonomie
    // auto, avec sandbox.filesystem.allowRead et denyWrite sur le dossier et la règle Edit : la
    // lecture passe ; `echo > fichier`, l'outil Write et `sed -i` sont refusés. Sous Windows
    // natif, Claude Code n'a pas de bac à sable (« On native Windows, Claude Code runs commands
    // unsandboxed ») : seule la règle Edit protège, pas les commandes (avertissement et consigne).
    if !read_only.is_empty() {
        for dir in read_only {
            args.extend(["--add-dir".to_string(), dir.clone()]);
        }
        extra["permissions"] = serde_json::json!({ "deny": hooks::read_only_deny(read_only) });
    }
    // Dossier de build Rust partagé par les worktrees (hors de celui de la tâche).
    let root = Path::new(&task.worktree).parent().and_then(Path::parent);
    let shared = root.and_then(|r| crate::tasks::storage::shared_target_for(r, &settings.tasks));
    if row.autonomy == Autonomy::Auto {
        extra["sandbox"] = serde_json::json!({ "enabled": true, "autoAllowBashIfSandboxed": true });
        if let Some(dir) = &shared {
            extra["sandbox"]["filesystem"] = serde_json::json!({ "allowWrite": [dir] });
        }
        if !read_only.is_empty() {
            extra["sandbox"]["filesystem"]["allowRead"] = serde_json::json!(read_only);
            extra["sandbox"]["filesystem"]["denyWrite"] = serde_json::json!(read_only);
        }
    }
    args.extend([
        "--settings".to_string(),
        hooks::settings_arg(&format!("task-{}", row.id), &extra),
    ]);
    let system = crate::tasks::agent_system_prompt(row, task, shared.as_deref(), extra_prompt, read_only);
    args.extend(["--append-system-prompt".to_string(), system]);
    Ok((args, bypass))
}

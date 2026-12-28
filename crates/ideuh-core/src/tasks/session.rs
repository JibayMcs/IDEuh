//! Session Claude d'une tâche : commande de lancement (onglet Claude ou agent sans
//! interface), options selon l'autonomie, consigne et modèle.

use std::path::Path;

use serde::Serialize;

use super::*;
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Slash;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub bypass: bool,
    /// Plugin intégré d'IDEuh : jamais chargé dans les sessions de tâches.
    pub plugin: bool,
}

/// Session de Codex d'une tâche : à rattacher dès que son journal apparaît, puis à suivre.
pub struct CodexSession {
    root: PathBuf,
    task: String,
    /// Session d'IDEuh.
    pub session_id: String,
    /// Session de Codex déjà rattachée.
    pub known: Option<String>,
}

impl CodexSession {
    /// Rattache la session de Codex trouvée à la tâche.
    pub fn bind(&self, codex_id: &str) {
        crate::codex_sessions::claim(codex_id);
        if let Ok(db) = open_db(&self.root) {
            let _ = db.execute(
                "UPDATE tasks SET executor_session = ?1 WHERE id = ?2 AND executor_session IS NULL",
                rusqlite::params![codex_id, self.task],
            );
        }
    }
}

/// Commande de la session Claude de la tâche, dans son worktree : reprise si Claude a déjà
/// un transcript, sinon nouvelle session lancée avec la consigne. Pour Codex, suit aussi sa
/// session jusqu'à ce qu'elle soit rattachée à la tâche.
pub async fn task_launch(core: &Core, root: &str, id: String) -> Result<TaskLaunch> {
    let root = guard::check(core, root)?;
    let settings = core.settings.get();
    let r = root.clone();
    let i = id.clone();
    let spec = blocking(move || launch(&r, &i, &settings)).await?;
    let row = find(&open_db(&root)?, &id)?;
    if row.executor != Executor::Claude {
        let (session_id, known) = (row.session_id, row.executor_session);
        let session = CodexSession {
            root,
            task: id,
            session_id: session_id.clone(),
            known: known.clone(),
        };
        crate::codex_sessions::follow(core, &session_id, Path::new(&spec.cwd), known, move |codex_id| {
            session.bind(codex_id)
        });
    }
    Ok(spec)
}

pub fn launch(root: &Path, id: &str, settings: &crate::settings::Settings) -> Result<TaskLaunch> {
    // Confiance au projet : couvre aussi les worktrees des tâches, qui sont dedans.
    crate::claude_cli::ensure_trusted(root, settings);
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            task.title
        )));
    }
    let read_only = read_only_of_task(root, &db, &task)?;
    if row.executor != Executor::Claude {
        return codex_launch(root, &row, &task, settings, &read_only);
    }
    let mut args = if task.started {
        vec!["--resume".to_string(), row.session_id.clone()]
    } else {
        vec!["--session-id".to_string(), row.session_id.clone()]
    };
    let (options, bypass) = agent_options(&row, &task, settings, "", false, &read_only)?;
    args.extend(options);
    // Première ouverture : la consigne part comme premier message de la session. Une tâche
    // menée par un autre exécuteur (Codex…) a déjà son agent : on la reprend à la main.
    if !task.started && !row.prompt.is_empty() && row.executor == Executor::Claude {
        args.push(row.prompt.clone());
    }
    let vars = task_vars(root, &row, &task);
    super::ensure_prepared(
        &super::repo_dir(root, &row.repo),
        Path::new(&task.worktree),
        Path::new(&task.cwd),
        &vars,
        &settings.tasks,
    )?;
    let mut env = super::worktree_env(root, &settings.tasks, &vars);
    if settings.tasks.allow_mcp {
        env.push((crate::hooks::ALLOW_MCP_ENV.to_string(), "1".to_string()));
    }
    Ok(TaskLaunch {
        program: crate::conversations::claude_program(&settings.claude.binary)?,
        args,
        cwd: task.cwd,
        env,
        bypass,
        plugin: false,
    })
}

/// Dossiers en lecture seule de la tâche : ceux du graphe qui la pilote, et de son nœud.
fn read_only_of_task(root: &Path, db: &rusqlite::Connection, task: &TaskInfo) -> Result<Vec<String>> {
    let Some(link) = &task.graph else {
        return Ok(vec![]);
    };
    let graph = crate::orchestrator::load_graph(db, link.graph_id)?;
    crate::orchestrator::read_only_of(root, &graph, &link.node_id)
}

/// Session interactive de Codex pour la tâche : reprise de son fil s'il existe (agent de
/// graphe compris), sinon nouvelle session avec la consigne. L'autonomie devient le bac à sable
/// et les approbations de Codex.
fn codex_launch(
    root: &Path,
    row: &TaskRow,
    task: &TaskInfo,
    settings: &crate::settings::Settings,
    read_only: &[String],
) -> Result<TaskLaunch> {
    crate::codex_cli::ensure_trusted(Path::new(&task.worktree), settings);
    let mut args = Vec::new();
    if let Some(session) = &row.executor_session {
        args.extend(["resume".to_string(), session.clone()]);
    }
    let model = row
        .model
        .as_deref()
        .filter(|m| crate::orchestrator::model_for(Executor::Codex, m, "").as_deref() == Some(*m));
    if let Some(m) = model
        .or(Some(settings.assistants.codex_model.as_str()))
        .filter(|m| !m.trim().is_empty())
    {
        args.extend(["-m".to_string(), m.trim().to_string()]);
    }
    let bypass = row.autonomy == Autonomy::Bypass;
    match row.autonomy {
        Autonomy::Bypass => args.push("--dangerously-bypass-approvals-and-sandbox".into()),
        // Écritures dans le worktree, réseau permis (gestionnaires de paquets), questions
        // seulement quand Codex sort du bac à sable.
        Autonomy::Auto => args.extend([
            "-s".into(),
            "workspace-write".into(),
            "-a".into(),
            "on-request".into(),
            "-c".into(),
            "sandbox_workspace_write.network_access=true".into(),
        ]),
        // Sans réseau : une installation de paquets passe par une question.
        Autonomy::Edits => args.extend(["-s".into(), "workspace-write".into(), "-a".into(), "on-request".into()]),
    }
    let shared = crate::tasks::storage::shared_target_for(root, &settings.tasks);
    if let Some(dir) = &shared
        && row.autonomy != Autonomy::Bypass
    {
        let roots = serde_json::to_string(&[dir])?;
        args.extend(["-c".into(), format!("sandbox_workspace_write.writable_roots={roots}")]);
    }
    // Première ouverture : consigne de la tâche (et règles du worktree) en premier message.
    if row.executor_session.is_none() && !row.prompt.is_empty() {
        let system = agent_system_prompt(row, task, shared.as_deref(), "", read_only);
        args.push(format!("{system}\n\n---\n\n{}", row.prompt));
    }
    let vars = task_vars(root, row, task);
    super::ensure_prepared(
        &super::repo_dir(root, &row.repo),
        Path::new(&task.worktree),
        Path::new(&task.cwd),
        &vars,
        &settings.tasks,
    )?;
    Ok(TaskLaunch {
        program: crate::codex_cli::program(&settings.tasks.codex_binary)?.slash(),
        args,
        cwd: task.cwd.clone(),
        env: super::worktree_env(root, &settings.tasks, &vars),
        bypass,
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
    args.extend(settings.claude.launch_args(bypass)?);
    match row.autonomy {
        // Sans interface, le mode auto refuse les écritures qu'il ne sait pas juger : les
        // modifications sont acceptées (dans le worktree), les commandes passent par le bac à sable.
        Autonomy::Auto if headless => args.extend(["--permission-mode".into(), "acceptEdits".into()]),
        Autonomy::Auto => args.extend(["--permission-mode".into(), "auto".into()]),
        Autonomy::Edits => args.extend(["--permission-mode".into(), "acceptEdits".into()]),
        Autonomy::Bypass => {}
    }
    // Hooks d'état (travaille / attend) et, en mode auto, bac à sable de Claude Code.
    let mut extra = crate::hooks::settings_value().unwrap_or_else(|| serde_json::json!({}));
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
        extra["permissions"] = serde_json::json!({ "deny": crate::hooks::read_only_deny(read_only) });
    }
    // Dossier de build Rust partagé par les worktrees (hors de celui de la tâche).
    let root = Path::new(&task.worktree).parent().and_then(Path::parent);
    let shared = root.and_then(|r| storage::shared_target_for(r, &settings.tasks));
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
        crate::hooks::settings_arg(&format!("task-{}", row.id), &extra),
    ]);
    let system = agent_system_prompt(row, task, shared.as_deref(), extra_prompt, read_only);
    args.extend(["--append-system-prompt".to_string(), system]);
    Ok((args, bypass))
}

/// Consigne système de l'agent d'une tâche (worktree, branche, dossier de build partagé),
/// complétée par `extra_prompt` (agent de graphe : pas de commit, pas de questions…).
pub(crate) fn agent_system_prompt(
    row: &TaskRow,
    task: &TaskInfo,
    shared: Option<&Path>,
    extra_prompt: &str,
    read_only: &[String],
) -> String {
    let mut system = format!(
        "Tu travailles sur la tâche IDEuh « {} », dans un worktree Git dédié ({}) sur la branche {}. \
         Ne modifie rien en dehors de ce dossier.",
        row.title, task.worktree, task.branch
    );
    if let Some(dir) = shared {
        system += &format!(
            " Les builds Rust de toutes les tâches partagent le dossier {} (CARGO_TARGET_DIR) : \
             les binaires compilés sont là, pas dans target/.",
            dir.slash()
        );
    }
    if !read_only.is_empty() {
        system += &format!(
            " Dossiers en lecture seule (tu peux les consulter, jamais les modifier) : {}.",
            read_only.join(", ")
        );
        if cfg!(windows) {
            system += " Sous Windows, cette lecture seule n'est pas garantie pour tes commandes : respecte-la.";
        } else if row.autonomy != Autonomy::Auto {
            system += " Hors autonomie « auto », cette lecture seule n'est pas garantie : respecte-la.";
        }
    }
    if extra_prompt.is_empty() {
        system += " Committe ton travail sur cette branche, avec des messages clairs, quand il est \
                   terminé : il sera ensuite fusionné dans le projet.";
    } else {
        system = format!("{system}\n\n{extra_prompt}");
    }
    system
}

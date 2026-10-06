//! Session Claude d'une tâche : commande de lancement (onglet Claude ou agent sans
//! interface), options selon l'autonomie, consigne et modèle.

use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, State};

use super::*;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::settings::SettingsState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub bypass: bool,
}

/// Commande de la session Claude de la tâche, dans son worktree : reprise si Claude a déjà
/// un transcript, sinon nouvelle session lancée avec la consigne.
#[tauri::command]
pub async fn task_launch(
    root: String,
    id: String,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<TaskLaunch> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || launch(&root, &id, &settings)).await
}

pub fn launch(root: &Path, id: &str, settings: &crate::settings::Settings) -> Result<TaskLaunch> {
    // Confiance au projet : couvre aussi les worktrees des tâches, qui sont dedans.
    crate::claude_cli::ensure_trusted(root, settings);
    let (workdir, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            task.title
        )));
    }
    let mut args = if task.started {
        vec!["--resume".to_string(), row.session_id.clone()]
    } else {
        vec!["--session-id".to_string(), row.session_id.clone()]
    };
    let (options, bypass) = agent_options(&row, &task, settings, "", false)?;
    args.extend(options);
    // Première ouverture : la consigne part comme premier message de la session.
    if !task.started && !row.prompt.is_empty() {
        args.push(row.prompt.clone());
    }
    let mut env = Vec::new();
    if let Some(sccache) = find_in_path("sccache") {
        env.push(("RUSTC_WRAPPER".to_string(), sccache.to_string_lossy().into_owned()));
    }
    Ok(TaskLaunch {
        program: crate::conversations::claude_program(&settings.claude.binary)?,
        args,
        cwd: task.cwd,
        env,
        bypass,
    })
}

/// Options de Claude pour l'agent d'une tâche (modèle, autonomie, hooks, consigne système),
/// communes à la session interactive et à l'agent sans interface de l'orchestrateur.
/// `extra_prompt` complète la consigne système (critères d'acceptation…). `headless` :
/// agent sans interface, personne pour accorder une permission.
pub(crate) fn agent_options(
    row: &TaskRow,
    task: &TaskInfo,
    settings: &crate::settings::Settings,
    extra_prompt: &str,
    headless: bool,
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
    if row.autonomy == Autonomy::Auto {
        extra["sandbox"] = serde_json::json!({ "enabled": true, "autoAllowBashIfSandboxed": true });
    }
    args.extend(["--settings".to_string(), extra.to_string()]);
    let mut system = format!(
        "Tu travailles sur la tâche IDEuh « {} », dans un worktree Git dédié ({}) sur la branche {}. \
         Ne modifie rien en dehors de ce dossier.",
        row.title, task.worktree, task.branch
    );
    if extra_prompt.is_empty() {
        system += " Committe ton travail sur cette branche, avec des messages clairs, quand il est \
                   terminé : il sera ensuite fusionné dans le projet.";
    } else {
        system = format!("{system}\n\n{extra_prompt}");
    }
    args.extend(["--append-system-prompt".to_string(), system]);
    Ok((args, bypass))
}

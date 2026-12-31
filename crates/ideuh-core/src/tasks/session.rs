//! Session d'une tâche dans un terminal : commande de l'assistant de la tâche, environnement du
//! worktree, et consigne système commune aux assistants.

use std::path::Path;

use serde::Serialize;

use super::*;
use crate::assistants::TaskSession;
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

/// Session d'une tâche dont l'outil choisit l'identifiant : à rattacher dès que son journal
/// apparaît.
struct Binding {
    root: PathBuf,
    task: String,
    assistant: AssistantId,
}

impl Binding {
    /// Rattache la session trouvée à la tâche.
    fn bind(&self, tool_id: &str) {
        self.assistant.assistant().claim_session(tool_id);
        if let Ok(db) = open_db(&self.root) {
            let _ = db.execute(
                "UPDATE tasks SET executor_session = ?1 WHERE id = ?2 AND executor_session IS NULL",
                rusqlite::params![tool_id, self.task],
            );
        }
    }
}

/// Commande de la session de la tâche, dans son worktree, et suivi de cette session jusqu'à ce
/// qu'elle soit rattachée à la tâche.
pub async fn task_launch(core: &Core, root: &str, id: String) -> Result<TaskLaunch> {
    let root = guard::check(core, root)?;
    let settings = core.settings.get();
    let r = root.clone();
    let i = id.clone();
    let spec = blocking(move || launch(&r, &i, &settings)).await?;
    let row = find(&open_db(&root)?, &id)?;
    let binding = Binding {
        root,
        task: id,
        assistant: row.executor,
    };
    row.executor.assistant().follow_session(
        core,
        &row.session_id,
        Path::new(&spec.cwd),
        row.executor_session,
        Box::new(move |tool_id| binding.bind(tool_id)),
    );
    Ok(spec)
}

pub fn launch(root: &Path, id: &str, settings: &crate::settings::Settings) -> Result<TaskLaunch> {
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
    let command = row.executor.assistant().task_command(&TaskSession {
        settings,
        root,
        row: &row,
        task: &task,
        read_only: &read_only,
    })?;
    let vars = task_vars(root, &row, &task);
    super::setup::ensure_prepared_for_session(
        &super::repo_dir(root, &row.repo),
        Path::new(&task.worktree),
        Path::new(&task.cwd),
        &vars,
        &settings.tasks,
    )?;
    let mut env = super::worktree_env(root, &settings.tasks, &vars);
    env.extend(command.env);
    // Session d'agent : dans son propre scope, comme un tour sans interface (voir pty.rs).
    env.push((crate::platform::AGENT_SCOPE_VAR.into(), row.title.clone()));
    // Le terminal qui la lance lui est rattaché : les rapports y sont tapés (voir auto.rs).
    env.push((SESSION_VAR.into(), row.session_id.clone()));
    Ok(TaskLaunch {
        program: command.program,
        args: command.args,
        cwd: task.cwd,
        env,
        bypass: row.autonomy == Autonomy::Bypass,
        plugin: command.plugin,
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

/// Règle commune à tout assistant mené par IDEuh (agents de graphe, réparations, relecture,
/// exploration, relecture de sécurité) : le suivi hors du dépôt revient à la conversation qui
/// pilote, et les consignes globales de l'utilisateur ne s'appliquent pas à ce suivi.
pub(crate) const NO_TRACKING_RULE: &str = "Ne fais que ta tâche dans le dépôt. Aucune tâche, saisie \
de temps, ticket, note, commentaire ni message dans un outil externe, même si les consignes globales \
de l'utilisateur ou du projet le demandent : la conversation qui pilote le graphe s'en charge. Ne parle \
pas de ce suivi dans ton compte rendu. Seule exception : quand la consigne du nœud le demande \
explicitement.";

/// Consigne d'un agent de graphe : la consigne système de la tâche, puis `extra_prompt`, puis
/// [`NO_TRACKING_RULE`]. Tous les assistants passent par là ([`agent_system_prompt`]).
fn graph_brief(system: String, extra_prompt: &str) -> String {
    format!("{system}\n\n{extra_prompt}\n\n{NO_TRACKING_RULE}")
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
        // Session manuelle sur un worktree partiel : elle doit savoir ce qui manque et comment le
        // reprendre (le nœud de graphe reçoit la même note dans son prompt).
        let absent = super::sparse::excluded_dirs(Path::new(&task.worktree));
        if !absent.is_empty() {
            system += &format!(
                " Checkout partiel : dossiers versionnés non extraits dans ce worktree : {}. Ils ne \
                 sont pas supprimés. S'il te les faut : `git sparse-checkout add /<chemin depuis la \
                 racine du dépôt>/`.",
                absent.join(", ")
            );
        }
    } else {
        system = graph_brief(system, extra_prompt);
    }
    system
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_agents_get_the_tracking_rule_once_after_their_brief() {
        let brief = graph_brief("Système".into(), "Consigne du graphe");
        assert!(brief.starts_with("Système\n\nConsigne du graphe"));
        assert!(brief.ends_with(NO_TRACKING_RULE));
        assert_eq!(brief.matches(NO_TRACKING_RULE).count(), 1);
        assert!(!NO_TRACKING_RULE.contains('\u{2014}') && !NO_TRACKING_RULE.contains('\u{2013}'));
    }
}

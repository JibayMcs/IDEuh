//! Commande d'un tour d'agent sans interface : ce que le graphe impose (palier d'escalade, verrous,
//! lecture seule, environnement), remis à l'assistant de la tâche (voir assistants/).

use std::process::Command;

use super::*;
use crate::assistants::HeadlessTurn;
use crate::tasks::{TaskInfo, TaskRow};

/// Commande d'un tour d'agent.
pub(super) fn command(
    ctx: &Ctx,
    graph: &Graph,
    node: &str,
    row: &TaskRow,
    task: &TaskInfo,
    prompt: &str,
    extra: &str,
) -> Result<Command> {
    // Palier du nœud (escalade) : son modèle et son effort de raisonnement priment.
    let rung = graph
        .nodes
        .iter()
        .find(|n| n.id == node)
        .and_then(|n| n.rung_in(&graph.config, &ctx.settings.assistants))
        .map(|(_, r)| r);
    let mut laddered;
    let row = match &rung {
        Some(r) if !r.model.trim().is_empty() => {
            laddered = row.clone();
            laddered.model = Some(r.model.trim().to_string());
            &laddered
        }
        _ => row,
    };
    let own = graph
        .nodes
        .iter()
        .find(|n| n.id == node)
        .and_then(|n| n.effort.clone())
        .filter(|e| !e.trim().is_empty());
    let effort = match rung {
        Some(r) => Some(r.effort.trim().to_string()).filter(|e| !e.is_empty()),
        None => own.map(|e| e.trim().to_string()),
    };
    let read_only = crate::orchestrator::read_only_of(&ctx.root, graph, node)?;
    let vars = crate::tasks::task_vars(&ctx.root, row, task);
    let mut env = crate::tasks::worktree_env(&ctx.root, &ctx.settings.tasks, &vars);
    // Dans le bac à sable (autonomie auto), le serveur de sccache ne démarre pas toujours
    // et ses échecs cassent les builds de l'agent : compilation directe.
    if row.autonomy == crate::tasks::Autonomy::Auto {
        env.retain(|(k, _)| k != "RUSTC_WRAPPER");
    }
    let assistant = ctx.core.assistants.of(row.executor);
    let mcp = assistant
        .capabilities()
        .mcp
        .then(|| crate::assistants::mcp_config(&ctx.core, &ctx.root))
        .flatten();
    assistant.headless_command(&HeadlessTurn {
        settings: &ctx.settings,
        root: &ctx.root,
        row,
        task,
        prompt,
        effort: effort.as_deref(),
        system_extra: extra,
        read_only: &read_only,
        denied: &denied_paths(graph, node),
        hook_socket: ctx.core.hook_socket().map(|s| s.0.as_path()),
        env: &env,
        mcp: mcp.as_deref(),
    })
}

//! Orchestration en escalade : un agent qui bute (vérifications, relecture ou intégration
//! toujours en échec après ses réparations) passe le relais au palier suivant de l'échelle de
//! son exécuteur. Le relais est un nœud greffé au graphe, visible : il reprend la même tâche
//! (branche, worktree, session) avec un modèle plus fort, et le rapport d'échec comme consigne.
//! Un palier marqué `confirm` attend votre accord (nœud arrêté, « Relancer » pour monter).

use rusqlite::params;

use super::*;
use crate::orchestrator::{Climb, GraphNode};

/// Libellé court d'un palier : « gpt-6.1-sol · high ».
pub(crate) fn rung_label(rung: &crate::settings::Rung) -> String {
    let model = if rung.model.trim().is_empty() {
        "modèle par défaut"
    } else {
        rung.model.trim()
    };
    match rung.effort.trim() {
        "" => model.to_string(),
        effort => format!("{model} · {effort}"),
    }
}

/// Identifiant libre pour le palier `rung` du nœud d'origine `base`.
fn climb_id(graph: &Graph, base: &str, rung: u32) -> String {
    (0..)
        .map(|n| {
            if n == 0 {
                format!("{base}-p{rung}")
            } else {
                format!("{base}-p{rung}-{n}")
            }
        })
        .find(|id| graph.nodes.iter().all(|x| &x.id != id))
        .unwrap()
}

/// Nœud d'origine d'une chaîne de montées (le premier qui a buté).
pub(super) fn origin<'a>(graph: &'a Graph, node: &'a GraphNode) -> &'a GraphNode {
    let mut current = node;
    while let Some(from) = current.climb.as_ref().map(|c| c.from.as_str())
        && let Some(prev) = graph.nodes.iter().find(|n| n.id == from)
    {
        current = prev;
    }
    current
}

/// Greffe le palier suivant si le nœud escalade et qu'il en reste un. Renvoie `false` sinon
/// (le nœud s'arrête alors comme avant). `reason` : ce qui a buté ; `report` : le rapport
/// transmis à l'agent du palier suivant.
pub(super) fn escalate(ctx: &Ctx, node_id: &str, reason: &str, report: &str) -> Result<bool> {
    let graph = ctx.graph()?;
    let node = node_of(&graph, node_id)?;
    let Some((_, target)) = graft(&ctx.db()?, &graph, &node, &ctx.settings.assistants, reason, report)? else {
        return Ok(false);
    };
    let label = rung_label(&target);
    ctx.set(
        &node.id,
        NodeState::Escalated,
        Some(&format!("Relais au palier {label} : {reason}")),
    )?;
    if target.confirm {
        ctx.alert(
            AlertKind::Action,
            &format!("IDEuh : montée à valider ({})", graph.title),
            &format!("{} : passer sur {label} ?", origin(&graph, &node).title),
        );
    }
    Ok(true)
}

/// Greffe du relais dans la base : nouveau nœud (palier suivant, même tâche, rapport en
/// consigne), dépendants rebranchés, tentatives remises à zéro. `None` : pas d'escalade (le
/// nœud n'escalade pas, ou le dernier palier est atteint).
fn graft(
    db: &rusqlite::Connection,
    graph: &Graph,
    node: &GraphNode,
    assistants: &crate::settings::Assistants,
    reason: &str,
    report: &str,
) -> Result<Option<(String, crate::settings::Rung)>> {
    let Some((rung, _)) = node.rung_in(&graph.config, assistants) else {
        return Ok(None);
    };
    let ladder = assistants.ladder(node.executor_in(&graph.config));
    let next = rung + 1;
    let Some(target) = ladder.get(next as usize).cloned() else {
        return Ok(None);
    };
    let label = rung_label(&target);
    let first = origin(graph, node);
    let id = climb_id(graph, &first.id, next);
    let mut spec = node.task.clone();
    spec.id = id.clone();
    spec.title = format!("{} · {label}", first.title);
    spec.depends = vec![node.id.clone()];
    spec.climb = Some(Climb {
        rung: next,
        from: node.id.clone(),
        reason: reason.to_string(),
    });

    let position: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM graph_nodes WHERE graph_id = ?1",
            [graph.id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    // Placé sous le nœud qui a buté quand celui-ci a une position choisie.
    let (x, y) = match (node.x, node.y) {
        (Some(x), Some(y)) => (Some(x), Some(y + 140.0)),
        _ => (None, None),
    };
    let (state, message) = if target.confirm {
        (
            NodeState::Blocked,
            Some(format!(
                "Montée vers {label} à valider ({reason}) : « Relancer » pour monter, « Ignorer » pour s'en passer."
            )),
        )
    } else {
        (NodeState::Pending, None)
    };
    db.execute(
        "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, message, task_id, executor, instruction, x, y)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            graph.id,
            id,
            position,
            serde_json::to_string(&spec)?,
            state,
            message,
            node.task_id,
            node.executor,
            report,
            x,
            y
        ],
    )
    .map_err(sql)?;
    // Montée à valider : une décision à consigner, que graph_wait relève.
    if target.confirm {
        log_event(db, graph.id, Some(&id), "blocked", message.as_deref().unwrap_or(""))?;
    }
    // Les nœuds qui attendaient celui qui a buté attendent désormais son relais.
    for other in graph.nodes.iter().filter(|n| n.depends.contains(&node.id)) {
        let mut s = other.task.clone();
        for d in s.depends.iter_mut().filter(|d| **d == node.id) {
            *d = id.clone();
        }
        db.execute(
            "UPDATE graph_nodes SET spec = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![serde_json::to_string(&s)?, graph.id, other.id],
        )
        .map_err(sql)?;
    }
    // Nouvelle série de réparations sur le palier suivant.
    if let Some(t) = &node.task_id {
        crate::tasks::set_attempts(db, t, 0, false)?;
    }
    log_event(
        db,
        graph.id,
        Some(&node.id),
        "escalate",
        &format!("montée vers {label} : {reason}"),
    )?;
    Ok(Some((id, target)))
}

/// Consigne du premier tour d'un relais : le rapport d'échec et ce qui est attendu.
pub(super) fn climb_prompt(label: &str, report: &str) -> String {
    format!(
        "Tu reprends cette tâche avec un modèle plus puissant ({label}) : la tentative \
         précédente a buté. Voici le rapport.\n\n{report}\n\nCherche la vraie cause (ne refais \
         pas les mêmes essais), corrige, vérifie, puis termine le travail demandé."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::{NodeKind, PlannedTask, Risk};
    use crate::settings::{Assistants, Rung};

    fn task(id: &str, deps: &[&str]) -> PlannedTask {
        PlannedTask {
            id: id.into(),
            title: format!("Nœud {id}"),
            goal: "faire".into(),
            kind: NodeKind::Agent,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            risk: Risk::Low,
        }
    }

    #[test]
    fn grafts_one_node_per_climb() {
        let root = std::env::temp_dir().join(format!("ideuh-climb-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        git2::Repository::init(&root).unwrap();
        let planned = crate::orchestrator::create_graph(&root, "g", "", &[task("a", &[]), task("b", &["a"])]).unwrap();
        let db = open_db(&root).unwrap();
        let id = planned.graph.id;
        let mut config = planned.graph.config.clone();
        config.escalate = true;
        crate::orchestrator::store::set_config(&root, id, &config).unwrap();
        let rung = |m: &str, confirm: bool| Rung {
            model: m.into(),
            effort: "low".into(),
            confirm,
        };
        let assistants = Assistants {
            claude_ladder: vec![rung("haiku", false), rung("sonnet", false), rung("opus", true)],
            ..Default::default()
        };
        let graph = load_graph(&db, id).unwrap();
        let a = node_of(&graph, "a").unwrap();
        let (first, target) = graft(&db, &graph, &a, &assistants, "tests en échec", "rapport")
            .unwrap()
            .unwrap();
        assert_eq!((first.as_str(), target.model.as_str()), ("a-p1", "sonnet"));
        let graph = load_graph(&db, id).unwrap();
        let p1 = node_of(&graph, "a-p1").unwrap();
        assert_eq!(p1.depends, ["a"]);
        assert_eq!(p1.title, "Nœud a · sonnet · low");
        assert_eq!(p1.instruction.as_deref(), Some("rapport"));
        assert_eq!(p1.state, NodeState::Pending);
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a-p1"], "dépendant rebranché");

        // Dernière montée : à valider ; au-delà, plus rien.
        let (second, _) = graft(&db, &graph, &p1, &assistants, "relecture", "r2")
            .unwrap()
            .unwrap();
        let graph = load_graph(&db, id).unwrap();
        let p2 = node_of(&graph, &second).unwrap();
        assert_eq!((second.as_str(), p2.state), ("a-p2", NodeState::Blocked));
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a-p2"]);
        assert!(graft(&db, &graph, &p2, &assistants, "x", "y").unwrap().is_none());
        // Sous Windows, la base ouverte empêche de supprimer le dossier.
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}

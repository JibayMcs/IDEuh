//! Point de pause « à la fin de ce nœud » : quand le nœud marqué se termine (intégré, ignoré, ou
//! arrêté en attente d'une décision), le graphe se met en pause comme avec `graph_pause`.
//!
//! La marque est dans `graph_nodes.pause_after`. L'ordonnanceur la lit à chaque passage, avant de
//! libérer les dépendants du nœud : rien ne démarre après lui. Elle ne sert qu'une fois.

use super::nodes::node_of;
use super::*;

/// Marque posée : la prochaine fin du nœud met le graphe en pause.
const ARMED: i64 = 1;
/// Marque posée sur un nœud déjà arrêté : elle attend qu'il reparte (ou soit validé), sinon le
/// graphe se mettrait en pause tout de suite.
const STOPPED: i64 = 2;

/// États où un nœud est terminé pour son point de pause.
const ENDED: &str = "'merged', 'skipped', 'blocked', 'failed'";

/// Pose ou retire le point de pause d'un nœud, graphe en brouillon, en cours ou en pause.
pub(crate) fn set(root: &Path, id: i64, node: &str, enabled: bool) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    with_plan(root, id, || {
        let db = open_db(root)?;
        let graph = load_graph(&db, id)?;
        let n = node_of(&graph, node)?;
        if enabled && !graph.status.is_editable() {
            return Err(Error::msg("ce graphe est terminé : plus de point de pause possible"));
        }
        if enabled && n.state.is_done() {
            let relay = graph
                .nodes
                .iter()
                .find(|r| r.climb.as_ref().is_some_and(|c| c.from == n.id));
            return Err(Error::msg(match relay {
                Some(r) => format!(
                    "« {node} » a passé le relais : posez le point de pause sur « {} »",
                    r.id
                ),
                None => format!("« {node} » est déjà terminé : plus de point de pause possible"),
            }));
        }
        if enabled == n.pause_after {
            return Ok(());
        }
        let value = match (enabled, n.state) {
            (false, _) => 0,
            (true, NodeState::Blocked | NodeState::Failed) => STOPPED,
            (true, _) => ARMED,
        };
        write(&db, id, node, value)
    })
}

fn write(db: &Connection, id: i64, node: &str, value: i64) -> Result<()> {
    db.execute(
        "UPDATE graph_nodes SET pause_after = ?1 WHERE graph_id = ?2 AND node_id = ?3",
        params![value, id, node],
    )
    .map_err(sql)?;
    Ok(())
}

/// Prévient l'interface : icône du nœud, puis graphe à relire.
pub(crate) fn emit(core: &Core, root: &Path, id: i64, node: &str, enabled: bool) {
    let event = ProjectEvent::GraphPauseAfter {
        graph_id: id,
        node_id: node.to_string(),
        enabled,
    };
    crate::tabs::emit_project(core, root, event);
    emit_changed(core, root, id);
}

pub async fn graph_node_pause_after(core: &Core, root: &str, id: i64, node: String, enabled: bool) -> Result<()> {
    let root = guard::check(core, root)?;
    let (target, name) = (root.clone(), node.clone());
    blocking(move || set(&root, id, &node, enabled)).await?;
    emit(core, &target, id, &name, enabled);
    Ok(())
}

/// Nœuds marqués qui viennent de se terminer.
pub(super) fn reached(db: &Connection, id: i64) -> Result<Vec<String>> {
    // Nœud arrêté au moment où il a été marqué, et reparti (ou validé) depuis.
    db.execute(
        "UPDATE graph_nodes SET pause_after = ?1
         WHERE graph_id = ?2 AND pause_after = ?3 AND state NOT IN ('blocked', 'failed')",
        params![ARMED, id, STOPPED],
    )
    .map_err(sql)?;
    db.prepare(&format!(
        "SELECT node_id FROM graph_nodes
         WHERE graph_id = ?1 AND pause_after = ?2 AND state IN ({ENDED}) ORDER BY position"
    ))
    .and_then(|mut s| s.query_map(params![id, ARMED], |r| r.get(0))?.collect())
    .map_err(sql)
}

/// Met le graphe en pause si un nœud marqué s'est terminé ; ses marques atteintes sont retirées.
pub(super) fn pause_if_reached(ctx: &Ctx, db: &Connection, graph: &Graph) -> Result<bool> {
    let nodes = reached(db, ctx.graph)?;
    if nodes.is_empty() {
        return Ok(false);
    }
    let titles: Vec<String> = graph
        .nodes
        .iter()
        .filter(|n| nodes.contains(&n.id))
        .map(|n| format!("« {} »", n.title))
        .collect();
    let message = format!(
        "En pause à la fin de {} (point de pause) : reprenez quand vous voulez, les agents arrêtés \
         reprendront là où ils en étaient.",
        titles.join(", ")
    );
    let message = with_integration_note(&ctx.root, ctx.graph, &message);
    ctx.pause_run(message.clone())?;
    for node in &nodes {
        write(db, ctx.graph, node, 0)?;
        emit(&ctx.core, &ctx.root, ctx.graph, node, false);
    }
    ctx.alert(
        AlertKind::Action,
        &format!("IDEuh : graphe en pause ({})", graph.title),
        &message,
    );
    Ok(true)
}

/// Marques des nœuds terminés pendant que le graphe était déjà arrêté : plus d'objet, la
/// reprise ne doit pas se remettre aussitôt en pause.
pub(super) fn forget_ended(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        &format!(
            "UPDATE graph_nodes SET pause_after = 0 WHERE graph_id = ?1
             AND ((pause_after = {ARMED} AND state IN ({ENDED})) OR state IN ('merged', 'skipped'))"
        ),
        [id],
    )
    .map_err(sql)?;
    Ok(())
}

/// Le relais `to` reprend la tâche de `from`, et son point de pause avec.
pub(super) fn hand_over(db: &Connection, id: i64, from: &str, to: &str) -> Result<()> {
    db.execute(
        "UPDATE graph_nodes SET pause_after = ?1 WHERE graph_id = ?2 AND node_id = ?3
         AND EXISTS (SELECT 1 FROM graph_nodes WHERE graph_id = ?2 AND node_id = ?4 AND pause_after != 0)",
        params![ARMED, id, to, from],
    )
    .map_err(sql)?;
    write(db, id, from, 0)
}

/// Relais retiré : son point de pause revient au nœud `keep`, arrêté, pour quand il repartira.
pub(super) fn give_back(db: &Connection, id: i64, keep: &str) -> Result<()> {
    write(db, id, keep, STOPPED)
}

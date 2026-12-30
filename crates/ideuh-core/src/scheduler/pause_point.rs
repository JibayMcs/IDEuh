//! Point de pause « à la fin de ce nœud » : quand le nœud marqué se termine (intégré, ignoré, ou
//! arrêté en attente d'une décision), le graphe se met en pause comme avec `graph_pause`.
//!
//! La marque est dans `graph_nodes.pause_after`. L'ordonnanceur la lit à chaque passage, avant de
//! libérer les dépendants du nœud : rien ne démarre après lui. Elle ne sert qu'une fois.
//!
//! Une marque survit à une pause manuelle : si le nœud se termine pendant qu'elle dure, la reprise
//! pose aussitôt la pause de point. Seul un nœud terminé avant la pose de la marque ne la porte
//! pas, et la pose elle-même le refuse ([`allowed`]).

use super::nodes::node_of;
use super::*;

/// Marque posée : la prochaine fin du nœud met le graphe en pause.
const ARMED: i64 = 1;
/// Marque posée sur un nœud déjà arrêté : elle attend qu'il reparte (ou soit validé), sinon le
/// graphe se mettrait en pause tout de suite.
const STOPPED: i64 = 2;

/// États où un nœud est terminé pour son point de pause.
///
/// `blocked` et `failed` comptent comme une fin : chacun attend une décision de l'utilisateur
/// (reprise, validation…) et aucun ne repart seul. Une escalade ne passe pas par là : le point de
/// pause du nœud qui a buté est déplacé sur le relais avant que le nœud d'origine ne passe
/// `escalated` ([`super::escalate`]). Une montée à valider non plus : le relais, créé `blocked`,
/// porte une marque [`STOPPED`] et la pause attend sa vraie fin.
const ENDED: &str = "'merged', 'skipped', 'blocked', 'failed'";

/// Règle de pose d'un point de pause, la même que `canPauseAfter` côté interface
/// (src/lib/orchestrator.ts) et que la doc MCP de `node_pause_after` : graphe modifiable (brouillon,
/// en cours, en pause) et nœud pas encore terminé. Terminé : intégré, ignoré, ou relayé par une
/// montée (`escalated`). Un nœud arrêté en attente d'une décision reste permis.
pub(crate) fn allowed(status: GraphStatus, state: NodeState) -> bool {
    status.is_editable() && !state.is_done()
}

/// Pose ou retire le point de pause d'un nœud, graphe en brouillon, en cours ou en pause.
pub(crate) fn set(root: &Path, id: i64, node: &str, enabled: bool) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    with_plan(root, id, || {
        let db = open_db(root)?;
        let graph = load_graph(&db, id)?;
        let n = node_of(&graph, node)?;
        if enabled && !allowed(graph.status, n.state) {
            if !graph.status.is_editable() {
                return Err(Error::msg("ce graphe est terminé : plus de point de pause possible"));
            }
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

/// Nœuds marqués qui viennent de se terminer. N'écrit que s'il y a une marque à réarmer : appelée
/// deux fois par passage de l'ordonnanceur, elle ne prend pas le verrou d'écriture pour rien.
pub(super) fn reached(db: &Connection, id: i64) -> Result<Vec<String>> {
    // Nœud arrêté au moment où il a été marqué, et reparti (ou validé) depuis.
    const RESTARTED: &str = "graph_id = ?1 AND pause_after = ?2 AND state NOT IN ('blocked', 'failed')";
    let restarted: bool = db
        .query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM graph_nodes WHERE {RESTARTED})"),
            params![id, STOPPED],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if restarted {
        db.execute(
            &format!("UPDATE graph_nodes SET pause_after = ?3 WHERE {RESTARTED}"),
            params![id, STOPPED, ARMED],
        )
        .map_err(sql)?;
    }
    db.prepare(&format!(
        "SELECT node_id FROM graph_nodes
         WHERE graph_id = ?1 AND pause_after = ?2 AND state IN ({ENDED}) ORDER BY position"
    ))
    .and_then(|mut s| s.query_map(params![id, ARMED], |r| r.get(0))?.collect())
    .map_err(sql)
}

/// Point de pause atteint et enregistré, à annoncer hors du plan ([`announce`]).
pub(super) struct Reached {
    /// Titre du graphe.
    title: String,
    /// Nœuds dont la marque a été retirée.
    nodes: Vec<String>,
    /// Message enregistré sur le graphe.
    message: String,
    /// Arrêt compté sous le plan ([`Stopping::enter`]), pris par [`announce`].
    stopping: Stopping,
}

/// Met le graphe en pause si un nœud marqué s'est terminé. Plan tenu par l'appelant : seule la
/// décision est prise ici, la pause et le retrait des marques atteintes dans une même transaction
/// (déclenchée une fois, même après un plantage). Le reste est fait par [`announce`].
pub(super) fn pause_if_reached(ctx: &Ctx, db: &Connection, graph: &Graph) -> Result<Option<Reached>> {
    // Pause de quota en cours : elle garde son message et son état. La pause de point attend la
    // reprise du quota, qui la pose avant tout lancement ([`super::schedule`]).
    if ctx.runner.quota_paused.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let nodes = reached(db, ctx.graph)?;
    if nodes.is_empty() {
        return Ok(None);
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
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(sql)?;
    // Plus en cours depuis la lecture (fermeture d'IDEuh, qui ne prend pas le plan) : rien n'est
    // écrit, la marque reste pour la reprise.
    if !switch_status(
        &tx,
        ctx.graph,
        GraphStatus::Running,
        GraphStatus::Paused,
        Some(&message),
    )? {
        return Ok(None);
    }
    for node in &nodes {
        write(&tx, ctx.graph, node, 0)?;
    }
    tx.commit().map_err(sql)?;
    // Encore sous le plan : une reprise, qui le prend, attend alors la fin de cette pause.
    ctx.runner.halt();
    // Compté sous le plan, comme la pause manuelle : [`announce`] n'arrête qu'ensuite.
    let stopping = Stopping::enter(&ctx.root, ctx.graph, ctx.runner.clone());
    Ok(Some(Reached {
        title: graph.title.clone(),
        nodes,
        message,
        stopping,
    }))
}

/// Suites d'une pause déjà enregistrée, hors du plan : note d'intégration (qui attend le
/// registre des vérifications), arrêt des nœuds lancés, interface et alerte. Rien ici ne peut défaire la pause.
pub(super) fn announce(ctx: &Ctx, reached: Reached) {
    let Reached {
        title,
        nodes,
        message,
        stopping,
    } = reached;
    let noted = with_integration_note(&ctx.root, ctx.graph, &message);
    if noted != message {
        // Seulement si la pause est toujours celle-ci : une reprise a pu passer.
        let updated = ctx.db().and_then(|db| {
            db.execute(
                "UPDATE graphs SET message = ?1 WHERE id = ?2 AND status = 'paused' AND message = ?3",
                params![noted, ctx.graph, message],
            )
            .map_err(sql)
        });
        if let Err(e) = updated {
            eprintln!("[ideuh] graphe {} : message de pause : {e}", ctx.graph);
        }
    }
    ctx.stop_paused(stopping, noted.clone());
    for node in &nodes {
        emit(&ctx.core, &ctx.root, ctx.graph, node, false);
    }
    ctx.alert(AlertKind::Action, &format!("IDEuh : graphe en pause ({title})"), &noted);
}

/// Graphe terminé : les marques restantes n'ont plus d'objet. Pas à la reprise : une marque posée
/// avant une pause manuelle doit survivre à celle-ci (voir le haut du module).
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

/// Le relais `to` reprend la tâche de `from`, et son point de pause avec. Montée à valider (relais
/// créé arrêté) : la marque attend qu'il parte, sinon le graphe se mettrait en pause aussitôt et la
/// vraie fin du relais passerait inaperçue.
pub(super) fn hand_over(db: &Connection, id: i64, from: &str, to: &str) -> Result<()> {
    db.execute(
        "UPDATE graph_nodes SET pause_after = CASE WHEN state IN ('blocked', 'failed') THEN ?1 ELSE ?2 END
         WHERE graph_id = ?3 AND node_id = ?4
         AND EXISTS (SELECT 1 FROM graph_nodes WHERE graph_id = ?3 AND node_id = ?5 AND pause_after != 0)",
        params![STOPPED, ARMED, id, to, from],
    )
    .map_err(sql)?;
    write(db, id, from, 0)
}

/// Nœud refusé : il ne repartira pas de lui-même, une marque qui attendait sa reprise n'a plus
/// d'objet. Une marque armée reste : elle dit que cette fin n'a pas encore été prise en compte.
pub(super) fn forget_rejected(db: &Connection, id: i64, node: &str) -> Result<()> {
    db.execute(
        "UPDATE graph_nodes SET pause_after = 0 WHERE graph_id = ?1 AND node_id = ?2 AND pause_after = ?3",
        params![id, node, STOPPED],
    )
    .map_err(sql)?;
    Ok(())
}

/// Relais retiré : son point de pause revient au nœud `keep`, arrêté, pour quand il repartira.
pub(super) fn give_back(db: &Connection, id: i64, keep: &str) -> Result<()> {
    write(db, id, keep, STOPPED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La règle de pose est celle de l'interface : graphe modifiable, nœud pas encore terminé.
    #[test]
    fn a_pause_point_is_allowed_only_before_the_node_ends() {
        use GraphStatus::{Done, Draft, Paused, Running};
        use NodeState::{Blocked, Escalated, Failed, Merged, Pending, Ready, Skipped};
        for (status, state, expected) in [
            (Draft, Pending, true),
            (Running, Ready, true),
            (Paused, Ready, true),
            (Running, Blocked, true),
            (Running, Failed, true),
            (Running, Merged, false),
            (Running, Skipped, false),
            (Running, Escalated, false),
            (Done, Pending, false),
        ] {
            assert_eq!(allowed(status, state), expected, "{status:?} / {state:?}");
        }
    }
}

//! Orchestration en escalade : un agent qui bute (vérifications, relecture ou intégration
//! toujours en échec après ses réparations) passe le relais au palier suivant de l'échelle de
//! son exécuteur. Le relais est un nœud greffé au graphe, visible : il reprend la même tâche
//! (branche, worktree, session) avec un modèle plus fort, et le rapport d'échec comme consigne.
//! Un palier marqué `confirm` attend votre accord (nœud arrêté, « Relancer » pour monter).

use rusqlite::params;

use super::*;
use crate::orchestrator::{Climb, GraphNode};

/// Début du message d'un relais qui attend votre accord (il n'a pas encore démarré).
const CLIMB_PENDING: &str = "Montée vers";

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
    with_plan(&ctx.root, ctx.graph, || escalate_held(ctx, node_id, reason, report))
}

/// [`escalate`], plan tenu par l'appelant.
fn escalate_held(ctx: &Ctx, node_id: &str, reason: &str, report: &str) -> Result<bool> {
    let graph = ctx.graph()?;
    let node = node_of(&graph, node_id)?;
    let grafted = crate::tasks::atomic(&ctx.db()?, |db| {
        graft(db, &graph, &node, &ctx.settings.assistants, reason, report)
    })?;
    let Some((_, target)) = grafted else {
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
    let assistant = node.executor_in(&graph.config).assistant();
    let ladder = assistant.ladder(assistants);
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
                "{CLIMB_PENDING} {label} à valider ({reason}) : « Relancer » pour monter, « Ignorer » pour s'en passer, « Annuler la montée » pour garder le nœud précédent arrêté."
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
    // Un point de pause suit la tâche : elle se terminera avec son relais, à valider ou non.
    pause_point::hand_over(db, graph.id, &node.id, &id)?;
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

/// Le relais n'a pas encore démarré : en attente, prêt, ou montée à valider sans rien d'exécuté.
fn unstarted(node: &GraphNode) -> bool {
    match node.state {
        NodeState::Pending | NodeState::Ready => true,
        NodeState::Blocked => {
            node.attempts == 0
                && node.output.is_none()
                && node.message.as_deref().is_some_and(|m| m.starts_with(CLIMB_PENDING))
        }
        _ => false,
    }
}

impl GraphNode {
    /// Montée proposée, qui attend votre accord : le relais est arrêté et n'a pas démarré (on peut
    /// encore « Annuler la montée »). Évite à l'interface de lire le texte du message.
    pub fn climb_pending(&self) -> bool {
        self.state == NodeState::Blocked && self.climb.is_some() && unstarted(self)
    }
}

/// Dernier relais de la chaîne partie de `from_id`, démarré ou non : c'est lui qui porte la tâche.
/// Les relais traversés sont rendus aussi (le dernier en fin de liste).
pub(crate) fn relay_chain<'a>(graph: &'a Graph, from_id: &str) -> Vec<&'a GraphNode> {
    let mut chain: Vec<&GraphNode> = Vec::new();
    let mut current = from_id;
    while let Some(relay) = graph
        .nodes
        .iter()
        .find(|r| r.climb.as_ref().is_some_and(|c| c.from == current))
        // Une boucle dans un plan abîmé ne doit pas tourner sans fin.
        && !chain.iter().any(|r| r.id == relay.id)
    {
        chain.push(relay);
        current = &relay.id;
    }
    chain
}

/// Relais greffés après `from_id` (chaîne des paliers suivants), dans l'ordre. Refuse si l'un
/// d'eux a déjà démarré : on ne défait pas un travail commencé.
pub(super) fn relays_after<'a>(graph: &'a Graph, from_id: &str) -> Result<Vec<&'a GraphNode>> {
    let chain = relay_chain(graph, from_id);
    if let Some(relay) = chain.iter().find(|r| !unstarted(r)) {
        return Err(Error::msg(format!(
            "le relais « {} » a déjà démarré : il n'est pas retiré (relancez-le ou ignorez-le plutôt)",
            relay.id
        )));
    }
    Ok(chain)
}

/// Supprime des relais du graphe et rebranche sur `keep` ceux qui en dépendaient.
pub(super) fn detach(db: &rusqlite::Connection, graph: &Graph, relays: &[&GraphNode], keep: &str) -> Result<()> {
    let gone = |id: &str| relays.iter().any(|r| r.id == id);
    for other in graph.nodes.iter().filter(|n| !gone(&n.id)) {
        if !other.depends.iter().any(|d| gone(d)) {
            continue;
        }
        let mut s = other.task.clone();
        let mut depends: Vec<String> = Vec::new();
        for d in &s.depends {
            let d = if gone(d) { keep } else { d };
            if !depends.iter().any(|x| x == d) {
                depends.push(d.to_string());
            }
        }
        s.depends = depends;
        db.execute(
            "UPDATE graph_nodes SET spec = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![serde_json::to_string(&s)?, graph.id, other.id],
        )
        .map_err(sql)?;
    }
    if relays.iter().any(|r| r.pause_after) {
        pause_point::give_back(db, graph.id, keep)?;
    }
    for r in relays {
        db.execute(
            "DELETE FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
            params![graph.id, r.id],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// Relance d'un nœud : ses relais pas encore démarrés sont retirés (dépendants rebranchés sur
/// lui), un relais démarré fait refuser l'action. Renvoie le nombre de relais retirés.
pub(super) fn drop_relays(db: &rusqlite::Connection, graph: &Graph, node: &GraphNode) -> Result<usize> {
    let chain = relays_after(graph, &node.id)?;
    if chain.is_empty() {
        return Ok(0);
    }
    detach(db, graph, &chain, &node.id)?;
    log_event(db, graph.id, Some(&node.id), "unclimb", "relais suivants retirés")?;
    Ok(chain.len())
}

/// « Annuler la montée » : retire ce relais en attente d'accord (et les suivants), le nœud
/// précédent reste arrêté, en attente de décision.
pub(super) fn cancel_climb(db: &rusqlite::Connection, graph: &Graph, relay: &GraphNode) -> Result<()> {
    let Some(climb) = &relay.climb else {
        return Err(Error::msg(format!("« {} » n'est pas un relais", relay.id)));
    };
    if !unstarted(relay) {
        return Err(Error::msg(format!(
            "le relais « {} » a déjà démarré : la montée ne peut plus être annulée",
            relay.id
        )));
    }
    let mut chain = vec![relay];
    chain.extend(relays_after(graph, &relay.id)?);
    detach(db, graph, &chain, &climb.from)?;
    db.execute(
        "UPDATE graph_nodes SET state = ?1, message = ?2 WHERE graph_id = ?3 AND node_id = ?4",
        params![
            NodeState::Blocked,
            "Montée annulée : en attente de votre décision.",
            graph.id,
            climb.from
        ],
    )
    .map_err(sql)?;
    log_event(db, graph.id, Some(&climb.from), "cancel_climb", "montée annulée")?;
    // Le nœud précédent attend de nouveau une décision : événement « blocked », comme graft.
    log_event(
        db,
        graph.id,
        Some(&climb.from),
        "blocked",
        "montée annulée : en attente de votre décision",
    )?;
    Ok(())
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
            power_off: Default::default(),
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
        assert!(p2.climb_pending() && !p1.climb_pending() && !a.climb_pending());
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a-p2"]);
        assert!(graft(&db, &graph, &p2, &assistants, "x", "y").unwrap().is_none());
        // Sous Windows, la base ouverte empêche de supprimer le dossier.
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Graphe a -> b, `a` escaladé vers `a-p1` (à valider si `confirm`), `a` marqué « escalated ».
    fn climbed(confirm: bool) -> (std::path::PathBuf, i64) {
        climbed_from(confirm, false)
    }

    /// [`climbed`], `a` portant un point de pause avant sa montée si `marked`.
    fn climbed_from(confirm: bool, marked: bool) -> (std::path::PathBuf, i64) {
        let root = std::env::temp_dir().join(format!("ideuh-unclimb-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        git2::Repository::init(&root).unwrap();
        let planned = crate::orchestrator::create_graph(&root, "g", "", &[task("a", &[]), task("b", &["a"])]).unwrap();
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
            claude_ladder: vec![rung("haiku", false), rung("sonnet", confirm)],
            ..Default::default()
        };
        if marked {
            pause_point::set(&root, id, "a", true).unwrap();
        }
        let db = open_db(&root).unwrap();
        let graph = load_graph(&db, id).unwrap();
        let a = node_of(&graph, "a").unwrap();
        graft(&db, &graph, &a, &assistants, "environnement", "rapport")
            .unwrap()
            .unwrap();
        db.execute(
            "UPDATE graph_nodes SET state = 'escalated' WHERE graph_id = ?1 AND node_id = 'a'",
            [id],
        )
        .unwrap();
        (root, id)
    }

    /// Montée à valider : le point de pause passe au relais sans mettre le graphe en pause, et
    /// compte à sa vraie fin, avant que ses dépendants ne partent.
    #[test]
    fn a_pause_point_waits_for_the_end_of_a_relay_to_approve() {
        let (root, id) = climbed_from(true, true);
        let db = open_db(&root).unwrap();
        set_status(&db, id, GraphStatus::Running, None).unwrap();
        let ctx = Ctx {
            core: crate::core::testing::core_in(&root).0,
            root: root.clone(),
            graph: id,
            settings: Settings::default(),
            runner: Default::default(),
        };
        let pass = || with_plan(&root, id, || advance(&ctx)).unwrap();
        let marked = |node: &str| node_of(&load_graph(&db, id).unwrap(), node).unwrap().pause_after;
        // Graphe parti sans `start` : la vérification finale s'ajoute au premier passage.
        assert!(matches!(pass(), Next::Again));
        // En attente d'accord : pas de pause, la marque reste sur le relais.
        assert!(matches!(pass(), Next::Go(_)));
        assert!(marked("a-p1") && !marked("a"));
        // Montée acceptée, puis relais intégré : la pause se pose, « b » n'est pas parti.
        node_action(&root, id, "a-p1", NodeAction::Retry).unwrap();
        assert!(matches!(pass(), Next::Go(_)));
        set_state(&db, id, "a-p1", NodeState::Merged, None).unwrap();
        assert!(matches!(pass(), Next::Paused(_)));
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(graph.status, GraphStatus::Paused);
        assert_eq!(node_of(&graph, "b").unwrap().state, NodeState::Pending);
        assert!(!marked("a-p1"));
        drop(db);
        crate::test_util::remove_dir(root);
    }

    /// Dépendance ajoutée à chaud vers un nœud relayé : posée sur son relais, sinon elle serait
    /// satisfaite tout de suite. Sans relais, l'enregistrement est refusé. En pause comme en cours.
    #[test]
    fn a_dependency_added_on_an_escalated_node_follows_its_relay() {
        use crate::orchestrator::{NodeEdit, save_graph};
        let edits = |root: &Path, id: i64| -> Vec<NodeEdit> {
            let graph = load_graph(&open_db(root).unwrap(), id).unwrap();
            graph.nodes.iter().map(NodeEdit::of).collect()
        };
        let added = |id: &str, deps: &[&str]| NodeEdit {
            task: task(id, deps),
            model: None,
            executor: None,
            x: None,
            y: None,
        };
        for status in [GraphStatus::Paused, GraphStatus::Running] {
            let (root, id) = climbed(false);
            set_status(&open_db(&root).unwrap(), id, status, None).unwrap();
            let mut nodes = edits(&root, id);
            // Nouveau nœud, et nœud existant à qui le lien s'ajoute (déjà lié au relais).
            nodes.push(added("c", &["a"]));
            nodes
                .iter_mut()
                .find(|e| e.task.id == "b")
                .unwrap()
                .task
                .depends
                .push("a".into());
            let out = save_graph(&root, id, &nodes).unwrap();
            assert!(out.errors.is_empty(), "{:?}", out.errors);
            for node in ["b", "c"] {
                assert_eq!(node_of(&out.graph, node).unwrap().depends, ["a-p1"]);
            }
            assert_eq!(
                node_of(&out.graph, "a-p1").unwrap().depends,
                ["a"],
                "le relais garde son lien"
            );
            assert!(out.warnings.iter().any(|w| w.node == "c" && w.reason.contains("a-p1")));

            // Relais supprimé dans le même enregistrement : refusé, rien ne change.
            let mut nodes = edits(&root, id);
            nodes.retain(|e| e.task.id == "a");
            nodes.push(added("d", &["a"]));
            let err = save_graph(&root, id, &nodes).unwrap_err().to_string();
            assert!(err.contains("n'a plus de relais"), "{err}");
            assert_eq!(edits(&root, id).len(), 4);
            crate::test_util::remove_dir(root);
        }
    }

    #[test]
    fn retry_drops_unstarted_relay_and_rewires_dependents() {
        let (root, id) = climbed(false);
        node_action(&root, id, "a", NodeAction::Retry).unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert!(node_of(&graph, "a-p1").is_err(), "relais retiré");
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a"]);
        assert_eq!(node_of(&graph, "a").unwrap().state, NodeState::Ready);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn reset_drops_pending_climb_awaiting_approval() {
        let (root, id) = climbed(true);
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(node_of(&graph, "a-p1").unwrap().state, NodeState::Blocked);
        node_action(&root, id, "a", NodeAction::Reset).unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert!(node_of(&graph, "a-p1").is_err());
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a"]);
        assert_eq!(node_of(&graph, "a").unwrap().state, NodeState::Ready);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn retry_leaves_started_relay_alone() {
        let (root, id) = climbed(false);
        let db = open_db(&root).unwrap();
        db.execute(
            "UPDATE graph_nodes SET state = 'failed', attempts = 2 WHERE graph_id = ?1 AND node_id = 'a-p1'",
            [id],
        )
        .unwrap();
        let err = node_action(&root, id, "a", NodeAction::Retry).unwrap_err().to_string();
        assert!(err.contains("a-p1") && err.contains("déjà démarré"), "{err}");
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(node_of(&graph, "a-p1").unwrap().state, NodeState::Failed);
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a-p1"]);
        assert_eq!(node_of(&graph, "a").unwrap().state, NodeState::Escalated);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn cancel_climb_keeps_previous_node_stopped() {
        let (root, id) = climbed(true);
        node_action(&root, id, "a-p1", NodeAction::CancelClimb).unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert!(node_of(&graph, "a-p1").is_err());
        assert_eq!(node_of(&graph, "b").unwrap().depends, ["a"]);
        let a = node_of(&graph, "a").unwrap();
        assert_eq!(a.state, NodeState::Blocked);
        assert!(a.message.as_deref().unwrap().contains("Montée annulée"));
        // Plus de relais à annuler.
        assert!(node_action(&root, id, "a", NodeAction::CancelClimb).is_err());
        crate::test_util::remove_dir(root);
    }
}

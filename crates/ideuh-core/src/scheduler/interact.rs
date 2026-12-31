//! Interactivité des nœuds arrêtés : l'utilisateur corrige (un nœud « Correction » est
//! ajouté au graphe, le nœud arrêté en dépend et se relance seul une fois la correction
//! intégrée), écarte des points de relecture, ou donne une consigne à un agent.

use serde::Deserialize;

use super::nodes::node_of;
use super::*;
use crate::core::{Core, ProjectEvent};
use crate::orchestrator::{Dismissed, PlannedTask, Risk};
use crate::reviewer::{Finding, Severity};

/// Demande de correction d'un nœud arrêté.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixRequest {
    /// Points de relecture à corriger (indices dans la relecture du nœud).
    #[serde(default)]
    pub findings: Vec<usize>,
    /// Points écartés, avec leur raison (indices dans la relecture du nœud).
    #[serde(default)]
    pub dismiss: Vec<(usize, String)>,
    /// Consigne libre de l'utilisateur.
    #[serde(default)]
    pub instruction: String,
}

fn severity_label(s: Severity) -> &'static str {
    match s {
        Severity::Blocker => "BLOQUANT",
        Severity::Major => "MAJEUR",
        Severity::Minor => "mineur",
        Severity::External => "à vérifier hors du dépôt",
    }
}

fn finding_text(f: &Finding) -> String {
    let at = f.line.map_or(f.file.clone(), |l| format!("{}:{l}", f.file));
    format!(
        "- [{}] {} ({at})\n  {}",
        severity_label(f.severity),
        f.title,
        f.detail.replace('\n', "\n  ")
    )
}

/// Consigne de l'agent de correction ; `None` s'il n'y a rien à corriger (seulement des
/// points écartés : le nœud est simplement relancé).
pub(super) fn fix_prompt(graph: &Graph, node: &GraphNode, request: &FixRequest) -> Option<String> {
    let mut parts = Vec::new();
    let selected: Vec<&Finding> = node
        .review
        .iter()
        .flat_map(|r| request.findings.iter().filter_map(|i| r.findings.get(*i)))
        .collect();
    if !selected.is_empty() {
        parts.push(format!(
            "## Points relevés par la relecture « {} »\n{}",
            node.title,
            selected.iter().map(|f| finding_text(f)).collect::<Vec<_>>().join("\n")
        ));
    }
    // Vérifications ou commande en échec : leur rapport.
    if matches!(node.kind, NodeKind::Check | NodeKind::Test | NodeKind::Shell) {
        let report = node.output.as_deref().or(node.message.as_deref()).unwrap_or("").trim();
        if !report.is_empty() {
            let title = match node.kind {
                NodeKind::Check => "Vérifications en échec",
                NodeKind::Test => "Tests en échec",
                _ => "Commande en échec",
            };
            let command = node
                .command
                .as_deref()
                .map(|c| format!("Commande : `{c}`\n\n"))
                .unwrap_or_default();
            parts.push(format!("## {title} : {}\n{command}{report}", node.title));
        }
    }
    let instruction = request.instruction.trim();
    if !instruction.is_empty() {
        parts.push(format!("## Consigne de l'utilisateur\n{instruction}"));
    }
    if parts.is_empty() || (selected.is_empty() && instruction.is_empty() && node.kind.is_review()) {
        return None;
    }
    Some(format!(
        "Corrige le travail déjà intégré du graphe « {} » (objectif : {}). Le nœud « {} » s'est \
         arrêté ; il sera relancé une fois ta correction intégrée.\n\n{}\n\nNe corrige que ce qui est \
         demandé, sans refaire le reste.",
        graph.title,
        graph.objective.trim(),
        node.title,
        parts.join("\n\n")
    ))
}

/// Identifiant libre pour la correction de `node`.
fn fix_id(graph: &Graph, node: &str) -> String {
    (1..)
        .map(|n| format!("{node}-correction-{n}"))
        .find(|id| graph.nodes.iter().all(|x| &x.id != id))
        .unwrap()
}

/// Nœud que corrige la correction `id` (voir [`fix_id`]).
pub fn corrected_node(id: &str) -> Option<&str> {
    let (node, n) = id.rsplit_once("-correction-")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(node)
}

/// Nœud qu'IDEuh ajoute de lui-même : relais d'une montée, correction, relecture de sécurité ou
/// vérification finale.
pub fn added_by_ideuh(task: &PlannedTask) -> bool {
    task.climb.is_some()
        || corrected_node(&task.id).is_some()
        || (task.kind == NodeKind::Security && task.id.starts_with("relecture-securite"))
        || (task.kind == NodeKind::Check && task.id.starts_with("verification-finale"))
}

/// Corrections déjà ajoutées pour le nœud d'origine de `node` (relais compris).
pub(super) fn past_corrections(graph: &Graph, node: &GraphNode) -> usize {
    let first = super::escalate::origin(graph, node);
    let chain: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| super::escalate::origin(graph, n).id == first.id)
        .map(|n| n.id.as_str())
        .collect();
    graph
        .nodes
        .iter()
        .filter(|m| {
            chain.iter().any(|c| {
                m.id.strip_prefix(c)
                    .and_then(|r| r.strip_prefix("-correction-"))
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .count()
}

/// Palier de départ de la prochaine correction de `node` : leur nombre donne le rang,
/// `correction_rungs` le palier.
fn correction_tier(graph: &Graph, node: &GraphNode, rungs: &[u32]) -> Option<u32> {
    rungs.get(past_corrections(graph, node)).or(rungs.last()).copied()
}

/// Ajoute le nœud de correction (sans dépendance : il part du travail intégré) et fait
/// dépendre de lui le nœud arrêté, remis en attente. Renvoie l'identifiant du nouveau nœud.
pub(super) fn add_fix_node(
    db: &Connection,
    graph: &Graph,
    node: &GraphNode,
    prompt: &str,
    rungs: &[u32],
) -> Result<String> {
    let id = fix_id(graph, &node.id);
    let task = PlannedTask {
        id: id.clone(),
        title: format!("Correction : {}", node.title),
        goal: prompt.to_string(),
        kind: NodeKind::Agent,
        repo: node.repo.clone(),
        climb: None,
        effort: None,
        tier: correction_tier(graph, node, rungs),
        command: None,
        depends: vec![],
        paths: vec![],
        locks: vec![],
        acceptance: vec!["Les points demandés sont corrigés, sans régression.".into()],
        checks: vec![],
        read_only_paths: vec![],
        power_off: Default::default(),
        risk: Risk::Medium,
    };
    let position: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM graph_nodes WHERE graph_id = ?1",
            [graph.id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    // Sans position : l'interface la place sans recouvrir d'autre carte.
    db.execute(
        "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
        params![graph.id, id, position, serde_json::to_string(&task)?],
    )
    .map_err(sql)?;
    let mut spec = node.task.clone();
    spec.depends.push(id.clone());
    db.execute(
        "UPDATE graph_nodes SET spec = ?1, state = 'pending', message = NULL, attempts = 0
         WHERE graph_id = ?2 AND node_id = ?3",
        params![serde_json::to_string(&spec)?, graph.id, node.id],
    )
    .map_err(sql)?;
    log_event(
        db,
        graph.id,
        Some(&node.id),
        "fix",
        &format!("correction demandée : {id}"),
    )?;
    Ok(id)
}

/// Points écartés ajoutés à ceux du graphe.
fn dismiss(db: &Connection, graph: &Graph, node: &GraphNode, dismiss: &[(usize, String)]) -> Result<()> {
    let Some(review) = &node.review else { return Ok(()) };
    let mut all = graph.dismissed.clone();
    for (i, reason) in dismiss {
        if let Some(f) = review.findings.get(*i) {
            let d = Dismissed {
                title: f.title.clone(),
                file: f.file.clone(),
                reason: reason.trim().to_string(),
            };
            if !all.iter().any(|x| x.title == d.title && x.file == d.file) {
                all.push(d);
            }
        }
    }
    db.execute(
        "UPDATE graphs SET dismissed = ?1 WHERE id = ?2",
        params![serde_json::to_string(&all)?, graph.id],
    )
    .map_err(sql)?;
    Ok(())
}

/// Nœud que l'utilisateur peut corriger : arrêté (ou refusé), pas en cours.
fn correctable(root: &Path, graph: &Graph, node: &GraphNode) -> Result<()> {
    refuse_active(root, graph.id, &node.id)?;
    if !matches!(node.state, NodeState::Blocked | NodeState::Failed) {
        return Err(Error::msg("seul un nœud arrêté se corrige"));
    }
    Ok(())
}

/// Corrige un nœud arrêté. Renvoie l'identifiant du nœud de correction (`None` : seulement
/// des points écartés, le nœud est relancé tel quel).
pub fn fix(root: &Path, id: i64, node: &str, request: &FixRequest, rungs: &[u32]) -> Result<Option<String>> {
    let _lease = crate::lease::ensure(root)?;
    wait_finishing(root, id, node);
    with_plan(root, id, || fix_held(root, id, node, request, rungs))
}

/// [`fix`], plan tenu par l'appelant.
fn fix_held(root: &Path, id: i64, node: &str, request: &FixRequest, rungs: &[u32]) -> Result<Option<String>> {
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    let n = node_of(&graph, node)?;
    correctable(root, &graph, &n)?;
    dismiss(&db, &graph, &n, &request.dismiss)?;
    match fix_prompt(&graph, &n, request) {
        Some(prompt) => add_fix_node(&db, &graph, &n, &prompt, rungs).map(Some),
        // Tout est écarté d'une relecture : elle est validée, pas relancée (une relecture
        // complète pour rien).
        None if !request.dismiss.is_empty() && n.kind.is_review() && n.review.is_some() => {
            let review = n.review.as_ref().map(|r| r.findings.as_slice()).unwrap_or_default();
            let reasons: Vec<String> = request
                .dismiss
                .iter()
                .filter_map(|(i, reason)| {
                    review
                        .get(*i)
                        .map(|f| format!("- {} ({}) : {}", f.title, f.file, reason.trim()))
                })
                .collect();
            set_state(
                &db,
                id,
                node,
                NodeState::Merged,
                Some(&format!("relecture validée, points écartés :\n{}", reasons.join("\n"))),
            )?;
            Ok(None)
        }
        None if !request.dismiss.is_empty() => {
            db.execute(
                "UPDATE graph_nodes SET state = 'ready', message = NULL, attempts = 0
                 WHERE graph_id = ?1 AND node_id = ?2",
                params![id, node],
            )
            .map_err(sql)?;
            log_event(&db, id, Some(node), "retry", "points écartés : relance")?;
            Ok(None)
        }
        None => Err(Error::msg("cochez au moins un point, ou écrivez une consigne")),
    }
}

/// Consigne pour l'agent d'un nœud arrêté : transmise dans sa session au prochain lancement.
pub fn instruct(root: &Path, id: i64, node: &str, text: &str) -> Result<()> {
    let _lease = crate::lease::ensure(root)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::msg("consigne vide"));
    }
    wait_finishing(root, id, node);
    with_plan(root, id, || instruct_held(root, id, node, text))
}

/// [`instruct`], plan tenu par l'appelant.
fn instruct_held(root: &Path, id: i64, node: &str, text: &str) -> Result<()> {
    let db = open_db(root)?;
    let graph = load_graph(&db, id)?;
    let n = node_of(&graph, node)?;
    correctable(root, &graph, &n)?;
    if n.kind != NodeKind::Agent {
        return Err(Error::msg("seul un nœud agent reçoit une consigne"));
    }
    if let Some(t) = &n.task_id {
        crate::tasks::set_attempts(&db, t, 0, false)?;
    }
    db.execute(
        "UPDATE graph_nodes SET instruction = ?1, state = 'ready', message = NULL, attempts = 0
         WHERE graph_id = ?2 AND node_id = ?3",
        params![text, id, node],
    )
    .map_err(sql)?;
    log_event(&db, id, Some(node), "instruction", text)
}

pub async fn graph_node_fix(
    core: &Core,
    root: &str,
    id: i64,
    node: String,
    request: FixRequest,
) -> Result<Option<String>> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    let rungs = core.settings.get().assistants.correction_rungs;
    let created = blocking(move || fix(&root, id, &node, &request, &rungs)).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(created)
}

pub async fn graph_node_instruct(core: &Core, root: &str, id: i64, node: String, text: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let target = root.clone();
    blocking(move || instruct(&root, id, &node, &text)).await?;
    crate::tabs::emit_project(core, &target, ProjectEvent::GraphChanged { graph_id: id });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reviewer::Review;

    fn finding(sev: Severity, title: &str) -> Finding {
        Finding {
            severity: sev,
            file: "src/a.rs".into(),
            line: Some(3),
            title: title.into(),
            detail: format!("détail de {title}"),
        }
    }

    #[test]
    fn corrections_and_instructions() {
        let root = std::env::temp_dir().join(format!("ideuh-fix-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let task = |id: &str, kind: NodeKind, deps: &[&str]| PlannedTask {
            id: id.into(),
            title: format!("Nœud {id}"),
            goal: String::new(),
            kind,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: (kind == NodeKind::Shell).then(|| "cargo test".into()),
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: Risk::Low,
        };
        let review = Review {
            verdict: "changes".into(),
            summary: "s".into(),
            findings: vec![
                finding(Severity::Blocker, "Panique"),
                finding(Severity::Major, "Test manquant"),
                finding(Severity::Major, "Roadmap Trilium absente"),
            ],
        };
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', 'obj', 's', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        let nodes = [
            (task("impl", NodeKind::Agent, &[]), "merged", None, Some(10.0)),
            (
                task("rev", NodeKind::Review, &["impl"]),
                "blocked",
                Some(serde_json::to_string(&review).unwrap()),
                Some(300.0),
            ),
            (task("tests", NodeKind::Shell, &["rev"]), "blocked", None, None),
            (task("suite", NodeKind::Agent, &["rev"]), "pending", None, None),
        ];
        for (i, (t, state, review, y)) in nodes.iter().enumerate() {
            db.execute(
                "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, review, x, y, output)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id,
                    t.id,
                    i as i64,
                    serde_json::to_string(t).unwrap(),
                    state,
                    review,
                    y.map(|_| 50.0),
                    y,
                    (t.kind == NodeKind::Shell).then_some("FAIL : test parse")
                ],
            )
            .unwrap();
        }

        // Rien de coché ni de consigne : refusé.
        assert!(fix(&root, id, "rev", &FixRequest::default(), &[0, 1, 2]).is_err());
        // Deux points cochés, un écarté, une consigne.
        let fixed = fix(
            &root,
            id,
            "rev",
            &FixRequest {
                findings: vec![0, 1],
                dismiss: vec![(2, "hors du dépôt".into())],
                instruction: "Garde l'API publique".into(),
            },
            &[0, 1, 2],
        )
        .unwrap()
        .unwrap();
        assert_eq!(fixed, "rev-correction-1");
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        // Rang de correction -> palier : la 1re au palier 0, la 2e au 1, la dernière valeur répétée.
        assert_eq!(node_of(&graph, &fixed).unwrap().tier, Some(0));
        let rev = node_of(&graph, "rev").unwrap();
        assert_eq!(correction_tier(&graph, &rev, &[0, 1, 2]), Some(1));
        assert_eq!(correction_tier(&graph, &rev, &[0]), Some(0));
        assert_eq!(correction_tier(&graph, &rev, &[0, 2]), Some(2));
        assert_eq!(correction_tier(&graph, &rev, &[]), None);
        let fix_node = node_of(&graph, &fixed).unwrap();
        assert_eq!(fix_node.kind, NodeKind::Agent);
        assert_eq!(fix_node.state, NodeState::Pending);
        assert!(fix_node.depends.is_empty());
        assert_eq!((fix_node.x, fix_node.y), (None, None));
        assert!(fix_node.goal.contains("[BLOQUANT] Panique (src/a.rs:3)"));
        assert!(fix_node.goal.contains("Test manquant"));
        assert!(!fix_node.goal.contains("Roadmap"));
        assert!(fix_node.goal.contains("Garde l'API publique"));
        let rev = node_of(&graph, "rev").unwrap();
        assert_eq!(rev.state, NodeState::Pending);
        assert_eq!(rev.depends, ["impl", "rev-correction-1"]);
        assert_eq!(
            graph.dismissed,
            [Dismissed {
                title: "Roadmap Trilium absente".into(),
                file: "src/a.rs".into(),
                reason: "hors du dépôt".into()
            }]
        );
        // Le plan reste valide (le graphe peut repartir).
        let plan = crate::orchestrator::Plan {
            title: String::new(),
            summary: String::new(),
            tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
        };
        assert!(crate::orchestrator::validate(&plan, std::path::Path::new("/projet"), &[String::new()]).is_empty());

        // Commande en échec : son rapport part dans la correction, même sans consigne.
        let shell_fix = fix(&root, id, "tests", &FixRequest::default(), &[0, 1, 2])
            .unwrap()
            .unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        let goal = &node_of(&graph, &shell_fix).unwrap().goal;
        assert!(
            goal.contains("Commande en échec") && goal.contains("cargo test") && goal.contains("FAIL : test parse")
        );

        // Tout écarté, sans consigne : la relecture est validée, pas relancée.
        let db = open_db(&root).unwrap();
        db.execute(
            "UPDATE graph_nodes SET state = 'blocked' WHERE graph_id = ?1 AND node_id = 'rev'",
            [id],
        )
        .unwrap();
        let out = fix(
            &root,
            id,
            "rev",
            &FixRequest {
                findings: vec![],
                dismiss: vec![(0, "faux positif".into()), (1, "hors du dépôt".into())],
                instruction: String::new(),
            },
            &[0, 1, 2],
        )
        .unwrap();
        assert_eq!(out, None);
        let graph = load_graph(&db, id).unwrap();
        assert_eq!(node_of(&graph, "rev").unwrap().state, NodeState::Merged);
        assert!(node_of(&graph, "rev").unwrap().review.is_some());
        let logged: String = db
            .query_row(
                "SELECT text FROM graph_events WHERE graph_id = ?1 AND node_id = 'rev' ORDER BY rowid DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(logged.contains("relecture validée") && logged.contains("faux positif"));
        // Avec une consigne libre, comportement habituel : un nœud de correction.
        db.execute(
            "UPDATE graph_nodes SET state = 'blocked' WHERE graph_id = ?1 AND node_id = 'rev'",
            [id],
        )
        .unwrap();
        let with_instruction = FixRequest {
            findings: vec![],
            dismiss: vec![(0, "x".into())],
            instruction: "Ajoute un test".into(),
        };
        assert!(fix(&root, id, "rev", &with_instruction, &[0]).unwrap().is_some());

        // Liste des nœuds pour le relecteur : un agent intégré sans commit est bloquant d'office.
        let graph = load_graph(&db, id).unwrap();
        let mut commits = HashMap::new();
        let (text, auto) = super::nodes::node_overview(&graph, "", &commits);
        assert!(text.contains("Nœud impl [agent] : merged (aucun commit dans le run)"));
        assert_eq!(auto.len(), 1);
        assert_eq!(auto[0].severity, Severity::Blocker);
        assert!(auto[0].title.contains("Nœud impl"));
        db.execute(
            "UPDATE graph_nodes SET task_id = 'T1' WHERE graph_id = ?1 AND node_id = 'impl'",
            [id],
        )
        .unwrap();
        let graph = load_graph(&db, id).unwrap();
        commits.insert("T1".to_string(), vec!["abc1234 Tâche : impl".to_string()]);
        let (text, auto) = super::nodes::node_overview(&graph, "", &commits);
        assert!(auto.is_empty());
        assert!(text.contains("Nœud impl [agent] : merged\n    - abc1234 Tâche : impl"));
        // Relecture d'un autre dépôt : ce nœud est relu avec son propre run, pas de point.
        let (text, auto) = super::nodes::node_overview(&graph, "api", &HashMap::new());
        assert!(auto.is_empty(), "{auto:?}");
        assert!(text.contains("relu avec son propre run"));

        // Consigne : seulement pour un agent arrêté.
        assert!(instruct(&root, id, "suite", "fais ceci").is_err(), "nœud en attente");
        open_db(&root)
            .unwrap()
            .execute(
                "UPDATE graph_nodes SET state = 'blocked' WHERE graph_id = ?1 AND node_id = 'suite'",
                [id],
            )
            .unwrap();
        assert!(instruct(&root, id, "suite", "  ").is_err());
        instruct(&root, id, "suite", "Utilise la crate existante").unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        let suite = node_of(&graph, "suite").unwrap();
        assert_eq!(suite.state, NodeState::Ready);
        assert_eq!(suite.instruction.as_deref(), Some("Utilise la crate existante"));
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }
}

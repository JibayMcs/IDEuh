//! Graphe en vérification finale ([`VerifyMode::Final`]) : un nœud `check` par dépôt passe toutes
//! les gates du projet après tous les autres nœuds. IDEuh l'ajoute s'il manque, le garde en
//! dernier quand le plan change, et corrige ses échecs tout seul, un nombre borné de fois. Aucune
//! vérification intermédiaire n'est jamais ajoutée.

use std::collections::BTreeSet;

use super::interact::{FixRequest, add_fix_node, fix_prompt, past_corrections};
use super::nodes::node_of;
use super::*;
use crate::gates::{Gate, GateResult};
use crate::orchestrator::{PlannedTask, Risk, VerifyMode};
use crate::process::Cancel;

const TITLE: &str = "Vérification finale";
const SECURITY_TITLE: &str = "Relecture de sécurité";

/// Sortie des gates mise dans la consigne d'une correction, au plus : la consigne est un argument
/// de commande, que Linux limite à 128 Kio.
const PROMPT_OUTPUT: usize = 60_000;

/// Fichiers cités par nœud intégré, et taille de la liste, au plus.
const LISTED_FILES: usize = 30;
const LISTED_BYTES: usize = 20_000;

/// Le nœud produit du code intégré au run.
fn writes(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Agent | NodeKind::Shell)
}

/// Nœuds qui dépendent de `id`, de proche en proche.
fn descendants(nodes: &[GraphNode], id: &str) -> HashSet<String> {
    reach(id, |at| {
        nodes
            .iter()
            .filter(|n| n.depends.iter().any(|d| d == at))
            .map(|n| n.id.clone())
            .collect()
    })
}

/// Nœuds dont dépend `id`, de proche en proche.
fn ancestors(nodes: &[GraphNode], id: &str) -> HashSet<String> {
    reach(id, |at| {
        nodes
            .iter()
            .find(|n| n.id == at)
            .map_or_else(Vec::new, |n| n.depends.clone())
    })
}

fn reach(from: &str, next: impl Fn(&str) -> Vec<String>) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut todo = next(from);
    while let Some(id) = todo.pop() {
        if seen.insert(id.clone()) {
            todo.extend(next(&id));
        }
    }
    seen
}

/// Nœud de ce type du dépôt, sans commandes propres ni code après lui ; le plus en aval.
fn find(nodes: &[GraphNode], repo: &str, kind: NodeKind) -> Option<String> {
    let last = |n: &&GraphNode| {
        let after = descendants(nodes, &n.id);
        n.kind == kind
            && n.repo == repo
            && n.checks.is_empty()
            && !nodes.iter().any(|o| writes(o.kind) && after.contains(&o.id))
    };
    let candidates: Vec<&GraphNode> = nodes.iter().filter(last).collect();
    candidates
        .iter()
        .find(|n| {
            let after = descendants(nodes, &n.id);
            !candidates.iter().any(|o| after.contains(&o.id))
        })
        .map(|n| n.id.clone())
}

/// Nœuds à placer avant le nœud final `id` : ceux sans suite, en dehors de lui, de ce qui vient
/// après lui et des extinctions. Une correction demandée par un nœud placé après lui en est.
fn loose(nodes: &[GraphNode], id: &str, finals: &[String]) -> Vec<String> {
    let after = descendants(nodes, id);
    let before = ancestors(nodes, id);
    // La correction de la vérification d'un autre dépôt ne change rien à celui-ci.
    let elsewhere = |n: &GraphNode| {
        finals
            .iter()
            .any(|f| f != id && n.id.starts_with(&format!("{f}-correction-")))
    };
    nodes
        .iter()
        .filter(|n| n.kind != NodeKind::Shutdown && !finals.contains(&n.id) && !elsewhere(n))
        .filter(|n| !after.contains(&n.id) && !before.contains(&n.id))
        .filter(|n| {
            nodes
                .iter()
                .filter(|o| o.kind != NodeKind::Shutdown && o.depends.contains(&n.id))
                .all(|o| after.contains(&o.id) || finals.contains(&o.id))
        })
        .map(|n| n.id.clone())
        .collect()
}

/// Dépôts où des nœuds produisent du code.
fn code_repos(graph: &Graph) -> BTreeSet<&str> {
    graph
        .nodes
        .iter()
        .filter(|n| writes(n.kind))
        .map(|n| n.repo.as_str())
        .collect()
}

/// Met les relectures de sécurité demandées puis les vérifications finales à leur place. La
/// sécurité d'abord : la vérification finale vient après elle, ses corrections sont testées.
pub(super) fn sync(db: &Connection, root: &Path, graph: &Graph) -> Result<bool> {
    let secured = sync_security(db, root, graph)?;
    let reloaded = secured.then(|| load_graph(db, graph.id)).transpose()?;
    Ok(sync_final(db, root, reloaded.as_ref().unwrap_or(graph))? || secured)
}

/// Une relecture de sécurité par dépôt (`securityReview`) : ajoutée si elle manque, après les
/// derniers nœuds de code, et relancée quand du code arrive avant elle.
fn sync_security(db: &Connection, root: &Path, graph: &Graph) -> Result<bool> {
    if !graph.config.security_review || !graph.nodes.iter().any(|n| writes(n.kind)) {
        return Ok(false);
    }
    let active = active_nodes(root, graph.id);
    atomic(db, |db| {
        let mut nodes = graph.nodes.clone();
        let mut changed = false;
        for repo in code_repos(graph) {
            let id = match find(&nodes, repo, NodeKind::Security) {
                Some(id) => id,
                None => {
                    insert(db, graph.id, &nodes, repo, NodeKind::Security)?;
                    nodes = load_graph(db, graph.id)?.nodes;
                    changed = true;
                    find(&nodes, repo, NodeKind::Security)
                        .ok_or_else(|| Error::msg("nœud de relecture de sécurité introuvable"))?
                }
            };
            let after = descendants(&nodes, &id);
            let before = ancestors(&nodes, &id);
            let code: HashSet<&str> = nodes
                .iter()
                .filter(|n| writes(n.kind) && n.repo == repo)
                .map(|n| n.id.as_str())
                .collect();
            // Dans l'ordre du plan.
            let missing: Vec<String> = nodes
                .iter()
                .map(|n| n.id.as_str())
                .filter(|n| code.contains(n) && !after.contains(*n) && !before.contains(*n))
                .filter(|n| !descendants(&nodes, n).iter().any(|d| code.contains(d.as_str())))
                .map(str::to_string)
                .collect();
            changed |= place(db, graph.id, &mut nodes, &id, missing, &active)?;
        }
        Ok(changed)
    })
}

/// Ajoute les dépendances `missing` au nœud `id`, et le remet en attente s'il doit repasser. Un
/// nœud en cours ou ignoré par l'utilisateur n'est pas touché.
fn place(
    db: &Connection,
    graph: i64,
    nodes: &mut [GraphNode],
    id: &str,
    missing: Vec<String>,
    active: &HashSet<String>,
) -> Result<bool> {
    let done: HashSet<String> = nodes
        .iter()
        .filter(|n| n.state.is_done())
        .map(|n| n.id.clone())
        .collect();
    let Some(node) = nodes.iter_mut().find(|n| n.id == id) else {
        return Ok(false);
    };
    // Ignoré : l'utilisateur s'en passe (la fusion du run, elle, exige toujours ses gates).
    if active.contains(id) || node.state == NodeState::Skipped {
        return Ok(false);
    }
    let mut changed = false;
    if !missing.is_empty() {
        node.task.depends.extend(missing.iter().cloned());
        db.execute(
            "UPDATE graph_nodes SET spec = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![serde_json::to_string(&node.task)?, graph, id],
        )
        .map_err(sql)?;
        changed = true;
    }
    let waits = node.task.depends.iter().any(|d| !done.contains(d));
    let again = match node.state {
        NodeState::Ready => waits,
        NodeState::Merged => waits || !missing.is_empty(),
        _ => false,
    };
    if again {
        set_state(db, graph, id, NodeState::Pending, None)?;
        node.state = NodeState::Pending;
        changed = true;
    }
    Ok(changed)
}

/// Met les nœuds de vérification finale à leur place (plan tenu par l'appelant) : ajoutés s'ils
/// manquent, reliés à tous les nœuds sans suite, remis en attente si du travail reste à intégrer
/// avant eux. Rend vrai si le plan a changé. Un nœud final en cours n'est pas touché : il est relu
/// à sa sortie.
fn sync_final(db: &Connection, root: &Path, graph: &Graph) -> Result<bool> {
    if graph.config.verify != VerifyMode::Final || !graph.nodes.iter().any(|n| n.kind == NodeKind::Agent) {
        return Ok(false);
    }
    let active = active_nodes(root, graph.id);
    atomic(db, |db| {
        let mut nodes = graph.nodes.clone();
        let mut finals = Vec::new();
        for repo in code_repos(graph) {
            finals.push(match find(&nodes, repo, NodeKind::Check) {
                Some(id) => id,
                None => {
                    insert(db, graph.id, &nodes, repo, NodeKind::Check)?;
                    nodes = load_graph(db, graph.id)?.nodes;
                    find(&nodes, repo, NodeKind::Check)
                        .ok_or_else(|| Error::msg("nœud de vérification finale introuvable"))?
                }
            });
        }
        let mut changed = nodes.len() != graph.nodes.len();
        for id in &finals {
            let missing = loose(&nodes, id, &finals);
            changed |= place(db, graph.id, &mut nodes, id, missing, &active)?;
        }
        Ok(changed)
    })
}

/// Ajoute au graphe la vérification finale ou la relecture de sécurité du dépôt, sans dépendance
/// pour l'instant.
fn insert(db: &Connection, graph: i64, nodes: &[GraphNode], repo: &str, kind: NodeKind) -> Result<()> {
    let (name, title, added) = match kind {
        NodeKind::Security => ("relecture-securite", SECURITY_TITLE, "relecture de sécurité ajoutée"),
        _ => ("verification-finale", TITLE, "vérification finale ajoutée"),
    };
    let base = match repo {
        "" => name.to_string(),
        repo => format!("{name}-{}", repo.replace(['/', '\\'], "-")),
    };
    let id = (1..)
        .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
        .find(|id| nodes.iter().all(|n| &n.id != id))
        .unwrap();
    let task = PlannedTask {
        id: id.clone(),
        title: title.into(),
        goal: String::new(),
        kind,
        repo: repo.to_string(),
        climb: None,
        effort: None,
        tier: None,
        command: None,
        depends: vec![],
        paths: vec![],
        locks: vec![],
        acceptance: vec![],
        checks: vec![],
        read_only_paths: vec![],
        power_off: Default::default(),
        risk: Risk::Low,
    };
    // Sous les autres quand ils ont tous une position choisie.
    let places: Option<Vec<(f64, f64)>> = nodes.iter().map(|n| n.x.zip(n.y)).collect();
    let place = places.filter(|p| !p.is_empty()).map(|p| {
        let x = p.iter().map(|(x, _)| x).sum::<f64>() / p.len() as f64;
        (x, p.iter().map(|(_, y)| *y).fold(f64::MIN, f64::max) + 140.0)
    });
    db.execute(
        "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, x, y)
         VALUES (?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM graph_nodes WHERE graph_id = ?1), ?3, 'pending', ?4, ?5)",
        params![
            graph,
            id,
            serde_json::to_string(&task)?,
            place.map(|p| p.0),
            place.map(|p| p.1)
        ],
    )
    .map_err(sql)?;
    log_event(db, graph, Some(&id), "added", added)
}

/// Une correction automatique peut-elle encore partir pour ce nœud ? Au plus autant que de paliers
/// de `correction_rungs`, celles de l'utilisateur comprises.
pub(super) fn may_correct(graph: &Graph, node: &GraphNode, rungs: &[u32]) -> bool {
    graph.config.verify == VerifyMode::Final && past_corrections(graph, node) < rungs.len()
}

/// Gates en échec qui échouent aussi sur la base du run : une correction n'y peut rien. À appeler
/// avec une place de vérification. Base indisponible : aucune.
pub(super) fn failing_on_base(
    ctx: &Ctx,
    cwd: &Path,
    base: &str,
    gates: &[Gate],
    results: &[GateResult],
    cancel: &Cancel,
) -> Result<Vec<String>> {
    let failed: Vec<&GateResult> = results.iter().filter(|r| !r.passed).collect();
    let wanted: Vec<&Gate> = gates
        .iter()
        .filter(|g| g.enabled && failed.iter().any(|r| r.name == g.name))
        .collect();
    if wanted.is_empty() || base.is_empty() {
        return Ok(vec![]);
    }
    let reference = crate::tasks::baseline::reference(&ctx.root, cwd, base, &wanted, &ctx.settings.tasks, cancel);
    if cancel.requested() || ctx.runner.cancelled.load(Ordering::SeqCst) {
        return Err(Error::Cancelled);
    }
    let reference = match reference {
        Ok(r) => r,
        Err(e) if e.is_cancelled() => return Err(e),
        Err(_) => return Ok(vec![]),
    };
    Ok(failed
        .into_iter()
        .filter(|r| crate::tasks::verify::failing_on_base(std::slice::from_ref(*r), &reference))
        .map(|r| r.name.clone())
        .collect())
}

/// Ajoute la correction du nœud `id`, qui se relancera après elle. Faux : le nombre prévu est
/// atteint, l'utilisateur décide. `on_base` : échecs à laisser de côté.
pub(super) fn correct(ctx: &Ctx, id: &str, results: &[GateResult], on_base: &[String]) -> Result<bool> {
    // Lu hors du plan : du travail git.
    let repo = node_of(&ctx.graph()?, id)?.repo.clone();
    let integrated = integrated_work(&ctx.root, &repo);
    let rungs = &ctx.settings.assistants.correction_rungs;
    let added = with_plan(&ctx.root, ctx.graph, || -> Result<bool> {
        if ctx.runner.cancelled.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let graph = ctx.graph()?;
        let mut node = node_of(&graph, id)?;
        if !may_correct(&graph, &node, rungs) {
            return Ok(false);
        }
        node.output = Some(crate::gates::report(&node.title, &shortened(results)));
        let Some(mut prompt) = fix_prompt(&graph, &node, &FixRequest::default()) else {
            return Ok(false);
        };
        if !on_base.is_empty() {
            prompt += &format!(
                "\n\nCes vérifications échouaient déjà avant ce travail, laisse-les de côté : {}.",
                on_base.join(", ")
            );
        }
        if !integrated.is_empty() {
            prompt += &format!("\n\n## Travail intégré au run (nœud : fichiers)\n{integrated}");
        }
        ctx.runner.entering(id, NodeState::Pending);
        atomic(&ctx.db()?, |db| add_fix_node(db, &graph, &node, &prompt, rungs))?;
        Ok(true)
    })?;
    if added {
        ctx.changed();
    }
    Ok(added)
}

/// Résultats dont les sorties tiennent ensemble dans une consigne : la fin de chacune est gardée.
fn shortened(results: &[GateResult]) -> Vec<GateResult> {
    let mut results = results.to_vec();
    let share = PROMPT_OUTPUT / results.iter().filter(|r| !r.passed).count().max(1);
    for r in results.iter_mut().filter(|r| !r.passed && r.output.len() > share) {
        let mut cut = r.output.len() - share;
        while !r.output.is_char_boundary(cut) {
            cut += 1;
        }
        r.output = format!("[… début coupé]\n{}", &r.output[cut..]);
    }
    results
}

/// Tâches intégrées au run (tous graphes), avec leurs fichiers.
fn integrated_work(root: &Path, repo: &str) -> String {
    let Ok(Some(run)) = crate::integration::run_info(root, repo) else {
        return String::new();
    };
    let mut seen = HashSet::new();
    let mut out = String::new();
    for item in &run.items {
        let Some(sha) = item.sha.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if item.status != crate::integration::ItemStatus::Integrated {
            continue;
        }
        // Même sommet qu'une autre tâche : elle n'a rien ajouté.
        let files = if seen.insert(sha) {
            let range = [&format!("{sha}^1"), sha];
            crate::git_cli::git(
                Path::new(&run.worktree),
                &["diff", "--name-only", range[0], range[1]],
                crate::git_cli::LOCAL_TIMEOUT,
            )
            .unwrap_or_default()
        } else {
            String::new()
        };
        let files: Vec<&str> = files.lines().collect();
        let mut line = format!("- {} : ", item.title);
        line += &match files.len() {
            0 => "aucun fichier".to_string(),
            n if n > LISTED_FILES => format!("{} et {} autres", files[..LISTED_FILES].join(", "), n - LISTED_FILES),
            _ => files.join(", "),
        };
        if out.len() + line.len() > LISTED_BYTES {
            out += "- [… liste coupée]\n";
            break;
        }
        out += &line;
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Graphe en base, sans rien lancer.
    struct Plan {
        root: PathBuf,
        id: i64,
    }

    impl Plan {
        fn new(verify: &str, nodes: &[(&str, NodeKind, &[&str], &str)]) -> Self {
            let root = std::env::temp_dir().join(format!("ideuh-final-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let db = open_db(&root).unwrap();
            db.execute(
                "INSERT INTO graphs (title, objective, summary, status, config, created_at)
                 VALUES ('G', 'o', 's', 'running', ?1, 0)",
                [format!(r#"{{"verify":"{verify}"}}"#)],
            )
            .unwrap();
            let id = db.last_insert_rowid();
            let plan = Self { root, id };
            nodes
                .iter()
                .for_each(|(n, kind, deps, repo)| plan.add(n, *kind, deps, repo));
            plan
        }

        fn add(&self, id: &str, kind: NodeKind, deps: &[&str], repo: &str) {
            let spec = serde_json::json!({
                "id": id, "title": id, "goal": "", "kind": kind, "repo": repo, "depends": deps, "risk": "low",
            });
            open_db(&self.root)
                .unwrap()
                .execute(
                    "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state)
                     VALUES (?1, ?2, (SELECT COUNT(*) FROM graph_nodes), ?3, 'pending')",
                    params![self.id, id, spec.to_string()],
                )
                .unwrap();
        }

        fn state(&self, id: &str, state: NodeState) {
            set_state(&open_db(&self.root).unwrap(), self.id, id, state, None).unwrap();
        }

        /// Place les nœuds finaux ; un second passage ne change plus rien.
        fn sync(&self) -> bool {
            let db = open_db(&self.root).unwrap();
            let changed = sync(&db, &self.root, &self.graph()).unwrap();
            assert!(!sync(&db, &self.root, &self.graph()).unwrap(), "stable");
            changed
        }

        fn graph(&self) -> Graph {
            load_graph(&open_db(&self.root).unwrap(), self.id).unwrap()
        }

        fn node(&self, id: &str) -> GraphNode {
            node_of(&self.graph(), id).unwrap()
        }
    }

    impl Drop for Plan {
        fn drop(&mut self) {
            crate::test_util::remove_dir(std::mem::take(&mut self.root));
        }
    }

    const FINAL: &str = "verification-finale";

    #[test]
    fn a_final_node_follows_every_leaf_but_the_shutdown() {
        let plan = Plan::new(
            "final",
            &[
                ("a", NodeKind::Agent, &[], ""),
                ("b", NodeKind::Agent, &["a"], ""),
                ("relecture", NodeKind::Review, &["a"], ""),
                ("eteindre", NodeKind::Shutdown, &["b"], ""),
            ],
        );
        assert!(plan.sync());
        let last = plan.node(FINAL);
        assert_eq!((last.title.as_str(), last.kind), (TITLE, NodeKind::Check));
        assert_eq!(last.depends, ["b", "relecture"]);
        assert_eq!(plan.graph().nodes.len(), 5);

        // Nœud ajouté à chaud, puis correction d'un nœud : avant lui aussi, même déjà réussi.
        for n in ["a", "b", "relecture", FINAL] {
            plan.state(n, NodeState::Merged);
        }
        plan.add("c", NodeKind::Agent, &[], "");
        assert!(plan.sync());
        let last = plan.node(FINAL);
        assert_eq!(last.depends, ["b", "relecture", "c"]);
        assert_eq!(last.state, NodeState::Pending);

        // Ignoré par l'utilisateur : laissé tel quel, et pas remplacé.
        plan.state(FINAL, NodeState::Skipped);
        plan.add("d", NodeKind::Agent, &[], "");
        assert!(!plan.sync());
    }

    #[test]
    fn a_security_review_sits_between_the_code_and_the_final_check() {
        let plan = Plan::new(
            "final",
            &[
                ("a", NodeKind::Agent, &[], ""),
                ("b", NodeKind::Agent, &["a"], ""),
                ("c", NodeKind::Shell, &[], ""),
                ("relecture", NodeKind::Review, &["b", "c"], ""),
            ],
        );
        open_db(&plan.root)
            .unwrap()
            .execute(
                "UPDATE graphs SET config = ?1",
                [r#"{"verify":"final","securityReview":true}"#],
            )
            .unwrap();
        assert!(plan.sync());
        let security = plan.node("relecture-securite");
        assert_eq!(
            (security.title.as_str(), security.kind),
            (SECURITY_TITLE, NodeKind::Security)
        );
        // Derniers nœuds de code, en parallèle de la relecture.
        assert_eq!(security.depends, ["b", "c"]);
        assert_eq!(plan.node(FINAL).depends, ["relecture", "relecture-securite"]);

        // Correction demandée par la sécurité : elle repasse, et la vérification finale après elle.
        for n in ["a", "b", "c", "relecture", "relecture-securite", FINAL] {
            plan.state(n, NodeState::Merged);
        }
        plan.state("relecture-securite", NodeState::Blocked);
        let graph = plan.graph();
        let security = node_of(&graph, "relecture-securite").unwrap();
        add_fix_node(&open_db(&plan.root).unwrap(), &graph, &security, "corrige", &[0]).unwrap();
        assert!(plan.sync());
        assert_eq!(
            plan.node("relecture-securite").depends,
            ["b", "c", "relecture-securite-correction-1"]
        );
        assert_eq!(plan.node(FINAL).state, NodeState::Pending);
        assert!(descendants(&plan.graph().nodes, "relecture-securite-correction-1").contains(FINAL));
        assert_eq!(plan.graph().nodes.len(), 7);
    }

    #[test]
    fn the_authors_last_check_is_kept() {
        let plan = Plan::new(
            "final",
            &[
                ("a", NodeKind::Agent, &[], ""),
                ("jalon", NodeKind::Check, &["a"], ""),
                ("b", NodeKind::Agent, &["jalon"], ""),
                ("ma-verif", NodeKind::Check, &["b"], ""),
                ("relecture", NodeKind::Review, &["ma-verif"], ""),
            ],
        );
        assert!(!plan.sync());

        // Correction demandée par la relecture qui la suit : la vérification repasse après elle.
        for n in ["a", "jalon", "b", "ma-verif"] {
            plan.state(n, NodeState::Merged);
        }
        plan.state("relecture", NodeState::Blocked);
        let request = FixRequest {
            instruction: "corrige".into(),
            ..Default::default()
        };
        let graph = plan.graph();
        let review = node_of(&graph, "relecture").unwrap();
        let prompt = fix_prompt(&graph, &review, &request).unwrap();
        add_fix_node(&open_db(&plan.root).unwrap(), &graph, &review, &prompt, &[0]).unwrap();
        assert!(plan.sync());
        assert_eq!(plan.node("ma-verif").depends, ["b", "relecture-correction-1"]);
        assert_eq!(plan.node("ma-verif").state, NodeState::Pending);
        assert_eq!(plan.graph().nodes.len(), 6);
    }

    #[test]
    fn one_final_node_per_repository() {
        let plan = Plan::new(
            "final",
            &[("a", NodeKind::Agent, &[], "api"), ("w", NodeKind::Agent, &[], "web")],
        );
        assert!(plan.sync());
        for repo in ["api", "web"] {
            let last = plan.node(&format!("{FINAL}-{repo}"));
            assert_eq!(last.repo, repo);
            assert_eq!(last.depends, ["a", "w"]);
        }
        // La correction de l'une ne fait pas repasser l'autre.
        let graph = plan.graph();
        let api = node_of(&graph, "verification-finale-api").unwrap();
        add_fix_node(&open_db(&plan.root).unwrap(), &graph, &api, "corrige", &[0]).unwrap();
        assert!(!plan.sync());
    }

    #[test]
    fn nothing_is_added_without_agents_or_in_each_mode() {
        let agents: &[(&str, NodeKind, &[&str], &str)] = &[("a", NodeKind::Agent, &[], "")];
        assert!(!Plan::new("each", agents).sync());
        assert!(!Plan::new("final", &[("s", NodeKind::Shell, &[], "")]).sync());
        let graph = Plan::new("each", agents).graph();
        assert!(!may_correct(&graph, &graph.nodes[0], &[0, 1, 2]));
    }

    /// La consigne d'une correction tient dans un argument de commande.
    #[test]
    fn long_reports_are_shortened_for_the_prompt() {
        let result = |output: String| -> GateResult {
            serde_json::from_value(serde_json::json!({
                "name": "g", "command": "c", "passed": false, "code": 1, "durationMs": 0, "output": output,
            }))
            .unwrap()
        };
        let results: Vec<GateResult> = (0..4).map(|_| result("é".repeat(20_000) + "FIN")).collect();
        let short = shortened(&results);
        assert!(short.iter().all(|r| r.output.ends_with("FIN")));
        assert!(short.iter().map(|r| r.output.len()).sum::<usize>() < PROMPT_OUTPUT + 200);
        assert_eq!(shortened(&[result("court".into())])[0].output, "court");
    }
}

//! Fil d'un nœud : aiguillage selon sa nature, et nœuds sans agent (commande, vérification,
//! relecture, exploration, notification, action humaine, validation).

use super::agent::run_agent;
use super::*;
use crate::gates::Gate;

const SHELL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub(super) fn node_of(graph: &Graph, id: &str) -> Result<GraphNode> {
    graph
        .nodes
        .iter()
        .find(|n| n.id == id)
        .cloned()
        .ok_or_else(|| Error::msg(format!("nœud {id} introuvable")))
}

pub(super) fn run_node(ctx: &Ctx, id: &str) -> Result<()> {
    let graph = ctx.graph()?;
    let node = node_of(&graph, id)?;
    match node.kind {
        NodeKind::Human => ctx.block(
            id,
            AlertKind::Action,
            &if node.goal.trim().is_empty() {
                "En attente de votre action : marquez le nœud comme fait une fois l'action réalisée.".to_string()
            } else {
                format!("À faire : {}", node.goal.trim())
            },
        ),
        NodeKind::Approval => ctx.block(
            id,
            AlertKind::Action,
            "En attente de votre validation : relisez les changements du run, puis validez ou refusez.",
        ),
        NodeKind::Notify => {
            let message = if node.goal.trim().is_empty() {
                &node.title
            } else {
                node.goal.trim()
            };
            ctx.alert(AlertKind::Action, &format!("IDEuh : {}", graph.title), message);
            ctx.set_output(id, message)?;
            ctx.set(id, NodeState::Merged, None)
        }
        NodeKind::Shell => run_shell(ctx, &node),
        NodeKind::Check | NodeKind::Test => run_check(ctx, &node),
        NodeKind::Review => run_review(ctx, &graph, &node),
        NodeKind::Explore => run_explore(ctx, &graph, &node),
        NodeKind::Agent => run_agent(ctx, &graph, &node),
    }
}

/// Jalon de vérification ou nœud de tests : commandes du nœud (sinon gates du projet) sur
/// l'état intégré, dans la file des vérifications.
fn run_check(ctx: &Ctx, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Verifying, None)?;
    ctx.clear_output(&node.id)?;
    let live = crate::tasks::live_log(&ctx.root, &format!("{}-{}", ctx.graph, node.id));
    crate::gates::live_phase(Some(&live), "verify");
    let (cwd, vars, base) = crate::integration::open_prepared(&ctx.root, &node.repo, &ctx.settings.tasks)?;
    let label = if node.kind == NodeKind::Test {
        "test"
    } else {
        "vérification"
    };
    let mut commands = node.checks.clone();
    if commands.is_empty()
        && node.kind == NodeKind::Test
        && let Some(c) = node.command.as_deref().filter(|c| !c.trim().is_empty())
    {
        commands.push(c.to_string());
    }
    let gates: Vec<Gate> = if commands.is_empty() {
        crate::gates::load(&crate::tasks::repo_dir(&ctx.root, &node.repo))?.gates
    } else {
        commands
            .iter()
            .enumerate()
            .map(|(i, c)| Gate::new(&format!("{label} {}", i + 1), c, ""))
            .collect()
    };
    let results = {
        let lock = crate::integration::run_lock(&ctx.root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _slot = crate::tasks::SLOTS.acquire_with(ctx.settings.tasks.test_slots(), || {
            crate::gates::live_mark(Some(&live), serde_json::json!({ "note": "waiting" }));
            ctx.activity(&node.id, crate::tasks::WAITING.to_string())
        });
        crate::tasks::baseline::run_gates(
            &ctx.root,
            &cwd,
            &gates,
            &vars,
            &ctx.settings.tasks,
            &crate::process::Cancel::new(),
            &base,
            Some(&live),
            |g| ctx.activity(&node.id, format!("gate : {g}")),
        )?
    };
    ctx.set_output(&node.id, &crate::gates::report(&node.title, &results))?;
    if results.iter().any(|r| r.env_error) {
        return ctx.block(&node.id, AlertKind::Error, &crate::tasks::env_error_message(&results));
    }
    let failed: Vec<&str> = results.iter().filter(|r| !r.passed).map(|r| r.name.as_str()).collect();
    if failed.is_empty() {
        ctx.set(&node.id, NodeState::Merged, None)
    } else {
        ctx.block(
            &node.id,
            AlertKind::Error,
            &format!(
                "{} en échec sur l'état intégré : {}",
                if node.kind == NodeKind::Test {
                    "Tests"
                } else {
                    "Vérifications"
                },
                failed.join(", ")
            ),
        )
    }
}

/// Relecture de tout le travail intégré (diff du run depuis sa base), en lecture seule.
fn run_review(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Reviewing, None)?;
    ctx.clear_output(&node.id)?;
    crate::integration::open_or_create(&ctx.root, &node.repo)?;
    let run = crate::integration::run_info(&ctx.root, &node.repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    let (diff, truncated) = crate::reviewer::task_diff(Path::new(&run.worktree), &run.base_sha)?;
    if diff.trim().is_empty() {
        ctx.set_output(&node.id, "Rien à relire : aucun changement intégré pour l'instant.")?;
        return ctx.set(&node.id, NodeState::Merged, None);
    }
    let cwd = Path::new(&run.cwd);
    let mut consigne = if node.goal.trim().is_empty() {
        format!(
            "Relis l'ensemble du travail intégré pour « {} ».",
            graph.objective.trim()
        )
    } else {
        node.goal.trim().to_string()
    };
    if !graph.dismissed.is_empty() {
        consigne +=
            "\n\nPoints écartés par l'utilisateur lors d'une relecture précédente : ne les relève pas à nouveau.";
        for d in &graph.dismissed {
            consigne += &format!("\n- {} ({}) : {}", d.title, d.file, d.reason);
        }
    }
    let input = crate::reviewer::prompt_for(
        &run.branch,
        &node.title,
        &consigne,
        &diff,
        truncated,
        "",
        &crate::reviewer::project_rules(cwd),
    );
    // Premier palier de l'escalade quand le graphe escalade : une relecture courante n'a pas
    // besoin du modèle le plus cher.
    let rung = node.rung_in(&graph.config, &ctx.settings.assistants).map(|(_, r)| r);
    let model = node
        .model
        .clone()
        .or_else(|| rung.as_ref().map(|r| r.model.clone()).filter(|m| !m.trim().is_empty()))
        .unwrap_or_else(|| ctx.settings.tasks.review_model.clone());
    let effort = rung
        .map(|r| r.effort)
        .or_else(|| node.effort.clone())
        .unwrap_or_default();
    ctx.activity(&node.id, format!("relecture de {}", run.branch));
    let key = format!("graphe-{}-{}", ctx.graph, node.id);
    let turn = crate::turns::Turn::claude(&model).graph(ctx.graph, Some(&node.id));
    let mut review = crate::reviewer::run_reviewer(
        cwd,
        &input,
        node.executor_in(&graph.config),
        &effort,
        &model,
        &ctx.settings,
        &key,
        (&ctx.root, turn),
    )?;
    // Un point écarté qui revient à l'identique ne bloque plus.
    review
        .findings
        .retain(|f| !graph.dismissed.iter().any(|d| d.title == f.title && d.file == f.file));
    ctx.set_output(&node.id, &crate::reviewer::report_text(&node.title, &review))?;
    ctx.db()?
        .execute(
            "UPDATE graph_nodes SET review = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![serde_json::to_string(&review)?, ctx.graph, node.id],
        )
        .map_err(sql)?;
    if review.approved() {
        ctx.set(&node.id, NodeState::Merged, None)
    } else {
        let n = review
            .findings
            .iter()
            .filter(|f| f.severity != crate::reviewer::Severity::Minor)
            .count();
        ctx.block(
            &node.id,
            AlertKind::Action,
            &format!(
                "Relecture : {n} point(s) bloquant(s) ou majeur(s). Cochez ceux à corriger (un nœud de \
                 correction part, puis la relecture se relance), écartez les autres, ou validez tel quel."
            ),
        )
    }
}

const EXPLORE_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Exploration en lecture seule de l'état intégré : rapport transmis aux nœuds dépendants.
fn run_explore(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Running, None)?;
    ctx.clear_output(&node.id)?;
    let (_, cwd) = crate::integration::open_or_create(&ctx.root, &node.repo)?;
    let question = if node.goal.trim().is_empty() {
        node.title.as_str()
    } else {
        node.goal.trim()
    };
    let prompt = format!(
        "Tu es un explorateur en lecture seule (Read, Grep, Glob) dans ce dépôt, pour le graphe de \
tâches « {} ». D'autres agents feront le travail ensuite : ton rapport leur servira de contexte.

Réponds par un rapport Markdown concis et factuel : fichiers et fonctions concernés (chemins \
relatifs), comportements actuels, contraintes, pièges, et ce qu'il faudra modifier. Pas de code \
complet, pas de spéculation.

## Question
{question}
",
        graph.title
    );
    // Exploration : beaucoup de lecture, peu de jugement, le premier palier suffit.
    let rung = node.rung_in(&graph.config, &ctx.settings.assistants).map(|(_, r)| r);
    let model = node
        .model
        .clone()
        .or_else(|| rung.as_ref().map(|r| r.model.clone()).filter(|m| !m.trim().is_empty()))
        .unwrap_or_else(|| graph.config.agent_model.clone());
    let effort = rung
        .map(|r| r.effort)
        .or_else(|| node.effort.clone())
        .unwrap_or_default();
    ctx.activity(&node.id, "exploration".into());
    let out = crate::claude_cli::Oneshot {
        what: "exploration",
        engine: node.executor_in(&graph.config),
        effort: &effort,
        model: &model,
        tools: crate::claude_cli::Tools::ReadOnly,
        schema: Some(""),
        timeout: EXPLORE_TIMEOUT,
        cancel: None,
        record: Some((
            &ctx.root,
            crate::turns::TurnKind::Explore,
            crate::turns::Turn::claude(&model).graph(ctx.graph, Some(&node.id)),
        )),
    }
    .run(&ctx.settings, &cwd, &prompt)?;
    let text = match crate::claude_cli::reply_text(&out, "exploration") {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => return ctx.block(&node.id, AlertKind::Error, "Exploration en échec : réponse vide"),
        Err(e) => return ctx.block(&node.id, AlertKind::Error, &format!("Exploration en échec : {e}")),
    };
    ctx.set_output(&node.id, &text)?;
    ctx.set(&node.id, NodeState::Merged, None)
}

/// Rapports d'exploration des ancêtres du nœud, à joindre à la consigne de son agent.
pub(super) fn explorations(graph: &Graph, node: &GraphNode) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut stack: Vec<&str> = node.depends.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(n) = graph.nodes.iter().find(|n| n.id == id) {
            if n.kind == NodeKind::Explore
                && let Some(o) = &n.output
            {
                out.push((n.title.clone(), o.clone()));
            }
            stack.extend(n.depends.iter().map(String::as_str));
        }
    }
    out.reverse();
    out
}

/// Nœud shell : commande dans le worktree du run, résultat commité sur la branche d'intégration.
fn run_shell(ctx: &Ctx, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Running, None)?;
    ctx.clear_output(&node.id)?;
    let live = crate::tasks::live_log(&ctx.root, &format!("{}-{}", ctx.graph, node.id));
    crate::gates::live_phase(Some(&live), "shell");
    let (cwd, vars, _) = crate::integration::open_prepared(&ctx.root, &node.repo, &ctx.settings.tasks)?;
    let lock = crate::integration::run_lock(&ctx.root);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let command = vars.expand(node.command.as_deref().unwrap_or_default());
    let gate = Gate::new(&node.title, &command, "");
    let gate = Gate {
        timeout: SHELL_TIMEOUT.as_secs(),
        ..gate
    };
    let results = crate::gates::run_all(
        &cwd,
        &[gate],
        &crate::tasks::worktree_env(&ctx.root, &ctx.settings.tasks, &vars),
        &crate::process::Cancel::new(),
        Some(&live),
        |_| {},
    )?;
    let r = &results[0];
    if !r.passed {
        let tail: Vec<&str> = r.output.lines().rev().take(15).collect();
        let msg = format!(
            "La commande a échoué (code {}) :\n{}",
            r.code.map_or("?".into(), |c| c.to_string()),
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
        return ctx.block(&node.id, AlertKind::Error, &msg);
    }
    let lc = crate::git_cli::LOCAL_TIMEOUT;
    if !crate::git_cli::git(&cwd, &["status", "--porcelain"], lc)?
        .trim()
        .is_empty()
    {
        crate::git_cli::git(&cwd, &["add", "-A"], lc)?;
        let msg = format!("Commande : {}", node.title);
        crate::git_cli::git(&cwd, &["commit", "-q", "-m", &msg], lc)?;
    }
    ctx.set(&node.id, NodeState::Merged, None)
}

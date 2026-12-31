//! Fil d'un nœud : aiguillage selon sa nature, et nœuds sans agent (commande, vérification,
//! relecture, exploration, notification, action humaine, validation).

use super::agent::run_agent;
use super::*;
use crate::gates::Gate;
use crate::orchestrator::VerifyMode;
use crate::reviewer::{Finding, Review, Severity};
use crate::tasks::NO_TRACKING_RULE;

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
        // Jamais lancé : l'extinction est décidée hors du graphe (power.rs).
        NodeKind::Shutdown => Ok(()),
        NodeKind::Shell => run_shell(ctx, &node),
        NodeKind::Check | NodeKind::Test => run_check(ctx, &graph, &node),
        NodeKind::Review => run_review(ctx, &graph, &node),
        NodeKind::Security => run_security(ctx, &graph, &node),
        NodeKind::Explore => run_explore(ctx, &graph, &node),
        NodeKind::Agent => run_agent(ctx, &graph, &node),
    }
}

/// Jalon de vérification ou nœud de tests : commandes du nœud (sinon gates du projet) sur
/// l'état intégré, dans la file des vérifications. Graphe en vérification finale : un échec se
/// corrige tout seul (final_check.rs) avant d'attendre l'utilisateur.
fn run_check(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    // Inscrite avant tout lancement : une pause ou une annulation la voit, l'annule et attend
    // sa sortie (comme une vérification de tâche). Annulée pendant l'attente de la précédente
    // (même nœud), elle ne démarre pas.
    let key = crate::tasks::verify::node_gate_key(&ctx.root, ctx.graph, &node.id);
    let registration = crate::tasks::verify::Registration::with(&key, cancel_with_graph(ctx));
    // Lue après l'inscription : une pause qui l'a manquée à l'annulation a posé ce drapeau avant.
    if ctx.runner.cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Error::Cancelled);
    }
    let cancel = registration.cancel.clone();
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
    let project = commands.is_empty();
    let last = graph.config.verify == VerifyMode::Final;
    // Même arbre, mêmes gates, déjà réussies : rien à relancer.
    if last && project && gates.iter().any(|g| g.enabled) && crate::integration::is_verified(&ctx.root, &node.repo)? {
        ctx.set_output(
            &node.id,
            "L'état intégré a déjà passé toutes les vérifications activées : rien à relancer.",
        )?;
        return ctx.set(&node.id, NodeState::Merged, None);
    }
    let fixable = final_check::may_correct(graph, node, &ctx.settings.assistants.correction_rungs);
    let mut waited = false;
    let (results, unproven, on_base) = {
        let lock = crate::integration::run_lock(&ctx.root);
        let owner = crate::gates::Owner {
            task: None,
            graph: Some(ctx.graph),
            node: Some(node.id.clone()),
            what: None,
            key: Some(key),
        };
        let slots = ctx.settings.tasks.test_slots();
        let Some((_slot, run)) = crate::integration::slot_then_run(&lock, slots, &owner, &cancel, |holders| {
            crate::gates::live_mark(
                Some(&live),
                serde_json::json!({ "note": "waiting", "resource": holders }),
            );
            ctx.activity(&node.id, crate::gates::waiting_message(holders))
        }) else {
            return Err(Error::Cancelled);
        };
        let before = project
            .then(|| crate::integration::snapshot(&ctx.root, &node.repo))
            .transpose()?;
        let results = crate::tasks::baseline::run_gates(
            &ctx.root,
            &cwd,
            &gates,
            &vars,
            &ctx.settings.tasks,
            &cancel,
            &base,
            Some(&live),
            |g| gate_progress(ctx, &node.id, NodeState::Verifying, g, &mut waited),
        )?;
        let passed = results.iter().all(|r| r.passed);
        let unproven = match &before {
            Some(before) if passed => before.prove(&ctx.db()?, &gates, &results)?,
            _ => None,
        };
        // La base se vérifie dans son propre worktree : le run est rendu.
        drop(run);
        let on_base = if fixable && !passed && !results.iter().any(|r| r.env_error) {
            ctx.activity(&node.id, "comparaison avec la base du run".to_string());
            final_check::failing_on_base(ctx, &cwd, &base, &gates, &results, &cancel)?
        } else {
            vec![]
        };
        (results, unproven, on_base)
    };
    // Gates sorties : l'annulation ne les attend plus.
    drop(registration);
    ctx.set_output(&node.id, &crate::gates::report(&node.title, &results))?;
    if results.iter().any(|r| r.env_error) {
        return ctx.block_env(&node.id, &results);
    }
    let what = if node.kind == NodeKind::Test {
        "Tests"
    } else {
        "Vérifications"
    };
    if results.iter().all(|r| r.passed) {
        return match unproven.filter(|_| last) {
            Some(why) => ctx.block(&node.id, AlertKind::Error, &format!("{what} sans valeur : {why}")),
            None => ctx.set(&node.id, NodeState::Merged, None),
        };
    }
    let failed = crate::gates::failed_summary(&results);
    if fixable {
        // Rien de neuf : une correction n'y peut rien.
        if results.iter().all(|r| r.passed || on_base.contains(&r.name)) {
            return ctx.block(
                &node.id,
                AlertKind::Error,
                &format!(
                    "{what} en échec sur l'état intégré, mais aussi sur la base du run : {failed}. Pas de \
                     correction automatique : corrigez la vérification ou la base, ou tolérez ses échecs déjà \
                     présents (`baseline = true` dans .ideuh/gates.toml)."
                ),
            );
        }
        if final_check::correct(ctx, &node.id, &results, &on_base)? {
            return Ok(());
        }
    }
    let mut message = format!("{what} en échec sur l'état intégré : {failed}");
    if last {
        message += &format!(
            " (après {} correction(s))",
            super::interact::past_corrections(graph, node)
        );
    }
    ctx.block(&node.id, AlertKind::Error, &message)
}

/// Progression d'une vérification sur la carte du nœud. Une attente de ressource devient aussi
/// son message, retiré quand la gate démarre.
pub(super) fn gate_progress(ctx: &Ctx, node: &str, state: NodeState, progress: &str, waited: &mut bool) {
    let waiting = crate::resources::is_waiting(progress);
    if waiting || crate::gates::is_queue_waiting(progress) {
        ctx.activity(node, progress.to_string());
    } else {
        ctx.activity(node, format!("gate : {progress}"));
    }
    if (waiting || *waited)
        && let Ok(db) = ctx.db()
    {
        // Seulement si le nœud est toujours dans cet état (pas annulé entre-temps).
        let _ = db.execute(
            "UPDATE graph_nodes SET message = ?1 WHERE graph_id = ?2 AND node_id = ?3 AND state = ?4",
            params![waiting.then_some(progress), ctx.graph, node, state],
        );
        ctx.changed();
    }
    *waited = waiting;
}

/// Annulation d'une commande du run : elle ne reste pas à attendre une ressource quand le
/// graphe est annulé.
fn cancel_with_graph(ctx: &Ctx) -> crate::process::Cancel {
    let runner = ctx.runner.clone();
    crate::process::Cancel::abandoning_when(move || runner.cancelled.load(std::sync::atomic::Ordering::SeqCst))
}

/// Relecture de tout le travail intégré (diff du run depuis sa base), en lecture seule.
fn run_review(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    ctx.set(&node.id, NodeState::Reviewing, None)?;
    ctx.clear_output(&node.id)?;
    ctx.clear_review(&node.id)?;
    crate::integration::open_or_create(&ctx.root, &node.repo)?;
    let run = crate::integration::run_info(&ctx.root, &node.repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    let (diff, truncated) = crate::reviewer::task_diff(Path::new(&run.worktree), &run.base_sha)?;
    let (overview, mut automatic) = node_overview(graph, &node.repo, &run_commits(&run));
    automatic.retain(|f| !graph.dismissed.iter().any(|d| d.title == f.title && d.file == f.file));
    if diff.trim().is_empty() {
        if automatic.is_empty() {
            ctx.set_output(&node.id, "Rien à relire : aucun changement intégré pour l'instant.")?;
            return ctx.set(&node.id, NodeState::Merged, None);
        }
        // Rien à montrer au modèle : seuls les points automatiques comptent.
        let review = Review {
            verdict: "changes".into(),
            summary: "Aucun changement intégré dans le run, alors que des nœuds agent sont marqués intégrés.".into(),
            findings: automatic,
        };
        return finish_review(ctx, node, review);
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
    consigne += &format!(
        "\n\n## Nœuds du graphe et leurs commits dans le run\nRecoupe le diff avec cette liste : ce qu'un nœud \
         prétend avoir fait doit se retrouver dans ses commits.\n{overview}"
    );
    let input = crate::reviewer::prompt_for(
        &run.branch,
        &node.title,
        &consigne,
        &diff,
        truncated,
        "",
        &crate::reviewer::project_rules(cwd),
    );
    let (model, effort) = review_tuning(ctx, graph, node);
    ctx.activity(&node.id, format!("relecture de {}", run.branch));
    let key = crate::tasks::verify::node_gate_key(&ctx.root, ctx.graph, &node.id);
    let turn = crate::turns::Turn::of_model(&model).graph(ctx.graph, Some(&node.id));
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
    // Les nœuds intégrés sans commit sont bloquants d'office, sans passer par le modèle.
    review.findings.splice(0..0, automatic);
    if !review.approved() {
        review.verdict = "changes".into();
    }
    finish_review(ctx, node, review)
}

/// Modèle et effort d'une relecture : ceux du nœud, sinon du premier palier quand le graphe
/// escalade (une relecture courante n'a pas besoin du modèle le plus cher), sinon des préférences.
fn review_tuning(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> (String, String) {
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
    (model, effort)
}

/// Relecture de sécurité du travail intégré (`/security-review`), dans un clone jetable du run.
/// Jamais réussie sans un rapport lu : un échec arrête le nœud.
fn run_security(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    ctx.wait_running()?;
    // Inscrite comme une vérification : pause et annulation du graphe l'arrêtent.
    let key = crate::tasks::verify::node_gate_key(&ctx.root, ctx.graph, &node.id);
    let registration = crate::tasks::verify::Registration::with(&key, cancel_with_graph(ctx));
    if ctx.runner.cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Error::Cancelled);
    }
    let cancel = registration.cancel.clone();
    ctx.set(&node.id, NodeState::Reviewing, None)?;
    ctx.clear_output(&node.id)?;
    ctx.clear_review(&node.id)?;
    let engine = node.executor_in(&graph.config);
    if engine != crate::assistants::AssistantId::CLAUDE {
        let message = format!(
            "La relecture de sécurité demande Claude Code : « {} » ne sait pas lancer /security-review. \
             Choisissez Claude Code comme assistant de ce nœud, ou ignorez-le.",
            engine.assistant().name()
        );
        return ctx.block(&node.id, AlertKind::Error, &message);
    }
    let binary = &ctx.settings.claude.binary;
    if let Err(e) = crate::assistants::claude::sessions::claude_program(binary) {
        let message = format!("La relecture de sécurité demande Claude Code : {e}");
        return ctx.block(&node.id, AlertKind::Error, &message);
    }
    crate::integration::open_or_create(&ctx.root, &node.repo)?;
    let run = crate::integration::run_info(&ctx.root, &node.repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    let worktree = Path::new(&run.worktree);
    let changed = crate::git_cli::git(
        worktree,
        &["diff", "--name-only", &run.base_sha, "HEAD"],
        crate::git_cli::LOCAL_TIMEOUT,
    )?;
    if changed.trim().is_empty() {
        ctx.set_output(&node.id, "Rien à relire : aucun changement intégré pour l'instant.")?;
        return ctx.set(&node.id, NodeState::Merged, None);
    }
    let mut system = format!("{}\n\n{NO_TRACKING_RULE}", crate::security::FORMAT);
    if !node.goal.trim().is_empty() {
        system += &format!("\n\nLook first at: {}", node.goal.trim());
    }
    if !graph.dismissed.is_empty() {
        system += "\n\nThe user dismissed these findings in a previous review, do not report them again:";
        for d in &graph.dismissed {
            system += &format!("\n- {} ({}): {}", d.title, d.file, d.reason);
        }
    }
    let (model, effort) = review_tuning(ctx, graph, node);
    ctx.activity(&node.id, format!("relecture de sécurité de {}", run.branch));
    let started = crate::turns::now_ms();
    let out = crate::security::clone_run(worktree, &run.branch, &run.base_sha).and_then(|clone| {
        if cancel.requested() {
            return Err(Error::Cancelled);
        }
        // Même sous-dossier du projet que dans le worktree du run.
        let sub = Path::new(&run.cwd).strip_prefix(worktree).unwrap_or(Path::new(""));
        let call = crate::security::Call {
            binary,
            model: &model,
            effort: &effort,
            system: &system,
            cancel: &cancel,
        };
        crate::security::run(&call, &clone.dir.join(sub))
    });
    let cancelled = cancel.requested() || matches!(&out, Err(e) if e.is_cancelled());
    drop(registration);
    let report = match &out {
        Ok(stdout) => crate::security::reply(stdout),
        Err(e) => Err(Error::msg(e.to_string())),
    };
    let turn = crate::turns::Turn {
        executor: engine.as_str().into(),
        model: Some(model.clone()).filter(|m| !m.trim().is_empty()),
        ..Default::default()
    }
    .graph(ctx.graph, Some(&node.id));
    let outcome = match &report {
        _ if cancelled => crate::turns::Outcome::Cancelled,
        Ok(_) => crate::turns::Outcome::Done,
        Err(_) => crate::turns::Outcome::Error,
    };
    let usage = out
        .as_deref()
        .map(crate::turns::Usage::from_reply_text)
        .unwrap_or_default();
    crate::turns::record(
        &ctx.root,
        crate::turns::TurnKind::Review,
        &turn,
        started,
        outcome,
        &usage,
    );
    if cancelled {
        return Err(Error::Cancelled);
    }
    let report = match report {
        Ok(report) => report,
        Err(e) => {
            let message = format!("Relecture de sécurité en échec : {e}");
            return ctx.block(&node.id, AlertKind::Error, &message);
        }
    };
    let mut review = crate::security::review(&report);
    // Un point écarté qui revient ne bloque plus ; il reste cité dans le résumé.
    let mut ignored = Vec::new();
    review.findings.retain(|f| {
        let dismissed = f.title != crate::security::UNREADABLE
            && graph.dismissed.iter().any(|d| d.title == f.title && d.file == f.file);
        if dismissed {
            let at = f.line.map_or(f.file.clone(), |l| format!("{}:{l}", f.file));
            ignored.push(format!("{} ({at})", f.title));
        }
        !dismissed
    });
    if !ignored.is_empty() {
        review.summary += &format!(" Déjà écarté(s), non repris : {}.", ignored.join(", "));
    }
    review.verdict = if review.approved() { "approve" } else { "changes" }.into();
    finish_review(ctx, node, review)
}

/// Commits de chaque tâche intégrée au run (`hash titre`), par identifiant de tâche : ce qui
/// sépare le sommet du run après la tâche précédente de celui laissé par elle.
fn run_commits(run: &crate::integration::RunInfo) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    let mut previous = run.base_sha.clone();
    // L'ordre des éléments du run n'est pas celui de l'intégration : on suit les commits de la branche.
    let order: Vec<String> = crate::git_cli::git(
        Path::new(&run.worktree),
        &["rev-list", "--reverse", &format!("{}..HEAD", run.base_sha)],
        crate::git_cli::LOCAL_TIMEOUT,
    )
    .unwrap_or_default()
    .lines()
    .map(|l| l.trim().to_string())
    .collect();
    let position = |sha: &str| order.iter().position(|h| h.starts_with(sha));
    let mut integrated: Vec<(usize, &crate::integration::RunItem)> = run
        .items
        .iter()
        .filter(|i| i.status == crate::integration::ItemStatus::Integrated)
        .filter_map(|i| Some((position(i.sha.as_deref().filter(|s| !s.is_empty())?)?, i)))
        .collect();
    integrated.sort_by_key(|(pos, _)| *pos);
    for (_, item) in integrated {
        let Some(sha) = &item.sha else {
            continue;
        };
        let range = format!("{previous}..{sha}");
        let log = crate::git_cli::git(
            Path::new(&run.worktree),
            &["log", "--format=%h %s", &range],
            crate::git_cli::LOCAL_TIMEOUT,
        )
        .unwrap_or_default();
        out.insert(
            item.task_id.clone(),
            log.lines()
                .map(str::to_string)
                .filter(|l| !l.trim().is_empty())
                .collect(),
        );
        previous = sha.clone();
    }
    out
}

/// Liste des nœuds du graphe avec leur état et leurs commits dans le run, et les points
/// bloquants automatiques : un nœud agent intégré qui n'a aucun commit dans le run.
pub(super) fn node_overview(
    graph: &Graph,
    repo: &str,
    commits: &HashMap<String, Vec<String>>,
) -> (String, Vec<Finding>) {
    let mut text = String::new();
    let mut findings = Vec::new();
    for n in &graph.nodes {
        text += &format!(
            "- {} [{}] : {}",
            n.title,
            format!("{:?}", n.kind).to_lowercase(),
            n.state.as_str()
        );
        // Graphe sur plusieurs dépôts : les commits des autres dépôts sont dans leur propre run.
        if n.kind.uses_repo() && n.repo != repo {
            text += &format!(" (dépôt « {} », relu avec son propre run)\n", n.repo);
            continue;
        }
        if n.kind == NodeKind::Agent {
            let list = n
                .task_id
                .as_ref()
                .and_then(|t| commits.get(t))
                .filter(|c| !c.is_empty());
            match list {
                Some(list) => {
                    text += "\n";
                    text += &list.iter().map(|c| format!("    - {c}")).collect::<Vec<_>>().join("\n");
                }
                None => {
                    text += " (aucun commit dans le run)";
                    if n.state == NodeState::Merged {
                        findings.push(Finding {
                            severity: Severity::Blocker,
                            file: "(graphe)".into(),
                            line: None,
                            title: format!("Nœud intégré sans commit : {}", n.title),
                            detail: format!(
                                "Le nœud agent « {} » est marqué intégré mais aucun commit du run ne lui correspond : \
                                 son travail n'est peut-être pas dans le run. Vérifiez qu'il y est ; sinon refaites le \
                                 nœud avec Repartir de zéro. S'il n'avait rien à changer, écartez ce point.",
                                n.title
                            ),
                        });
                    }
                }
            }
        }
        text += "\n";
    }
    (text, findings)
}

/// Enregistre la relecture du nœud et le termine, ou l'arrête sur ses points bloquants.
fn finish_review(ctx: &Ctx, node: &GraphNode, review: Review) -> Result<()> {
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
            .filter(|f| matches!(f.severity, Severity::Blocker | Severity::Major))
            .count();
        let what = if node.kind == NodeKind::Security {
            "Relecture de sécurité"
        } else {
            "Relecture"
        };
        ctx.block(
            &node.id,
            AlertKind::Action,
            &format!(
                "{what} : {n} point(s) bloquant(s) ou majeur(s). Cochez ceux à corriger (un nœud de \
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

{NO_TRACKING_RULE}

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
    let engine = node.executor_in(&graph.config);
    let call = crate::claude_cli::Oneshot {
        what: "exploration",
        engine,
        effort: &effort,
        model: &model,
        tools: crate::claude_cli::Tools::ReadOnly,
        schema: Some(""),
        timeout: EXPLORE_TIMEOUT,
        cancel: None,
        record: Some((
            &ctx.root,
            crate::turns::TurnKind::Explore,
            crate::turns::Turn::of_model(&model).graph(ctx.graph, Some(&node.id)),
        )),
    };
    let out = ctx
        .core
        .assistants
        .of(engine)
        .oneshot(&call, &ctx.settings, &cwd, &prompt)?;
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
    let command = vars.expand(node.command.as_deref().unwrap_or_default());
    let gate = Gate::new(&node.title, &command, "");
    let gate = Gate {
        timeout: SHELL_TIMEOUT.as_secs(),
        ..gate.bounded(ctx.settings.tasks.rust_builds)
    };
    // Inscrite comme une vérification : pause et annulation du graphe l'annulent et attendent
    // sa sortie réelle (voir `verification_keys`).
    let key = crate::tasks::verify::node_gate_key(&ctx.root, ctx.graph, &node.id);
    let registration = crate::tasks::verify::Registration::with(&key, cancel_with_graph(ctx));
    // Lue après l'inscription : une pause qui l'a manquée à l'annulation a posé ce drapeau avant.
    if ctx.runner.cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Error::Cancelled);
    }
    let cancel = registration.cancel.clone();
    let mut waited = false;
    // Ressources attendues avant le verrou du run : une gate qui les tient ailleurs (exclusive,
    // d'un autre graphe) ne bloque pas les fusions et les autres nœuds de ce run pendant qu'elle
    // tourne. Seule une gate qui les prend juste entre cette attente et `run_all` est encore
    // attendue sous le verrou.
    if !crate::gates::wait_resources(&gate, &cancel, |g| {
        gate_progress(ctx, &node.id, NodeState::Running, g, &mut waited)
    })? {
        return Err(Error::Cancelled);
    }
    let lock = crate::integration::run_lock(&ctx.root);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let results = {
        // Hors file des vérifications, mais son scope porte la clé du nœud.
        let _key = crate::gates::keyed(&key);
        crate::gates::run_all(
            &cwd,
            &[gate],
            &crate::tasks::worktree_env(&ctx.root, &ctx.settings.tasks, &vars),
            &cancel,
            Some(&live),
            |g| gate_progress(ctx, &node.id, NodeState::Running, g, &mut waited),
        )?
    };
    // Gate sortie : l'annulation ne l'attend plus.
    drop(registration);
    let r = &results[0];
    if !r.passed {
        let tail: Vec<&str> = r.output.lines().rev().take(15).collect();
        let what = match r.interruption() {
            Some(why) => format!("La commande a été interrompue : {why}"),
            None => format!(
                "La commande a échoué (code {})",
                r.code.map_or("?".into(), |c| c.to_string())
            ),
        };
        let msg = format!("{what} :\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
        return ctx.block(&node.id, AlertKind::Error, &msg);
    }
    let lc = crate::git_cli::LOCAL_TIMEOUT;
    if !crate::git_cli::git(&cwd, &["status", "--porcelain"], lc)?
        .trim()
        .is_empty()
    {
        crate::git_cli::add_all(&cwd)?;
        let msg = format!("Commande : {}", node.title);
        crate::git_cli::git(&cwd, &["commit", "-q", "-m", &msg], lc)?;
    }
    ctx.set(&node.id, NodeState::Merged, None)
}

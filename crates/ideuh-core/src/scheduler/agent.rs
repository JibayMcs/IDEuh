//! Nœud agent : tâche parallèle, tours d'agent sans interface (Claude, Codex ou modèle local,
//! voir assistants/), gates, relecture, file d'intégration et réparations ; journal des tours.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::AtomicU32;

use super::executors;
use super::nodes::explorations;
use super::stall::{self, Stall};
use super::*;
use crate::assistants::{AssistantRegistry, Chat, ChatEntry, LogEntry, TurnEvent};
use crate::gates::Gate;
use crate::orchestrator::VerifyMode;
use crate::platform::Oom;
use crate::platform::Slash;
use crate::settings::ReviewMode;
use crate::tasks::{NewTask, TaskInfo, find, info, repo_paths};
use crate::turns::{Outcome, Turn, TurnKind, Usage};

const TURN_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Consigne complète de l'agent : objectif, critères, fichiers prévus, vérifications, et les
/// rapports d'exploration qui le précèdent. `vars` : variables du worktree remplacées dans les
/// commandes, une fois la tâche créée.
fn first_prompt(graph: &Graph, node: &GraphNode, vars: Option<&crate::tasks::WorktreeVars>) -> String {
    let mut p = node.goal.trim().to_string();
    for (title, report) in explorations(graph, node) {
        p += &format!("\n\n## Exploration préalable : {title}\n{report}");
    }
    if !node.acceptance.is_empty() {
        p += &format!("\n\nCritères d'acceptation :\n- {}", node.acceptance.join("\n- "));
    }
    if !node.paths.is_empty() {
        p += &format!("\n\nFichiers prévus : {}", node.paths.join(", "));
    }
    if !node.checks.is_empty() {
        let checks: Vec<String> = node
            .checks
            .iter()
            .map(|c| vars.map_or_else(|| c.clone(), |v| v.expand(c)))
            .collect();
        p += &match graph.config.verify {
            VerifyMode::Each => format!("\n\nVérifications propres à la tâche : {}", checks.join(" ; ")),
            VerifyMode::Final => format!(
                "\n\nCommandes à lancer et à faire passer avant de finir (IDEuh ne les lancera pas) :\n- {}",
                checks.join("\n- ")
            ),
        };
    }
    p
}

fn system_extra(graph: &Graph, cfg: &crate::settings::Tasks) -> String {
    brief_of(&graph.title, graph.config.verify, cfg.serial_tests)
}

/// Consigne système d'un agent, selon le mode de vérification du graphe.
fn brief_of(title: &str, verify: VerifyMode, serial_tests: bool) -> String {
    let checked = match verify {
        VerifyMode::Each => {
            "Les vérifications du projet sont lancées après ton tour ; en cas d'échec, tu recevras \
             leur rapport."
        }
        VerifyMode::Final => {
            "Concentre-toi sur le code. Avant de finir, vérifie que ce que tu as touché compile et \
             que tes tests propres passent, jusqu'à ce qu'ils passent. Ne lance jamais la suite \
             complète du projet : elle tourne une seule fois, à la fin du graphe. IDEuh ne relance \
             aucune vérification après ton tour ni à l'intégration."
        }
    };
    let mut extra = format!(
        "Cette tâche fait partie du graphe « {title} », exécuté par l'orchestrateur d'IDEuh sans \
         interface : personne ne répondra à tes questions pendant ton tour, avance seul. {checked} \
         Les fichiers verrouillés par d'autres tâches en cours te sont interdits en écriture. Ne \
         committe pas : IDEuh committe lui-même ton travail avant de l'intégrer."
    );
    if serial_tests && verify == VerifyMode::Final {
        extra += " D'autres agents travaillent en même temps sur cette machine : limite-toi à la \
                   compilation et à tes tests ciblés, sans suite complète.";
    } else if serial_tests {
        extra += " D'autres agents travaillent en même temps sur cette machine : ne lance pas \
                   toi-même de suite de tests (dotnet test, cargo test, npm test, pytest, tests \
                   d'intégration ou end-to-end…). IDEuh lance les tests un par un, après ton \
                   tour et dans les nœuds de test du graphe. Compiler, ou lancer un seul test \
                   ciblé et rapide, reste permis.";
    }
    extra
}

/// Modèle de la tâche d'un nœud, tel qu'il sera passé à l'agent au prochain tour (`--model`).
pub(super) fn sync_model(db: &Connection, task_id: &str, model: Option<&str>) -> Result<()> {
    db.execute("UPDATE tasks SET model = ?1 WHERE id = ?2", params![model, task_id])
        .map_err(sql)?;
    Ok(())
}

fn task_of(ctx: &Ctx, task_id: &str) -> Result<(crate::tasks::TaskRow, TaskInfo)> {
    let db = ctx.db()?;
    let row = find(&db, task_id)?;
    let (workdir, sub) = repo_paths(&ctx.root, &row.repo)?;
    let info = info(&db, &ctx.root, (&workdir, &sub), &row);
    Ok((row, info))
}

pub(super) fn run_agent(ctx: &Ctx, graph: &Graph, node: &GraphNode) -> Result<()> {
    // Palier de l'escalade : son modèle, et une réparation (réglable) avant de monter.
    let rung = node.rung_in(&graph.config, &ctx.settings.assistants);
    let model = rung
        .as_ref()
        .map(|(_, r)| r.model.trim().to_string())
        .filter(|m| !m.is_empty())
        .or_else(|| node.agent_model(&graph.config));
    let mut budget = ctx.settings.clone();
    if rung.is_some() {
        budget.tasks.max_attempts = ctx.settings.assistants.repairs_per_rung;
    }
    // Tâche du nœud : créée au premier lancement, depuis l'état intégré de ses dépendances.
    let task_id = match &node.task_id {
        Some(t) if task_of(ctx, t).is_ok_and(|(_, i)| i.exists) => {
            // Tâche reprise (retry, reprise, relais) : son modèle est celui du nœud à ce démarrage,
            // choisi peut-être sur un nœud arrêté, sans quoi l'agent garderait l'ancien.
            sync_model(&ctx.db()?, t, model.as_deref())?;
            t.clone()
        }
        _ => {
            let (branch, _) = crate::integration::open_or_create(&ctx.root, &node.repo)?;
            let created = crate::tasks::create(
                &ctx.root,
                NewTask {
                    title: node.title.clone(),
                    prompt: first_prompt(graph, node, None),
                    base: Some(branch),
                    model,
                    autonomy: graph.config.autonomy,
                    executor: Some(node.executor_in(&graph.config)),
                    repo: Some(node.repo.clone()),
                    paths: node.paths.clone(),
                },
            )?;
            ctx.db()?
                .execute(
                    "UPDATE graph_nodes SET task_id = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                    params![created.task.id, ctx.graph, node.id],
                )
                .map_err(sql)?;
            created.task.id
        }
    };

    let (row, task) = task_of(ctx, &task_id)?;
    // Worktree préparé (worktree.toml : copies, liens physiques, setup) avant tout tour.
    let vars = crate::tasks::task_vars(&ctx.root, &row, &task);
    let dir = crate::tasks::repo_dir(&ctx.root, &row.repo);
    // Checkout partiel : les chemins du nœud ont pu changer depuis la création du worktree.
    let absent = crate::tasks::sparse::include(
        Path::new(&task.worktree),
        &repo_paths(&ctx.root, &row.repo)?.1,
        &crate::tasks::setup::load(&dir)?.unwrap_or_default().sparse_exclude,
        &node.paths,
    )?;
    crate::tasks::ensure_prepared(
        &dir,
        Path::new(&task.worktree),
        Path::new(&task.cwd),
        &vars,
        &ctx.settings.tasks,
    )
    .map_err(|e| Error::msg(format!("Environnement : {e}")))?;
    // Autonomie du graphe, éventuellement changée depuis la création de la tâche.
    if row.autonomy != graph.config.autonomy {
        ctx.db()?
            .execute(
                "UPDATE tasks SET autonomy = ?1 WHERE id = ?2",
                params![graph.config.autonomy.as_str(), task_id],
            )
            .map_err(sql)?;
    }
    // Consigne de l'utilisateur (nœud arrêté) : consommée maintenant.
    let instruction = node.instruction.clone().filter(|i| !i.trim().is_empty());
    if instruction.is_some() {
        ctx.db()?
            .execute(
                "UPDATE graph_nodes SET instruction = NULL WHERE graph_id = ?1 AND node_id = ?2",
                params![ctx.graph, node.id],
            )
            .map_err(sql)?;
    }
    // Reprise sans tour d'agent (graphe relancé, IDEuh rouvert) : une vérification réussie du
    // travail inchangé vaut toujours, les gates (parfois longues) ne repartent pas.
    let mut reuse = false;
    if !task.started {
        // Hors autonomie auto (ou sous Windows), la lecture seule n'est pas garantie : le nœud le signale.
        let read_only = !crate::orchestrator::read_only_of(&ctx.root, graph, &node.id)?.is_empty();
        let warning = read_only
            .then(|| crate::orchestrator::read_only_warning(graph.config.autonomy))
            .flatten();
        ctx.set(&node.id, NodeState::Running, warning)?;
        let mut prompt = first_prompt(graph, node, Some(&vars));
        if !absent.is_empty() {
            prompt += &format!(
                "\n\n## Checkout partiel\nDossiers versionnés non extraits dans ce worktree : {}. \
                 Ils ne sont pas supprimés. S'il te les faut : `git sparse-checkout add /<chemin \
                 depuis la racine du dépôt>/`.",
                absent.join(", ")
            );
        }
        if let Some(i) = &instruction {
            prompt += &format!("\n\n## Consigne de l'utilisateur\n{}", i.trim());
        }
        agent_turn(ctx, &node.id, &task_id, &prompt, TurnKind::Agent)?;
    } else if let (Some(i), Some((_, r))) = (&instruction, rung.as_ref().filter(|_| node.climb.is_some())) {
        // Relais de l'escalade : l'agent reprend la session avec le rapport, sur un modèle plus fort.
        let label = super::escalate::rung_label(r);
        ctx.set(&node.id, NodeState::Running, Some(&format!("Montée : {label}")))?;
        agent_turn(
            ctx,
            &node.id,
            &task_id,
            &super::escalate::climb_prompt(&label, i.trim()),
            TurnKind::Repair,
        )?;
    } else if let Some(i) = &instruction {
        // L'agent reprend sa session avec la consigne, puis vérifications et intégration.
        ctx.set(&node.id, NodeState::Running, Some("Consigne de l'utilisateur"))?;
        let prompt = format!(
            "Consigne de l'utilisateur (ton travail s'était arrêté) :\n{}\n\nApplique-la dans ce \
             worktree, puis termine le travail demandé.",
            i.trim()
        );
        agent_turn(ctx, &node.id, &task_id, &prompt, TurnKind::Agent)?;
    } else if crate::turns::last_agent_interrupted(&ctx.db()?, ctx.graph, &node.id)? {
        // Tour coupé par la fermeture d'IDEuh : l'agent reprend sa session et termine.
        ctx.set(&node.id, NodeState::Running, Some("Reprise du tour interrompu"))?;
        agent_turn(ctx, &node.id, &task_id, RESUME_PROMPT, TurnKind::Agent)?;
    } else {
        reuse = true;
    }
    let checks: Vec<Gate> = node
        .checks
        .iter()
        .enumerate()
        .map(|(i, c)| Gate::new(&format!("{} : vérification {}", node.id, i + 1), c, ""))
        .collect();
    let review = ctx.settings.tasks.review;

    // Déjà dans la file d'intégration (IDEuh fermé pendant l'attente), ou déjà intégrée : ni
    // vérification ni relecture à refaire.
    let mut in_queue = false;
    {
        use crate::integration::ItemStatus;
        match crate::integration::item_status(&ctx.root, &task_id)? {
            Some(ItemStatus::Integrated) => return ctx.set(&node.id, NodeState::Merged, None),
            Some(ItemStatus::Queued | ItemStatus::Merging | ItemStatus::Verifying) => in_queue = true,
            _ => {}
        }
    }

    let mut stall = Stall::default();
    let owner = crate::gates::Owner {
        task: Some(task_id.clone()),
        graph: Some(ctx.graph),
        node: Some(node.id.clone()),
        what: None,
        key: None,
    };
    let live = crate::tasks::live_log(&ctx.root, &format!("task-{task_id}"));
    // Reprise d'un nœud déjà en file : il n'occupe pas de place d'agent.
    if in_queue {
        ctx.set(&node.id, NodeState::Queued, None)?;
    }
    loop {
        // Gates (et vérifications propres au nœud) dans le worktree de la tâche. En vérification
        // finale, l'agent les a lancées lui-même.
        if !in_queue && graph.config.verify == VerifyMode::Each {
            ctx.set(&node.id, NodeState::Verifying, None)?;
            let opts = crate::tasks::VerifyOptions {
                auto: std::mem::take(&mut reuse),
                repair: true,
            };
            let mut waited = false;
            let out =
                crate::tasks::verify_with(&ctx.root, &task_id, &opts, &budget.tasks, &checks, owner.clone(), |g| {
                    super::nodes::gate_progress(ctx, &node.id, NodeState::Verifying, g, &mut waited)
                })?;
            // Vérification reprise mais en échec : on la refait pour de bon (réparation comprise).
            if out.skipped && !out.passed {
                continue;
            }
            if !out.passed {
                if out.env_error {
                    return ctx.block_env(&node.id, &out.results);
                }
                match out.repair {
                    Some(message) => {
                        // Graphe en pause : la réparation attend la reprise (l'état le montre).
                        if ctx.paused() {
                            ctx.activity(&node.id, "en pause : la réparation attend la reprise".into());
                        }
                        ctx.wait_running()?;
                        crate::gates::live_phase(Some(&live), "repair");
                        if repair_tracked(ctx, &node.id, &task_id, &message, &mut stall)? {
                            return Ok(());
                        }
                        continue;
                    }
                    None => {
                        let failed: Vec<&str> = out
                            .results
                            .iter()
                            .filter(|r| !r.passed)
                            .map(|r| r.name.as_str())
                            .collect();
                        // Les mêmes gates échouent-elles sur la base du run ? Alors ce n'est pas l'agent.
                        ctx.activity(&node.id, "gates en échec relancées sur la base du run".into());
                        if crate::tasks::also_failing_on_base(
                            &ctx.root,
                            &task_id,
                            &out.results,
                            &checks,
                            owner.clone(),
                            &budget.tasks,
                        ) {
                            return ctx.block(
                                &node.id,
                                AlertKind::Error,
                                &format!(
                                    "Pas d'escalade : {} déjà en échec sur la base du run (environnement ou test instable)",
                                    failed.join(", ")
                                ),
                            );
                        }
                        let msg = format!("Vérifications toujours en échec : {}", failed.join(", "));
                        let report = crate::gates::report(&node.title, &out.results);
                        if super::escalate::escalate(ctx, &node.id, &msg, &report)? {
                            return Ok(());
                        }
                        return ctx.block(&node.id, AlertKind::Error, &msg);
                    }
                }
            }
        }

        if !std::mem::take(&mut in_queue) {
            // Relecture.
            if matches!(review, ReviewMode::Advisory | ReviewMode::Blocking) {
                // La relecture est un tour d'agent : elle reprend sa place, que les vérifications
                // venaient de rendre (`holds_slot` ne la compte pas en `Verifying`).
                ctx.take_slot(&node.id, NodeState::Reviewing, None)?;
                crate::gates::live_phase(Some(&live), "review");
                let opts = crate::reviewer::ReviewOptions {
                    auto: true,
                    repair: review == ReviewMode::Blocking,
                };
                let rv = crate::reviewer::review(&ctx.root, &task_id, &opts, &budget)?;
                if review == ReviewMode::Blocking && !rv.approved {
                    match rv.repair {
                        Some(message) => {
                            crate::gates::live_phase(Some(&live), "repair");
                            if repair_tracked(ctx, &node.id, &task_id, &message, &mut stall)? {
                                return Ok(());
                            }
                            continue;
                        }
                        None => {
                            let msg = "Relecture : points bloquants non résolus";
                            let report = rv
                                .review
                                .as_ref()
                                .map(|r| crate::reviewer::report_text(&node.title, r))
                                .unwrap_or_else(|| msg.to_string());
                            if super::escalate::escalate(ctx, &node.id, msg, &report)? {
                                return Ok(());
                            }
                            return ctx.block(&node.id, AlertKind::Error, msg);
                        }
                    }
                }
            }

            // File d'intégration.
            ctx.set(&node.id, NodeState::Queued, None)?;
            crate::gates::live_phase(Some(&live), "queue");
            crate::integration::enqueue(&ctx.root, &task_id)?;
        }
        crate::integration::spawn_worker(ctx.core.clone(), ctx.root.clone(), ctx.settings.clone());
        let outcome = loop {
            if ctx.runner.cancelled.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            use crate::integration::ItemStatus;
            match crate::integration::item_status(&ctx.root, &task_id)? {
                Some(ItemStatus::Integrated) => break None,
                Some(ItemStatus::Merging | ItemStatus::Verifying) => {
                    let state: NodeState = ctx
                        .db()?
                        .query_row(
                            "SELECT state FROM graph_nodes WHERE graph_id = ?1 AND node_id = ?2",
                            params![ctx.graph, node.id],
                            |r| r.get(0),
                        )
                        .map_err(sql)?;
                    if state != NodeState::Integrating {
                        ctx.set(&node.id, NodeState::Integrating, None)?;
                    }
                }
                Some(ItemStatus::Queued) => {}
                Some(_) => break Some(crate::integration::item_message(&ctx.root, &task_id)?),
                None => return ctx.block(&node.id, AlertKind::Error, "Tâche absente de la file d'intégration"),
            }
            std::thread::sleep(TICK);
        };
        match outcome {
            None => return ctx.set(&node.id, NodeState::Merged, None),
            Some(message) => {
                // Conflit ou échec sur l'état intégré : l'agent intègre le run et corrige.
                let (row, _) = task_of(ctx, &task_id)?;
                match crate::tasks::next_attempt(&row, budget.tasks.max_attempts) {
                    Some(_) => {
                        crate::tasks::set_attempts(&ctx.db()?, &task_id, row.attempts + 1, false)?;
                        if repair_tracked(ctx, &node.id, &task_id, &message, &mut stall)? {
                            return Ok(());
                        }
                    }
                    None => {
                        let msg = "intégration en échec (conflit ou vérifications sur l'état intégré)";
                        if super::escalate::escalate(ctx, &node.id, msg, &message)? {
                            return Ok(());
                        }
                        return ctx.block(
                            &node.id,
                            AlertKind::Error,
                            "Intégration impossible après plusieurs tentatives (conflit ou vérifications)",
                        );
                    }
                }
            }
        }
    }
}

/// Tour de réparation : l'agent reprend sa session avec le rapport.
fn repair(ctx: &Ctx, node: &str, task_id: &str, message: &str) -> Result<String> {
    let (row, _) = task_of(ctx, task_id)?;
    ctx.db()?
        .execute(
            "UPDATE graph_nodes SET attempts = ?1 WHERE graph_id = ?2 AND node_id = ?3",
            params![row.attempts, ctx.graph, node],
        )
        .map_err(sql)?;
    ctx.take_slot(node, NodeState::Repairing, Some(message))?;
    agent_turn(ctx, node, task_id, message, TurnKind::Repair)
}

/// Réparation surveillée : si l'agent tourne en rond (worktree inchangé et même réponse sur
/// `loop_threshold` tours consécutifs), le nœud passe `blocked` en demandant une décision.
/// Renvoie `true` dans ce cas : il ne faut plus relancer ni escalader.
fn repair_tracked(ctx: &Ctx, node: &str, task_id: &str, message: &str, stall: &mut Stall) -> Result<bool> {
    let threshold = ctx.settings.tasks.loop_threshold;
    if threshold == 0 {
        repair(ctx, node, task_id, message)?;
        return Ok(false);
    }
    let (_, task) = task_of(ctx, task_id)?;
    let worktree = Path::new(&task.worktree);
    let before = match stall.before() {
        Some(fp) => fp,
        None => stall::fingerprint(worktree)?,
    };
    let reply = repair(ctx, node, task_id, message)?;
    let turns = stall.observe(Some(before), stall::fingerprint(worktree)?, &reply);
    if turns < threshold {
        return Ok(false);
    }
    ctx.block(node, AlertKind::Action, &stall::message(turns, stall.reply()))?;
    Ok(true)
}

/// Consigne de reprise d'un tour interrompu.
const RESUME_PROMPT: &str = "Ton tour précédent a été interrompu (IDEuh a été fermé pendant que tu \
travaillais). Vérifie l'état du worktree, puis termine le travail demandé.";

/// Échec passager du bac à sable, à reprendre (préfixe du message d'erreur du tour).
const SANDBOX_TRANSIENT: &str = "bac à sable (passager) : ";
/// Reprises automatiques d'un tour après un échec passager du bac à sable.
const SANDBOX_RETRIES: u32 = 2;
const SANDBOX_RETRY_PROMPT: &str = "Certaines de tes commandes ont échoué à cause d'un incident \
passager du bac à sable d'IDEuh (un fichier temporaire du dépôt, créé par un autre agent, a \
disparu pendant le lancement) : ce n'est pas lié à ton travail. Relance les commandes qui ont \
échoué, vérifie leur résultat, puis termine le travail demandé.";

/// Tour d'agent, repris dans sa session si le bac à sable a échoué de façon passagère
/// (fichier du dépôt partagé créé puis supprimé par un autre agent pendant le lancement).
fn agent_turn(ctx: &Ctx, node: &str, task_id: &str, prompt: &str, kind: TurnKind) -> Result<String> {
    let mut prompt = prompt.to_string();
    let mut tries = 0;
    loop {
        match agent_turn_once(ctx, node, task_id, &prompt, kind) {
            Err(e) if e.to_string().starts_with(SANDBOX_TRANSIENT) && tries < SANDBOX_RETRIES => {
                tries += 1;
                ctx.activity(
                    node,
                    format!("incident passager du bac à sable : reprise ({tries}/{SANDBOX_RETRIES})"),
                );
                prompt = SANDBOX_RETRY_PROMPT.to_string();
            }
            Err(e) if e.to_string().starts_with(SANDBOX_TRANSIENT) => {
                return Err(Error::msg(format!(
                    "Environnement : le bac à sable a échoué plusieurs fois de suite à cause de fichiers \
                     temporaires qui disparaissaient ({}). Relancez le nœud.",
                    &e.to_string()[SANDBOX_TRANSIENT.len()..]
                )));
            }
            other => return other,
        }
    }
}

/// Un bwrap qui échoue parce qu'un fichier à protéger a disparu entre l'inventaire et le
/// lancement (verrou Git, fichier temporaire d'un autre agent) : passager, contrairement à un
/// bac à sable inutilisable (espaces de noms bloqués…).
fn sandbox_transient(line: &str) -> bool {
    line.contains("Can't get type of source") || line.contains("No such file or directory")
}

/// Le tour a-t-il échoué faute de mémoire ? Un tour réussi malgré tout ne compte pas ; un seul
/// processus tué (l'agent a pu continuer) n'explique que l'absence de résultat.
fn out_of_memory(oom: Oom, result: &Option<(bool, String)>, exited_ok: bool) -> bool {
    match oom {
        Oom::No => false,
        Oom::Process => result.is_none(),
        Oom::Scope => !(exited_ok && matches!(result, Some((false, _)))),
    }
}

fn agent_turn_once(ctx: &Ctx, node: &str, task_id: &str, prompt: &str, kind: TurnKind) -> Result<String> {
    ctx.wait_running()?;
    let graph = ctx.graph()?;
    let (row, task) = task_of(ctx, task_id)?;
    let mut cmd = executors::command(
        ctx,
        &graph,
        node,
        &row,
        &task,
        prompt,
        &system_extra(&graph, &ctx.settings.tasks),
    )?;
    // Groupe propre (setsid) : il sera tué d'un coup. Le scope enveloppe la commande, et le groupe
    // s'applique à systemd-run comme à la commande.
    crate::platform::new_group(&mut cmd);
    let limit = crate::platform::AgentLimit::of(&ctx.settings.tasks);
    let crate::platform::AgentChild {
        mut child,
        scope,
        warning: limit_warning,
    } = crate::platform::spawn_agent(crate::platform::SYSTEMD_RUN, &mut cmd, &limit, &row.title, |c| {
        // Mêmes tubes que ceux posés par `Assistant::headless_command`.
        c.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
    })
    .map_err(|e| Error::msg(format!("{} : lancement impossible ({e})", row.executor)))?;
    let scope = scope.map(Arc::new);
    // Repli sans scope ni limite mémoire : signalé au premier tour du nœud seulement, pas à chaque tour.
    if let Some(warning) = limit_warning
        && ctx.runner.limit_warned.lock().unwrap().insert(node.to_string())
    {
        ctx.activity(node, warning);
    }
    // Verrous d'autres tâches que l'assistant n'applique pas : signalés une fois par nœud. Sur le
    // graphe, pas sur le nœud : ce n'est pas un changement d'état.
    if let Some(warning) = unenforced_locks(&graph, node, &*ctx.core.assistants.of(row.executor))
        && ctx.runner.locks_warned.lock().unwrap().insert(node.to_string())
    {
        if let Err(e) = ctx
            .db()
            .and_then(|db| log_event(&db, ctx.graph, None, "warning", &warning))
        {
            eprintln!("[ideuh] {warning} ({e})");
        }
        ctx.activity(node, warning);
    }
    let pid = child.id();
    ctx.runner.pids.lock().unwrap().insert(node.to_string(), pid);
    // Groupe de l'agent noté en base : après un plantage d'IDEuh, la reprise l'arrête.
    let db = ctx.db()?;
    db.execute(
        "UPDATE graph_nodes SET pid = ?1 WHERE graph_id = ?2 AND node_id = ?3",
        params![pid, ctx.graph, node],
    )
    .map_err(sql)?;
    let turn = Turn {
        executor: row.executor.as_str().to_string(),
        model: row.model.clone(),
        ..Default::default()
    }
    .graph(ctx.graph, Some(node))
    .task(task_id);
    let turn_id = crate::turns::begin(&db, kind, &turn)?;

    // Veille : annulation du graphe, délai dépassé, processus tués faute de mémoire.
    let done = Arc::new(AtomicBool::new(false));
    let killed = Arc::new(AtomicU32::new(0));
    {
        let (done, killed, runner, scope) = (done.clone(), killed.clone(), ctx.runner.clone(), scope.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            while !done.load(Ordering::SeqCst) {
                let timeout = start.elapsed() > TURN_TIMEOUT;
                if runner.cancelled.load(Ordering::SeqCst) || timeout {
                    killed.store(if timeout { 2 } else { 1 }, Ordering::SeqCst);
                    crate::platform::terminate(pid);
                    // Un processus détaché garderait la sortie de l'agent ouverte.
                    if let Some(scope) = &scope {
                        scope.stop(crate::platform::DEFAULT_KILL_GRACE);
                    }
                    return;
                }
                if let Some(scope) = &scope {
                    scope.watch(pid);
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }

    let mut stderr = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let log_dir = logs_dir(&ctx.root);
    let _ = std::fs::create_dir_all(&log_dir);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join(format!("graph-{}-{node}.jsonl", ctx.graph)))
        .ok();
    let mut reader = ctx.core.assistants.of(row.executor).reader();
    let mut media = crate::media::Collector::new(&ctx.root, ctx.graph, node, Path::new(&task.cwd));
    let mut result: Option<(bool, String)> = None;
    let mut usage = Usage::default();
    let mut sandbox_error: Option<String> = None;
    for line in BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(|l| l.ok())
    {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{}", reader.journal(&line));
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            let added = media.feed(&db, &v);
            if !added.is_empty() {
                ctx.media_added(node, &added);
            }
        }
        for event in reader.feed_line(&line) {
            match event {
                TurnEvent::Activity(text) => ctx.activity(node, text),
                TurnEvent::Session(id) => {
                    db.execute(
                        "UPDATE tasks SET executor_session = ?1 WHERE id = ?2",
                        params![id, task_id],
                    )
                    .map_err(sql)?;
                }
                TurnEvent::SandboxFailure(line) => {
                    sandbox_error.get_or_insert(line);
                }
                TurnEvent::Done { ok, text, usage: u } => {
                    result = Some((!ok, text));
                    usage = u;
                }
            }
        }
    }
    let status = child.wait()?;
    // Sortie en texte brut : la fin du tour vient du code de sortie.
    for event in reader.finish(status.success()) {
        if let TurnEvent::Done { ok, text, usage: u } = event {
            result = Some((!ok, text));
            usage = u;
        }
    }
    // Ce qui reste du groupe de l'agent (serveurs de build, processus lancés en arrière-plan)
    // ne survit pas à son tour.
    crate::platform::kill(pid);
    done.store(true, Ordering::SeqCst);
    // Verdict lu avant l'arrêt du scope, qui l'efface.
    let oom = scope.as_ref().map_or(Oom::No, |s| s.oom());
    if let Some(scope) = scope {
        scope.stop(crate::platform::DEFAULT_KILL_GRACE);
    }
    // Annulation ou fermeture d'IDEuh qui a tué l'agent avant que la veille ne le note : le
    // tour est interrompu, pas en erreur (sinon le nœud resterait bloqué à la reprise).
    if ctx.runner.cancelled.load(Ordering::SeqCst) {
        let _ = killed.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
    }
    ctx.runner.pids.lock().unwrap().remove(node);
    let _ = db.execute(
        "UPDATE graph_nodes SET pid = NULL WHERE graph_id = ?1 AND node_id = ?2",
        params![ctx.graph, node],
    );
    let taken = ctx.runner.taken.lock().unwrap().contains(node) || ctx.runner.stopped.lock().unwrap().contains(node);
    let outcome = match (killed.load(Ordering::SeqCst), &result) {
        // Pris en main : la session continue avec l'utilisateur, pas de reprise automatique.
        _ if taken => Outcome::Cancelled,
        (1, _) if ctx.runner.closing.load(Ordering::SeqCst) => Outcome::Interrupted,
        (1, _) => Outcome::Cancelled,
        (0, Some((false, _))) if status.success() => Outcome::Done,
        _ => Outcome::Error,
    };
    crate::turns::end(&db, turn_id, outcome, &usage)?;
    let stderr = err_reader.join().unwrap_or_default();
    match killed.load(Ordering::SeqCst) {
        1 => return Err(Error::Cancelled),
        2 => return Err(Error::msg("tour de l'agent trop long : arrêté")),
        _ => {}
    }
    if out_of_memory(oom, &result, status.success()) {
        return Err(Error::msg(format!("Agent {}", limit.killed_message())));
    }
    if let Some(line) = sandbox_error.as_deref().filter(|l| sandbox_transient(l)) {
        return Err(Error::msg(format!("{SANDBOX_TRANSIENT}{line}")));
    }
    if let Some(line) = sandbox_error {
        return Err(Error::msg(format!(
            "Environnement : le bac à sable de l'autonomie « auto » a empêché les commandes de \
             l'agent ({line}). Son travail n'a pas pu être vérifié par lui-même. Passez le graphe \
             en autonomie « bypass » (réglages du graphe), ou rendez bubblewrap \
             utilisable (Ubuntu : sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0), \
             puis relancez le nœud."
        )));
    }
    match result {
        Some((false, text)) if status.success() => Ok(text),
        Some((_, text)) => Err(Error::msg(format!(
            "agent : {}",
            text.chars().take(400).collect::<String>()
        ))),
        None => {
            let tail: Vec<&str> = stderr.trim().lines().rev().take(8).collect();
            Err(Error::msg(format!(
                "agent : arrêt inattendu ({status}) {}{}",
                reader.last_error().map(|e| format!("{e}\n")).unwrap_or_default(),
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )))
        }
    }
}

/// Journaux gardés au plus ce temps après leur dernière écriture.
const LOG_RETENTION: Duration = Duration::from_secs(30 * 24 * 3600);

pub(crate) fn logs_dir(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join("logs")
}

/// Graphe d'un journal `graph-<id>-<nœud>.jsonl`.
fn log_graph(name: &str) -> Option<i64> {
    name.strip_prefix("graph-")?.split('-').next()?.parse().ok()
}

/// Supprime les journaux des graphes supprimés, et ceux qui n'ont pas bougé depuis
/// `LOG_RETENTION` (sauf graphe en cours). Renvoie le nombre de fichiers supprimés.
pub fn cleanup_logs(root: &Path) -> Result<usize> {
    let Ok(entries) = std::fs::read_dir(logs_dir(root)) else {
        return Ok(0);
    };
    let db = open_db(root)?;
    let live: HashMap<i64, GraphStatus> = db
        .prepare("SELECT id, status FROM graphs WHERE status != 'deleted'")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(sql)?;
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name().slash();
        let Some(graph) = log_graph(&name) else { continue };
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() > LOG_RETENTION);
        let stale = match live.get(&graph) {
            None => true,
            Some(GraphStatus::Running) => false,
            Some(_) => old,
        };
        if stale && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    crate::media::cleanup(root, &live.keys().copied().collect::<Vec<_>>());
    Ok(removed)
}

/// Journal des tours d'agent d'un nœud (`.ideuh/logs/graph-<id>-<nœud>.jsonl`), résumé :
/// appels d'outils, messages, fins de tour. Les `limit` dernières étapes.
pub fn node_log(root: &Path, graph: i64, node: &str, limit: usize) -> Result<Vec<LogEntry>> {
    let path = logs_dir(root).join(format!("graph-{graph}-{node}.jsonl"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(vec![]);
    };
    let out: Vec<LogEntry> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .flat_map(|v| AssistantRegistry::shared().log_entries(&v))
        .collect();
    let skip = out.len().saturating_sub(limit);
    Ok(out.into_iter().skip(skip).collect())
}

/// Conversation d'un agent d'après son journal, lu par l'assistant qui en reconnaît les lignes
/// (`Assistant::read_chat`). Les `limit` derniers messages, à partir du rang `since` : l'interface
/// ne redemande que la fin du fil (nouveaux messages, résultats d'outils en attente).
pub fn node_chat(root: &Path, graph: i64, node: &str, limit: usize, since: usize) -> Result<Vec<ChatEntry>> {
    let path = logs_dir(root).join(format!("graph-{graph}-{node}.jsonl"));
    let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) else {
        return Ok(vec![]);
    };
    // Journal déjà lu : seules les lignes ajoutées depuis sont analysées (un journal d'agent
    // dépasse vite 20 Mo, et il est relu à chaque action de l'agent).
    let mut cache = CHATS.lock().unwrap();
    let mut log = cache.remove(&path).filter(|l| l.offset <= len).unwrap_or_default();
    if log.offset < len {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&path)?;
        f.seek(SeekFrom::Start(log.offset))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        // Dernière ligne peut-être encore en cours d'écriture : gardée pour la prochaine fois.
        let complete = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        log.feed(&String::from_utf8_lossy(&buf[..complete]));
        log.offset += complete as u64;
    }
    let out = log.chat.select(limit, since);
    if cache.len() >= CHATS_KEPT {
        cache.clear();
    }
    cache.insert(path, log);
    Ok(out)
}

/// Journaux de conversation gardés analysés (les nœuds regardés récemment).
const CHATS_KEPT: usize = 12;
static CHATS: std::sync::LazyLock<Mutex<HashMap<PathBuf, ChatLog>>> = std::sync::LazyLock::new(Default::default);

/// Conversation analysée jusqu'à `offset` octets du journal.
#[derive(Default)]
struct ChatLog {
    offset: u64,
    chat: Chat,
}

impl ChatLog {
    fn feed(&mut self, text: &str) {
        for v in text.lines().filter_map(|l| serde_json::from_str(l).ok()) {
            AssistantRegistry::shared().read_chat(&v, &mut self.chat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::{Lock, PlannedTask, Risk};

    #[test]
    fn the_brief_follows_the_verification_mode() {
        let (final_, each) = (
            brief_of("G", VerifyMode::Final, false),
            brief_of("G", VerifyMode::Each, false),
        );
        assert!(final_.contains("Concentre-toi sur le code"));
        assert!(final_.contains("Ne lance jamais la suite complète"));
        assert!(!final_.contains("sont lancées après ton tour"));
        assert!(each.contains("sont lancées après ton tour"));
        assert!(!each.contains("Ne lance jamais la suite complète"));
        assert!(brief_of("G", VerifyMode::Final, true).contains("sans suite complète"));
    }

    #[test]
    fn tells_transient_sandbox_failures() {
        assert!(sandbox_transient(
            "bwrap: Can't get type of source /p/.git/config.lock: No such file or directory"
        ));
        assert!(!sandbox_transient(
            "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted"
        ));
    }

    #[test]
    fn only_a_failed_turn_is_out_of_memory() {
        let (ok, failed) = (Some((false, "fini".to_string())), Some((true, "API".to_string())));
        assert!(out_of_memory(Oom::Scope, &None, false));
        assert!(out_of_memory(Oom::Scope, &ok, false));
        assert!(out_of_memory(Oom::Scope, &failed, true));
        assert!(!out_of_memory(Oom::Scope, &ok, true));
        assert!(out_of_memory(Oom::Process, &None, false));
        assert!(!out_of_memory(Oom::Process, &failed, false));
        assert!(!out_of_memory(Oom::No, &None, false));
    }

    #[test]
    fn chat_log_is_read_incrementally() {
        let root = std::env::temp_dir().join(format!("ideuh-chat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(logs_dir(&root)).unwrap();
        let path = logs_dir(&root).join("graph-1-n.jsonl");
        // Lignes sans format d'assistant ; celle qui n'est pas du JSON est ignorée.
        let line = |text: &str| serde_json::json!({ "type": crate::assistants::TEXT_LINE, "text": text }).to_string();
        let lines = [line("un"), "pas du json".into(), line("deux"), line("trois")];
        let read = |limit, since| -> Vec<(usize, String)> {
            let chat = node_chat(&root, 1, "n", limit, since).unwrap();
            chat.into_iter().map(|e| (e.seq, e.text)).collect()
        };
        let all = [(0, "un".to_string()), (1, "deux".to_string()), (2, "trois".to_string())];
        // Premier passage : la dernière ligne n'est pas finie (écriture en cours).
        std::fs::write(&path, format!("{}\n{}", lines[..3].join("\n"), &lines[3][..20])).unwrap();
        assert_eq!(read(100, 0), all[..2]);
        // Suite du journal : la ligne terminée est lue une seule fois, rangs inchangés.
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        assert_eq!(read(100, 0), all);
        assert_eq!(read(2, 0), all[1..]);
        assert_eq!(read(100, 2), all[2..]);
        // Journal recommencé (plus court) : relu depuis le début.
        std::fs::write(&path, format!("{}\n", lines[0])).unwrap();
        assert_eq!(read(100, 0), all[..1]);
        crate::test_util::remove_dir(root);
    }

    fn node(id: &str, locks: &[(&str, LockMode)]) -> GraphNode {
        GraphNode {
            task: PlannedTask {
                id: id.into(),
                title: id.into(),
                goal: String::new(),
                kind: NodeKind::Agent,
                repo: String::new(),
                climb: None,
                effort: None,
                tier: None,
                command: None,
                depends: vec![],
                paths: vec![],
                locks: locks
                    .iter()
                    .map(|(p, m)| Lock {
                        pattern: p.to_string(),
                        mode: *m,
                    })
                    .collect(),
                acceptance: vec![],
                checks: vec![],
                read_only_paths: vec![],
                power_off: Default::default(),
                risk: Risk::Low,
            },
            model: None,
            executor: None,
            state: NodeState::Ready,
            attempts: 0,
            message: None,
            task_id: None,
            output: None,
            x: None,
            y: None,
            review: None,
            instruction: None,
            pause_after: false,
            launched: false,
            since: None,
        }
    }

    #[test]
    fn collects_explorations_of_ancestors() {
        let mut ex = node("ex", &[]);
        ex.task.kind = NodeKind::Explore;
        ex.output = Some("rapport".into());
        let mut mid = node("mid", &[]);
        mid.task.depends = vec!["ex".into()];
        let mut leaf = node("leaf", &[]);
        leaf.task.depends = vec!["mid".into()];
        let graph = Graph {
            id: 1,
            title: String::new(),
            objective: String::new(),
            summary: String::new(),
            status: GraphStatus::Running,
            config: Default::default(),
            created_at: 0,
            message: None,
            dismissed: vec![],
            landings: vec![],
            nodes: vec![ex, mid, leaf.clone()],
        };
        assert_eq!(explorations(&graph, &leaf), [("ex".to_string(), "rapport".to_string())]);
        assert!(first_prompt(&graph, &leaf, None).contains("## Exploration préalable : ex\nrapport"));
    }

    #[test]
    fn cleans_logs_of_deleted_graphs() {
        let root = std::env::temp_dir().join(format!("ideuh-logs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(logs_dir(&root)).unwrap();
        let db = open_db(&root).unwrap();
        for status in ["paused", "deleted"] {
            db.execute(
                "INSERT INTO graphs (title, objective, summary, status, config, created_at) VALUES ('G', '', '', ?1, '{}', 0)",
                [status],
            )
            .unwrap();
        }
        for name in ["graph-1-t1.jsonl", "graph-2-t1.jsonl", "graph-9-t1.jsonl", "notes.txt"] {
            std::fs::write(logs_dir(&root).join(name), "{}").unwrap();
        }
        assert_eq!(cleanup_logs(&root).unwrap(), 2);
        let mut left: Vec<String> = std::fs::read_dir(logs_dir(&root))
            .unwrap()
            .map(|e| e.unwrap().file_name().slash())
            .collect();
        left.sort();
        assert_eq!(left, ["graph-1-t1.jsonl", "notes.txt"]);
        assert_eq!(log_graph("graph-12-a-b.jsonl"), Some(12));
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }
}

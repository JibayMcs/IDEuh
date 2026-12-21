//! Nœud agent : tâche parallèle, tours d'agent sans interface (Claude, Codex ou modèle local,
//! voir executors.rs), gates, relecture, file d'intégration et réparations ; journal des tours.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::AtomicU32;

use super::executors::{self, Event};
use super::nodes::explorations;
use super::stall::{self, Stall};
use super::*;
use crate::gates::Gate;
use crate::orchestrator::Executor;
use crate::platform::Slash;
use crate::settings::ReviewMode;
use crate::tasks::{NewTask, TaskInfo, find, info, repo_paths};
use crate::turns::{Outcome, Turn, TurnKind, Usage};

const TURN_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Consigne complète de l'agent : objectif, critères, fichiers prévus, vérifications, et les
/// rapports d'exploration qui le précèdent.
fn first_prompt(graph: &Graph, node: &GraphNode) -> String {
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
        p += &format!("\n\nVérifications propres à la tâche : {}", node.checks.join(" ; "));
    }
    p
}

fn system_extra(graph: &Graph, cfg: &crate::settings::Tasks) -> String {
    let mut extra = format!(
        "Cette tâche fait partie du graphe « {} », exécuté par l'orchestrateur d'IDEuh sans \
         interface : personne ne répondra à tes questions pendant ton tour, avance seul. Les \
         vérifications du projet sont lancées après ton tour ; en cas d'échec, tu recevras leur \
         rapport. Les fichiers verrouillés par d'autres tâches en cours te sont interdits en \
         écriture. Ne committe pas : IDEuh committe lui-même ton travail avant de l'intégrer.",
        graph.title
    );
    if cfg.serial_tests {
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
                    prompt: first_prompt(graph, node),
                    base: Some(branch),
                    model,
                    autonomy: graph.config.autonomy,
                    executor: Some(node.executor_in(&graph.config)),
                    repo: Some(node.repo.clone()),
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
    crate::tasks::ensure_prepared(
        &crate::tasks::repo_dir(&ctx.root, &row.repo),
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
    if !agent_started(&row, &task) {
        // Hors autonomie auto (ou sous Windows), la lecture seule n'est pas garantie : le nœud le signale.
        let read_only = !crate::orchestrator::read_only_of(&ctx.root, graph, &node.id)?.is_empty();
        let warning = read_only
            .then(|| crate::orchestrator::read_only_warning(graph.config.autonomy))
            .flatten();
        ctx.set(&node.id, NodeState::Running, warning)?;
        let mut prompt = first_prompt(graph, node);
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
    loop {
        if !std::mem::take(&mut in_queue) {
            // Gates (et vérifications propres au nœud) dans le worktree de la tâche.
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

            // Relecture.
            if matches!(review, ReviewMode::Advisory | ReviewMode::Blocking) {
                ctx.set(&node.id, NodeState::Reviewing, None)?;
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
        if let Some(app) = &ctx.app {
            crate::integration::spawn_worker(app.clone(), ctx.root.clone(), ctx.settings.clone());
        } else {
            // Sans interface (tests) : traitement direct.
            crate::integration::process(&ctx.root, &ctx.settings, &Default::default(), &|| {})?;
        }
        let outcome = loop {
            if ctx.runner.cancelled.load(Ordering::SeqCst) {
                return Err(Error::msg("annulé"));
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
    ctx.set(node, NodeState::Repairing, Some(message))?;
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

fn agent_turn_once(ctx: &Ctx, node: &str, task_id: &str, prompt: &str, kind: TurnKind) -> Result<String> {
    ctx.wait_running()?;
    let graph = ctx.graph()?;
    let (row, task) = task_of(ctx, task_id)?;
    let started = agent_started(&row, &task);
    let mut cmd = executors::command(
        ctx,
        &graph,
        node,
        &row,
        &task,
        prompt,
        started,
        &system_extra(&graph, &ctx.settings.tasks),
    )?;
    // Groupe propre (setsid) : il sera tué d'un coup. Le scope mémoire enveloppe la commande,
    // et le groupe s'applique à systemd-run comme à la commande.
    crate::platform::new_group(&mut cmd);
    let (mut child, limit_warning) = crate::platform::spawn_limited(&mut cmd, &ctx.settings.tasks.memory_max, |c| {
        // Mêmes tubes que ceux posés par `executors::command`.
        c.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
    })
    .map_err(|e| Error::msg(format!("{} : lancement impossible ({e})", row.executor)))?;
    // Repli sans limite mémoire : signalé au premier tour du nœud seulement, pas à chaque tour.
    if let Some(warning) = limit_warning
        && ctx.runner.limit_warned.lock().unwrap().insert(node.to_string())
    {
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

    // Veille : annulation du graphe ou délai dépassé.
    let done = Arc::new(AtomicBool::new(false));
    let killed = Arc::new(AtomicU32::new(0));
    {
        let (done, killed, runner) = (done.clone(), killed.clone(), ctx.runner.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            while !done.load(Ordering::SeqCst) {
                let timeout = start.elapsed() > TURN_TIMEOUT;
                if runner.cancelled.load(Ordering::SeqCst) || timeout {
                    killed.store(if timeout { 2 } else { 1 }, Ordering::SeqCst);
                    crate::platform::terminate(pid);
                    return;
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
    let mut parser = executors::Parser::default();
    let mut media = crate::media::Collector::new(&ctx.root, ctx.graph, node, Path::new(&task.cwd));
    let mut result: Option<(bool, String)> = None;
    let mut usage = Usage::default();
    let mut sandbox_error: Option<String> = None;
    for line in BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(|l| l.ok())
    {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if sandbox_error.is_none() {
            sandbox_error = sandbox_failure(&v);
        }
        let added = media.feed(&db, &v);
        if !added.is_empty() {
            ctx.media_added(node, &added);
        }
        for event in parser.feed(&v) {
            match event {
                Event::Activity(text) => ctx.activity(node, text),
                Event::Session(id) => {
                    db.execute(
                        "UPDATE tasks SET executor_session = ?1 WHERE id = ?2",
                        params![id, task_id],
                    )
                    .map_err(sql)?;
                }
                Event::Done { ok, text, usage: u } => {
                    result = Some((!ok, text));
                    usage = u;
                }
            }
        }
    }
    let status = child.wait()?;
    // Ce qui reste du groupe de l'agent (serveurs de build, processus lancés en arrière-plan)
    // ne survit pas à son tour.
    crate::platform::kill(pid);
    done.store(true, Ordering::SeqCst);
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
        1 => return Err(Error::msg("annulé")),
        2 => return Err(Error::msg("tour de l'agent trop long : arrêté")),
        _ => {}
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
                parser.last_error.map(|e| format!("{e}\n")).unwrap_or_default(),
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )))
        }
    }
}

/// Résultat d'outil de Claude montrant l'échec du bac à sable (`bwrap: …`) : sa première ligne.
fn sandbox_failure(v: &serde_json::Value) -> Option<String> {
    if v["type"] != "user" {
        return None;
    }
    let text_of = |c: &serde_json::Value| -> String {
        match c {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        }
    };
    v["message"]["content"].as_array()?.iter().find_map(|c| {
        if c["type"] != "tool_result" {
            return None;
        }
        let text = text_of(&c["content"]);
        text.lines()
            .find(|l| l.trim_start().starts_with("bwrap:"))
            .map(|l| l.trim().chars().take(160).collect())
    })
}

/// L'agent de la tâche a déjà une session à reprendre (Claude : un transcript ; autre
/// exécuteur : l'identifiant de son fil).
fn agent_started(row: &crate::tasks::TaskRow, task: &TaskInfo) -> bool {
    match row.executor {
        Executor::Claude => task.started,
        _ => row.executor_session.is_some(),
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

/// Une étape du journal d'un agent, pour le détail du nœud.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// `tool`, `text`, `result` ou `error`.
    pub kind: String,
    pub text: String,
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
        .flat_map(|v| executors::log_entries(&v))
        .collect();
    let skip = out.len().saturating_sub(limit);
    Ok(out.into_iter().skip(skip).collect())
}

/// Un message de la conversation d'un agent : ce qu'il dit, chaque outil appelé (paramètres
/// et résultat), fins de tour et erreurs.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatEntry {
    /// Rang dans toute la conversation : identifiant stable d'un rechargement à l'autre.
    pub seq: usize,
    /// `assistant`, `tool`, `result`, `error` ou `start` (nouveau tour).
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Paramètres de l'outil (JSON lisible).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// Résultat de l'outil.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// Coût du tour (équivalent API), affiché selon les réglages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

const CHAT_TEXT: usize = 8_000;

fn clip(text: &str) -> String {
    let mut out: String = text.chars().take(CHAT_TEXT).collect();
    if text.chars().count() > CHAT_TEXT {
        out.push_str("\n[… tronqué]");
    }
    out
}

/// Texte du résultat d'un outil (chaîne, ou liste de blocs de texte).
pub(crate) fn tool_output(content: &serde_json::Value) -> String {
    match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|i| i["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Conversation d'un agent d'après son journal (sortie `stream-json` de Claude ; pour Codex,
/// les étapes résumées). Les `limit` derniers messages, à partir du rang `since` : l'interface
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
    let out = log.select(limit, since);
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
    out: Vec<ChatEntry>,
    /// Appel d'outil → position de son message, pour y ranger le résultat.
    calls: HashMap<String, usize>,
}

impl ChatLog {
    fn feed(&mut self, text: &str) {
        let entry = |kind: &str, text: String| ChatEntry {
            seq: 0,
            kind: kind.into(),
            text,
            tool: None,
            input: None,
            output: None,
            failed: false,
            cost_usd: None,
        };
        let out = &mut self.out;
        let calls = &mut self.calls;
        for v in text
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        {
            let start = out.len();
            {
                match (v["type"].as_str().unwrap_or(""), v["subtype"].as_str()) {
                    ("system", Some("init")) => out.push(entry(
                        "start",
                        v["model"].as_str().map(str::to_string).unwrap_or_default(),
                    )),
                    ("assistant", _) => {
                        for item in v["message"]["content"].as_array().into_iter().flatten() {
                            match item["type"].as_str() {
                                Some("text") => {
                                    let t = item["text"].as_str().unwrap_or("").trim();
                                    if !t.is_empty() {
                                        out.push(entry("assistant", clip(t)));
                                    }
                                }
                                Some("tool_use") => {
                                    if let Some(id) = item["id"].as_str() {
                                        calls.insert(id.to_string(), out.len());
                                    }
                                    out.push(ChatEntry {
                                        tool: item["name"].as_str().map(str::to_string),
                                        input: serde_json::to_string_pretty(&item["input"]).ok().map(|s| clip(&s)),
                                        ..entry("tool", executors::describe_tool(item).unwrap_or_default())
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    ("user", _) => {
                        for item in v["message"]["content"].as_array().into_iter().flatten() {
                            if item["type"] != "tool_result" {
                                continue;
                            }
                            let at = item["tool_use_id"].as_str().and_then(|id| calls.get(id)).copied();
                            if let Some(e) = at.and_then(|i| out.get_mut(i)) {
                                e.output = Some(clip(tool_output(&item["content"]).trim()));
                                e.failed = item["is_error"].as_bool() == Some(true);
                            }
                        }
                    }
                    ("result", _) => {
                        let failed = v["is_error"].as_bool() == Some(true);
                        let mut text = v["result"].as_str().map(clip).unwrap_or_default();
                        // Le message final répète d'ordinaire la dernière réponse : pas deux fois.
                        if out
                            .iter()
                            .rev()
                            .find(|e| e.kind == "assistant")
                            .is_some_and(|e| e.text == text.trim())
                        {
                            text.clear();
                        }
                        let mut e = entry(if failed { "error" } else { "result" }, text);
                        e.output = Some(format!("{} échange(s)", v["num_turns"].as_u64().unwrap_or(0)));
                        e.cost_usd = v["total_cost_usd"].as_f64();
                        e.failed = failed;
                        out.push(e);
                    }
                    // Codex : étapes résumées.
                    _ => out.extend(executors::log_entries(&v).into_iter().map(|l| {
                        let kind = match l.kind.as_str() {
                            "text" => "assistant",
                            k => k,
                        };
                        entry(kind, l.text)
                    })),
                }
            }
            for (i, e) in out.iter_mut().enumerate().skip(start) {
                e.seq = i;
            }
        }
    }

    /// Les `limit` derniers messages, à partir du rang `since`.
    fn select(&self, limit: usize, since: usize) -> Vec<ChatEntry> {
        let skip = self.out.len().saturating_sub(limit).max(since);
        self.out[skip.min(self.out.len())..].to_vec()
    }
}

#[cfg(test)]
fn chat_entries(text: &str, limit: usize, since: usize) -> Vec<ChatEntry> {
    let mut log = ChatLog::default();
    log.feed(text);
    log.select(limit, since)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::{Lock, PlannedTask, Risk};

    #[test]
    fn spots_sandbox_failures() {
        let result = |content: serde_json::Value| {
            serde_json::json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": content }
            ] } })
        };
        assert_eq!(
            sandbox_failure(&result(serde_json::json!(
                "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted"
            )))
            .as_deref(),
            Some("bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted")
        );
        assert!(sandbox_failure(&result(serde_json::json!([{ "type": "text", "text": "Exit code 1\nbwrap: setting up uid map: Permission denied" }]))).is_some());
        assert!(sandbox_failure(&result(serde_json::json!("FAILED tests/unit"))).is_none());
        assert!(sandbox_transient(
            "bwrap: Can't get type of source /p/.git/config.lock: No such file or directory"
        ));
        assert!(!sandbox_transient(
            "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted"
        ));
    }

    #[test]
    fn chat_log_is_read_incrementally() {
        let root = std::env::temp_dir().join(format!("ideuh-chat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(logs_dir(&root)).unwrap();
        let path = logs_dir(&root).join("graph-1-n.jsonl");
        let lines = [
            r#"{"type":"system","subtype":"init","model":"opus"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}"#,
        ];
        // Premier passage : la dernière ligne n'est pas finie (écriture en cours).
        std::fs::write(&path, format!("{}\n{}\n{}", lines[0], lines[1], &lines[2][..20])).unwrap();
        let first = node_chat(&root, 1, "n", 100, 0).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].output, None);
        // Suite du journal : le résultat de l'outil rejoint son appel, rangs inchangés.
        std::fs::write(&path, format!("{}\n{}\n{}\n", lines[0], lines[1], lines[2])).unwrap();
        let next = node_chat(&root, 1, "n", 100, 0).unwrap();
        assert_eq!(next, chat_entries(&lines.join("\n"), 100, 0));
        assert_eq!((next[1].seq, next[1].output.as_deref()), (1, Some("a.txt")));
        // Journal recommencé (plus court) : relu depuis le début.
        std::fs::write(&path, format!("{}\n", lines[0])).unwrap();
        assert_eq!(node_chat(&root, 1, "n", 100, 0).unwrap().len(), 1);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn chat_pairs_tools_with_results() {
        let log = [
            r#"{"type":"system","subtype":"init","model":"claude-haiku"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"Je regarde."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt\nb.txt"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/x/c.rs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":[{"type":"text","text":"introuvable"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Bilan."}]}}"#,
            r#"{"type":"result","is_error":false,"result":"Bilan.","num_turns":3,"total_cost_usd":0.05}"#,
            "pas du json",
        ]
        .join("\n");
        let chat = chat_entries(&log, 100, 0);
        let kinds: Vec<&str> = chat.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["start", "assistant", "tool", "tool", "assistant", "result"]);
        assert_eq!(chat[0].text, "claude-haiku");
        assert_eq!(chat[2].tool.as_deref(), Some("Bash"));
        assert!(chat[2].input.as_deref().unwrap().contains("\"ls\""));
        assert_eq!(chat[2].output.as_deref(), Some("a.txt\nb.txt"));
        assert!(!chat[2].failed);
        assert_eq!((chat[3].output.as_deref(), chat[3].failed), (Some("introuvable"), true));
        assert_eq!(chat[5].text, "", "réponse finale déjà affichée");
        assert_eq!(chat[5].output.as_deref(), Some("3 échange(s)"));
        assert_eq!(chat[5].cost_usd, Some(0.05));
        assert_eq!(chat_entries(&log, 2, 0).len(), 2);
        // Fin du fil seulement : rangs conservés.
        let tail = chat_entries(&log, 100, 1);
        assert_eq!(tail.first().map(|e| e.seq), Some(1));
        assert_eq!(tail.len(), chat.len() - 1);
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
        assert!(first_prompt(&graph, &leaf).contains("## Exploration préalable : ex\nrapport"));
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

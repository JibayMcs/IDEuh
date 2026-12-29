use super::recover::{plan, read_state};
use super::*;
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::tasks::{open_db, worktrees_dir};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ideuh-disk-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonical().unwrap()
}

fn write(path: &Path, size: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![7u8; size]).unwrap();
}

/// Dépôt avec un commit, `.ideuh/` ignoré.
fn repository(name: &str) -> PathBuf {
    let root = temp(name);
    let g = |args: &[&str]| git(&root, args, LOCAL_TIMEOUT).unwrap();
    g(&["init", "-q", "-b", "main"]);
    g(&["config", "user.email", "t@t"]);
    g(&["config", "user.name", "T"]);
    g(&["config", "commit.gpgsign", "false"]);
    std::fs::write(root.join(".gitignore"), "target/\nbig\n").unwrap();
    g(&["add", "-A"]);
    g(&["commit", "-q", "-m", "base"]);
    open_db(&root).unwrap();
    root
}

fn add_worktree(root: &Path, name: &str, branch: &str) -> PathBuf {
    let dir = worktrees_dir(root).join(name);
    std::fs::create_dir_all(worktrees_dir(root)).unwrap();
    git(
        root,
        &["worktree", "add", "-q", "-b", branch, &dir.slash()],
        LOCAL_TIMEOUT,
    )
    .unwrap();
    dir
}

/// Tâche intégrée au run ouvert n° 1.
fn integrated_task(root: &Path, id: &str) -> PathBuf {
    let dir = add_worktree(root, id, &format!("agent/{id}"));
    git(root, &["branch", "-f", "ideuh/run-1", "main"], LOCAL_TIMEOUT).unwrap();
    let db = open_db(root).unwrap();
    db.execute_batch(&format!(
        "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
             VALUES ('{id}', '{id}', '{id}', '', '', 'auto', '', 0);
         INSERT OR IGNORE INTO runs (id, number, branch, target, base_sha, status, created_at)
             VALUES (1, 1, 'ideuh/run-1', 'main', '', 'open', 0);
         INSERT INTO run_items (run_id, task_id, position, status, updated_at)
             VALUES (1, '{id}', 0, 'integrated', 0);"
    ))
    .unwrap();
    dir
}

/// Nœud du graphe n° 1 (en cours) portant la tâche `task`.
fn node(root: &Path, task: &str, state: &str) {
    open_db(root)
        .unwrap()
        .execute_batch(&format!(
            "INSERT OR IGNORE INTO graphs (id, title, objective, summary, status, config, created_at)
                 VALUES (1, 'G', '', '', 'running', '{{}}', 0);
             INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
                 VALUES (1, '{task}', 0, '{{}}', '{state}', '{task}');"
        ))
        .unwrap();
}

fn later() -> SystemTime {
    SystemTime::now() + Duration::from_secs(30 * 24 * 3600)
}

fn planned(root: &Path, now: SystemTime) -> Vec<(RecoverKind, String)> {
    plan(root, &read_state(root).unwrap(), now)
        .into_iter()
        .map(|r| (r.kind, r.label))
        .collect()
}

// Sous Windows, les liens physiques ne sont pas identifiés.
#[cfg(unix)]
#[test]
fn hard_links_are_counted_once_and_ideuh_is_broken_down() {
    let root = temp("links");
    let size = 1 << 20;
    write(&root.join("node_modules/a"), size);
    let wt = root.join(".ideuh/worktrees/t1");
    std::fs::create_dir_all(wt.join("node_modules")).unwrap();
    std::fs::hard_link(root.join("node_modules/a"), wt.join("node_modules/a")).unwrap();
    write(&wt.join("target/CACHEDIR.TAG"), 10);
    write(&wt.join("target/debug/bin"), size);
    write(&wt.join("src"), size);
    write(&root.join(".ideuh/worktrees/_run-1/f"), size);
    write(&root.join(".ideuh/worktrees/.target/debug/f"), size);
    write(&root.join(".ideuh/media/m.png"), size);
    write(&root.join(".ideuh/logs/a.log"), size);
    write(&root.join(".ideuh/conversations/index.json"), size);

    let report = measure(&root, true);
    let mib = |bytes: u64| (bytes + (1 << 19)) >> 20;
    let ideuh = &report.ideuh;
    assert_eq!(mib(report.total), 8, "le lien physique ne compte qu'une fois");
    assert_eq!(mib(ideuh.total), 7);
    assert_eq!(ideuh.dependencies, 0);
    assert_eq!((mib(ideuh.task_worktrees), mib(ideuh.integration_worktrees)), (1, 1));
    assert_eq!((mib(ideuh.targets), mib(ideuh.media)), (2, 1));
    assert_eq!((mib(ideuh.reports), mib(ideuh.conversations)), (1, 1));
    // Sans base, rien n'est créé par la mesure.
    assert!(!root.join(".ideuh/ideuh.db").exists());
    // Cache : même résultat tant qu'on ne demande pas de rafraîchir.
    assert!(Arc::ptr_eq(&report, &measure(&root, false)));
    assert!(!Arc::ptr_eq(&report, &measure(&root, true)));
    // Supprimer le worktree ne libère pas le fichier que le projet garde.
    let freed = walk::Freed::default().of(&wt);
    assert_eq!(mib(freed), 2);
    crate::test_util::remove_dir(root);
}

#[cfg(unix)]
#[test]
fn categories_split_the_whole_project() {
    // Le disque compte des blocs alloués : des tailles multiples de 64 Kio.
    const UNIT: usize = 64 * 1024;
    let root = temp("categories");
    let files = [
        ("src/main.rs", 1),
        ("target/CACHEDIR.TAG", 2),
        ("web/node_modules/a/vendor/x", 3),
        ("vendor/y", 4),
        (".ideuh/worktrees/t/src/lib.rs", 5),
        (".ideuh/worktrees/t/vendor/z", 6),
        (".ideuh/reports/r", 7),
    ];
    for (path, units) in files {
        write(&root.join(path), units * UNIT);
    }

    let report = compute(&root, SystemTime::now());
    let units = |units: u64| units * UNIT as u64;
    assert_eq!(
        report.categories,
        Categories {
            project: units(1),
            ideuh: units(7),
            worktrees: units(5),
            target: units(2),
            // `vendor` à l'intérieur de `node_modules` compte avec lui.
            node_modules: units(3),
            vendor: units(4 + 6),
        }
    );
    assert_eq!(report.total, units(28));
    crate::test_util::remove_dir(root);
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let root = temp("symlink");
    let outside = temp("dehors");
    write(&outside.join("gros"), 1 << 20);
    std::os::unix::fs::symlink(&outside, root.join("lien")).unwrap();
    assert!(measure(&root, true).total < 1 << 20);
    crate::test_util::remove_dir(root);
    crate::test_util::remove_dir(outside);
}

#[test]
fn integrated_tasks_and_orphans_are_cleaned_but_never_active_or_dirty_ones() {
    let root = repository("clean");
    let done = integrated_task(&root, "faite");
    write(&done.join("big"), 1 << 20);
    let active = integrated_task(&root, "active");
    node(&root, "active", "running");
    let dirty = integrated_task(&root, "modifiee");
    std::fs::write(dirty.join("travail"), "x").unwrap();
    let orphan = worktrees_dir(&root).join("orpheline");
    write(&orphan.join("reste"), 10);
    let shared = worktrees_dir(&root).join(SHARED_TARGET);
    write(&shared.join("debug/f"), 10);

    // Trop récent : ni l'orphelin ni les builds ; un nœud actif retient le build partagé.
    assert_eq!(
        planned(&root, SystemTime::now()),
        vec![(RecoverKind::IntegratedTask, ".ideuh/worktrees/faite".to_string())]
    );
    // Même ancien, l'orphelin reste tant qu'un nœud du projet travaille.
    assert_eq!(
        planned(&root, later()),
        vec![(RecoverKind::IntegratedTask, ".ideuh/worktrees/faite".to_string())]
    );
    let report = measure(&root, true);
    assert_eq!(report.running_graphs.len(), 1);
    assert_eq!(report.running_graphs[0].active_nodes, 1);
    assert!(report.recoverable_bytes >= 1 << 20);

    // Seuls les éléments confirmés partent, et un chemin non récupérable est refusé.
    let approved = [done.slash(), active.slash()];
    let out = recover::cleanup(&root, &approved, later()).unwrap();
    assert_eq!(out.removed, vec![".ideuh/worktrees/faite".to_string()]);
    assert_eq!(out.kept.len(), 1);
    assert!(out.freed >= 1 << 20);
    assert!(!done.exists() && active.exists() && dirty.exists() && orphan.exists() && shared.exists());
    // Run encore ouvert : la branche de la tâche reste.
    git(&root, &["rev-parse", "--verify", "agent/faite"], LOCAL_TIMEOUT).unwrap();
    crate::lease::tests::forget(&root);
    crate::test_util::remove_dir(root);
}

/// Tâche intégrée dont une session PTY tourne encore (dans un sous-dossier) : rien ne part, et
/// le worktree reste intact tant que la session est ouverte.
#[test]
fn a_worktree_with_an_open_session_is_kept_even_when_integrated() {
    let root = repository("session");
    let done = integrated_task(&root, "ouverte");
    write(&done.join("src/big"), 1 << 20);
    let session = crate::pty::open_dir(&done.join("src"));
    assert!(planned(&root, later()).is_empty());
    let out = recover::cleanup(&root, &[done.slash()], later()).unwrap();
    assert!(out.removed.is_empty() && out.kept.len() == 1);
    assert!(done.join("src/big").exists());
    // Session terminée : la tâche intégrée redevient récupérable.
    drop(session);
    assert_eq!(
        planned(&root, later()),
        vec![(RecoverKind::IntegratedTask, ".ideuh/worktrees/ouverte".to_string())]
    );
    crate::lease::tests::forget(&root);
    crate::test_util::remove_dir(root);
}

#[test]
fn a_node_becoming_active_after_the_plan_keeps_the_worktree() {
    let root = repository("reactive");
    let done = integrated_task(&root, "relancee");
    let items = plan(&root, &read_state(&root).unwrap(), later());
    assert_eq!(items.len(), 1);
    node(&root, "relancee", "running");
    assert!(recover::remove(&root, &items[0]).is_err());
    assert!(done.exists());
    crate::test_util::remove_dir(root);
}

/// Tâche supprimée de force : son worktree n'est un orphelin que lorsque son nœud est terminé.
#[test]
fn the_orphan_of_a_removed_task_is_kept_until_its_node_is_done() {
    let root = repository("supprimee");
    let dir = add_worktree(&root, "retiree", "agent/retiree");
    // Identifiant différent du nom de dossier : les nœuds sont bien cherchés par `task_id`.
    open_db(&root)
        .unwrap()
        .execute_batch(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at, removed_at)
                 VALUES ('id-1', 'retiree', 'R', '', '', 'auto', '', 0, 1);",
        )
        .unwrap();
    let set = |state: &str| {
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graph_nodes SET state = ?1", [state]).unwrap();
    };
    let orphan = vec![(RecoverKind::Orphan, ".ideuh/worktrees/retiree".to_string())];
    assert_eq!(planned(&root, later()), orphan);
    let items = plan(&root, &read_state(&root).unwrap(), later());

    node(&root, "id-1", "running");
    assert!(crate::tasks::lifecycle::worktree_in_use(&root, &dir).is_some());
    // Actif, puis arrêté sans être terminé : gardé, même avec un plan établi avant.
    for state in ["running", "blocked"] {
        set(state);
        assert!(planned(&root, later()).is_empty(), "{state}");
        assert!(recover::remove(&root, &items[0]).is_err(), "{state}");
        assert!(dir.exists());
    }

    set("merged");
    assert_eq!(planned(&root, later()), orphan);
    // Le nœud d'une autre tâche travaille : aucun orphelin ne part.
    node(&root, "autre", "running");
    assert!(planned(&root, later()).is_empty());
    assert!(recover::remove(&root, &items[0]).is_err());
    set("merged");
    recover::remove(&root, &items[0]).unwrap();
    assert!(!dir.exists());
    crate::test_util::remove_dir(root);
}

#[test]
fn closed_runs_and_stale_builds_are_recoverable() {
    let root = repository("runs");
    let run = add_worktree(&root, "_run-1", "ideuh/run-1");
    let waiting = add_worktree(&root, "attente", "agent/attente");
    write(&waiting.join("target/CACHEDIR.TAG"), 10);
    open_db(&root)
        .unwrap()
        .execute_batch(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
                 VALUES ('attente', 'attente', 'A', '', '', 'auto', '', 0);
             INSERT INTO runs (number, branch, target, base_sha, status, created_at)
                 VALUES (1, 'ideuh/run-1', 'main', '', 'merged', 0);",
        )
        .unwrap();
    assert_eq!(
        planned(&root, later()),
        vec![
            (RecoverKind::ClosedRun, ".ideuh/worktrees/_run-1".to_string()),
            (RecoverKind::StaleBuild, ".ideuh/worktrees/attente/target".to_string()),
        ]
    );
    recover::cleanup(&root, &[run.slash()], later()).unwrap();
    assert!(!run.exists() && waiting.exists());
    crate::lease::tests::forget(&root);
    crate::test_util::remove_dir(root);
}

#[test]
fn unreadable_database_offers_nothing() {
    let root = temp("illisible");
    write(&root.join(".ideuh/ideuh.db"), 4096);
    write(&root.join(".ideuh/worktrees/x/f"), 10);
    let report = measure(&root, true);
    assert!(report.warning.is_some() && report.recoverable.is_empty());
    crate::test_util::remove_dir(root);
}

#[test]
fn overview_lists_known_projects_without_waiting() {
    let base = temp("vue");
    let root = base.join("projet");
    write(&root.join("f"), 10);
    let (core, _) = crate::core::testing::core_in(&base);
    crate::project::push_recent(&core, &root).unwrap();
    crate::tabs::open_folder(&core, Some(&root)).unwrap();
    let first = overview(&core, false);
    assert_eq!(first.projects.len(), 1, "onglet et projet récent : un seul");
    assert_eq!(first.projects[0].name, "projet");
    let deadline = Instant::now() + Duration::from_secs(10);
    while overview(&core, false).projects[0].computing {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(overview(&core, false).projects[0].report.is_some());
    crate::test_util::remove_dir(base);
}

#[test]
fn a_refresh_during_a_queued_computation_is_followed_by_another() {
    let base = temp("suite");
    let root = base.join("projet");
    write(&root.join("f"), 10);
    let (core, _) = crate::core::testing::core_in(&base);
    crate::project::push_recent(&core, &root).unwrap();
    let root = known_projects(&core).remove(0);
    let before = measure(&root, true);
    let slot = slot(&root);
    let again = || slot.state.lock().unwrap().again;

    // Demandé avant que le calcul en file ne commence : il en tient compte, malgré le cache.
    slot.state.lock().unwrap().queued = true;
    let entry = overview(&core, true).projects.remove(0);
    assert!(entry.computing && again(), "le rapport est dit en cours de mise à jour");
    assert!(Arc::ptr_eq(&before, &entry.report.unwrap()));
    compute_queued(&root, false);
    assert!(!Arc::ptr_eq(&before, &measure(&root, false)));
    assert!(!overview(&core, false).projects[0].computing);

    // Demandé pendant le calcul (retenu ici) : un autre suit, seul à pouvoir effacer la demande.
    let held = slot.compute.lock().unwrap();
    {
        let mut state = slot.state.lock().unwrap();
        (state.queued, state.again) = (true, true);
    }
    let job = {
        let root = root.clone();
        std::thread::spawn(move || compute_queued(&root, true))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while again() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(overview(&core, true).projects[0].computing && again());
    drop(held);
    job.join().unwrap();
    assert!(!again() && !overview(&core, false).projects[0].computing);
    crate::test_util::remove_dir(base);
}

#[test]
fn sizes_are_readable() {
    assert_eq!(human(12), "12 o");
    assert_eq!(human(1536), "1.5 Kio");
    assert_eq!(human(3 << 30), "3.0 Gio");
}

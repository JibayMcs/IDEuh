//! Machine à états de l'enchaînement automatique, sans interface : `Recorder` note les étapes et les
//! alertes, et une session sans terminal garde ses messages en attente, où les tests les lisent.

#[cfg(unix)]
use std::time::Instant;

use super::*;
use crate::core::testing::{Recorder, core_in};
use crate::core::{AppPaths, CoreEvent, CoreParts};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::settings::{Settings, SettingsState};

/// Projet ouvert dans un onglet, dont la gate échoue tant que `ok.txt` manque.
struct Project {
    base: PathBuf,
    root: PathBuf,
    core: Core,
    host: Arc<Recorder>,
}

impl Project {
    fn new(tune: impl FnOnce(&mut Settings)) -> Self {
        let base = std::env::temp_dir().join(format!("ideuh-auto-{}", uuid::Uuid::new_v4()));
        let root = base.join("projet");
        std::fs::create_dir_all(root.join(STATE_DIR)).unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let g = |args: &[&str]| git(&root, args, LOCAL_TIMEOUT).unwrap();
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "T"]);
        g(&["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        g(&["add", "a.txt"]);
        g(&["commit", "-qm", "init"]);
        std::fs::write(
            crate::gates::gates_path(&root),
            "[[gate]]\nname = \"présence\"\ncommand = \"test -f ok.txt\"\n",
        )
        .unwrap();

        let (_, host) = core_in(&base);
        let mut settings = Settings::default();
        settings.appearance.language = Language::Fr;
        settings.tasks.review = ReviewMode::Off;
        tune(&mut settings);
        let core = Core::new(CoreParts {
            paths: AppPaths::under(&base),
            host: host.clone(),
            events: host.clone(),
            settings: SettingsState::new(settings),
        });
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        host.take_calls();
        host.take_events();
        Self { base, root, core, host }
    }

    fn task(&self, title: &str) -> TaskInfo {
        let new = NewTask {
            title: title.into(),
            prompt: "Fais quelque chose".into(),
            base: None,
            model: None,
            autonomy: Autonomy::Auto,
            executor: None,
            repo: None,
            paths: Vec::new(),
        };
        create(&self.root, new).unwrap().task
    }

    /// L'agent travaille puis finit son tour ; rend la main à la fin de l'enchaînement.
    fn turn(&self, task: &TaskInfo) {
        assert_eq!(
            self.core.auto.record(&hook(&task.session_id, "UserPromptSubmit")),
            vec![]
        );
        for reaction in self.core.auto.record(&hook(&task.session_id, "Stop")) {
            react(&self.core, &task.session_id, reaction);
        }
    }

    /// Étapes annoncées depuis la dernière lecture, avec le titre de leur tâche.
    fn steps(&self) -> Vec<(String, Step)> {
        let events = self.host.take_events().into_iter();
        events
            .filter_map(|e| match e {
                CoreEvent::Project {
                    event: ProjectEvent::TasksStep(s),
                    ..
                } => Some((s.title, s.step)),
                _ => None,
            })
            .collect()
    }

    /// Messages en attente de la session d'une tâche, retirés.
    fn messages(&self, task: &TaskInfo) -> Vec<String> {
        let mut state = self.core.auto.lock();
        state
            .sessions
            .remove(&task.session_id)
            .map(|l| l.pending)
            .unwrap_or_default()
    }

    fn state_of(&self, task: &TaskInfo) -> TaskInfo {
        list(&self.root).unwrap().into_iter().find(|t| t.id == task.id).unwrap()
    }

    fn finish(self) {
        crate::lease::tests::forget(&self.root);
        crate::test_util::remove_dir(&self.base);
    }
}

fn hook(session: &str, event: &str) -> HookEvent {
    HookEvent {
        session_id: session.into(),
        event: event.into(),
        message: None,
        notification_type: None,
    }
}

fn write(task: &TaskInfo, file: &str, content: &str) {
    std::fs::write(Path::new(&task.worktree).join(file), content).unwrap();
}

fn gates() -> Vec<String> {
    vec!["présence".into()]
}

#[test]
fn a_failed_verification_is_repaired_then_left_to_the_user() {
    let p = Project::new(|s| s.tasks.max_attempts = 1);
    let t = p.task("Réparer");

    p.turn(&t);
    let sent = Step::RepairSent {
        gates: gates(),
        attempt: 1,
        max: 1,
    };
    assert_eq!(p.steps(), [("Réparer".to_string(), sent)]);
    let messages = p.messages(&t);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("tentative 1/1"), "{messages:?}");
    // Fin de tour signalée ; l'échec réparable ne l'est pas.
    let done = "notify Claude a terminé : Réparer : Le tour est fini, la session attend la suite.";
    assert_eq!(p.host.take_calls(), [done, "attention"]);

    // Rien n'a changé : ni nouvelle vérification, ni nouveau rapport.
    p.turn(&t);
    assert_eq!(p.steps(), []);
    assert!(p.messages(&t).is_empty());
    p.host.take_calls();

    // Toujours en échec, tentatives épuisées : la main revient à l'utilisateur, alerte à l'appui.
    write(&t, "essai.txt", "");
    p.turn(&t);
    assert_eq!(p.steps(), [("Réparer".to_string(), Step::NeedsHuman { max: 1 })]);
    assert!(p.messages(&t).is_empty());
    assert!(p.state_of(&t).needs_human);
    let calls = p.host.take_calls();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(
        calls[2].starts_with("notify IDEuh : tâche à reprendre : « Réparer »"),
        "{calls:?}"
    );
    p.finish();
}

#[test]
fn each_task_follows_its_own_path() {
    let p = Project::new(|_| {});
    let (good, bad) = (p.task("Bonne"), p.task("Mauvaise"));
    write(&good, "ok.txt", "");
    std::thread::scope(|s| {
        s.spawn(|| p.turn(&good));
        s.spawn(|| p.turn(&bad));
    });
    let mut steps = p.steps();
    steps.sort_by(|a, b| a.0.cmp(&b.0));
    let sent = Step::RepairSent {
        gates: gates(),
        attempt: 1,
        max: p.core.settings.get().tasks.max_attempts,
    };
    assert_eq!(
        steps,
        [
            ("Bonne".to_string(), Step::Verified { count: 1 }),
            ("Mauvaise".to_string(), sent)
        ]
    );
    // Le rapport ne part qu'à l'agent en échec.
    assert!(p.messages(&good).is_empty());
    assert_eq!(p.messages(&bad).len(), 1);

    // Corrigée : vérifiée, tentatives remises à zéro, sans toucher à l'autre.
    write(&bad, "ok.txt", "");
    p.turn(&bad);
    assert_eq!(p.steps(), [("Mauvaise".to_string(), Step::Verified { count: 1 })]);
    assert_eq!(p.state_of(&bad).attempts, 0);
    p.finish();
}

#[test]
fn settings_decide_what_is_automatic() {
    let p = Project::new(|s| s.tasks.auto_verify = false);
    let t = p.task("Manuelle");
    p.turn(&t);
    assert_eq!(p.steps(), []);
    assert!(p.state_of(&t).verification.is_none());
    p.finish();

    // Vérification sans réparation : l'échec est annoncé, l'agent n'est pas relancé.
    let p = Project::new(|s| s.tasks.auto_repair = false);
    let t = p.task("Sans réparation");
    p.turn(&t);
    assert_eq!(
        p.steps(),
        [("Sans réparation".to_string(), Step::VerifyFailed { gates: gates() })]
    );
    assert!(p.messages(&t).is_empty());
    p.finish();
}

#[test]
fn tasks_of_a_graph_are_left_to_the_scheduler() {
    let p = Project::new(|_| {});
    let t = p.task("Nœud");
    open_db(&p.root)
        .unwrap()
        .execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
             VALUES (1, 'n1', 0, '{{}}', 'running', '{}');",
            t.id
        ))
        .unwrap();
    p.turn(&t);
    assert_eq!(p.steps(), []);
    assert!(p.host.take_calls().is_empty(), "l'ordonnanceur a ses propres alertes");
    assert!(p.messages(&t).is_empty());
    p.finish();
}

#[test]
fn a_step_never_runs_twice_at_once() {
    let p = Project::new(|_| {});
    let t = p.task("Unique");
    let target = Target::find(&p.core, &p.root, &t.id).unwrap();
    let opts = VerifyOptions::default();
    let busy = p.core.auto.begin(Phase::Verify, &target).unwrap();
    assert!(!verify_step(&target, &opts).unwrap());
    assert!(p.state_of(&t).verification.is_none(), "seconde vérification lancée");
    // La relecture est une autre étape.
    drop(p.core.auto.begin(Phase::Review, &target).unwrap());
    drop(busy);
    verify_step(&target, &opts).unwrap();
    assert!(p.state_of(&t).verification.is_some());

    // Une étape qui échoue rend sa place et annonce sa fin.
    p.host.take_events();
    std::fs::remove_dir_all(&t.worktree).unwrap();
    for _ in 0..2 {
        assert!(verify_step(&target, &opts).is_err());
    }
    let ends = p.host.take_events().into_iter().filter(|e| {
        matches!(
            e,
            CoreEvent::Project {
                event: ProjectEvent::TasksGate { gate: None, .. },
                ..
            }
        )
    });
    assert_eq!(ends.count(), 2);
    p.finish();
}

#[test]
fn hooks_tell_when_a_session_works_waits_and_is_ready() {
    let auto = AutoState::default();
    let ended = |worked| vec![Reaction::TurnEnded { worked }];
    // Fin de tour sans travail vu : rien à signaler, mais le travail est à vérifier.
    assert_eq!(auto.record(&hook("s", "Stop")), ended(false));
    assert_eq!(auto.record(&hook("s", "PreToolUse")), vec![]);
    assert_eq!(auto.record(&hook("s", "Stop")), ended(true));
    assert_eq!(auto.record(&hook("s", "Stop")), ended(false));

    // Le rappel d'inactivité n'est pas une demande.
    let mut notice = hook("s", "Notification");
    notice.message = Some("Claude needs your permission to use Bash".into());
    assert_eq!(
        auto.record(&notice),
        vec![Reaction::Waiting("Claude needs your permission to use Bash".into())]
    );
    notice.message = Some("Claude is waiting for your input".into());
    assert_eq!(auto.record(&notice), vec![]);
    let mut idle = hook("s", "Notification");
    idle.notification_type = Some("idle_prompt".into());
    assert_eq!(auto.record(&idle), vec![]);

    // Message en attente : remis une seule fois, quand la session d'un terminal est prête.
    auto.lock().sessions.entry("s".into()).or_default().pending = vec!["rapport".into()];
    assert_eq!(auto.record(&hook("s", "SessionStart")), vec![], "agent sans terminal");
    auto.opened("s", 1);
    assert_eq!(
        auto.record(&hook("s", "SessionStart")),
        vec![Reaction::Deliver(vec!["rapport".into()])]
    );
    assert_eq!(auto.record(&hook("s", "SessionStart")), vec![]);

    // Relancée dans un autre terminal : la fin de l'ancien ne la concerne plus.
    auto.opened("s", 2);
    assert!(!auto.lock().sessions["s"].ready);
    auto.record(&hook("s", "SessionStart"));
    auto.closed("s", 1);
    assert!(auto.lock().sessions["s"].ready);
    auto.record(&hook("s", "SessionEnd"));
    assert!(!auto.lock().sessions["s"].ready);
    auto.closed("s", 2);
    assert!(auto.lock().sessions.is_empty());
}

#[test]
fn a_waiting_session_alerts_and_an_unknown_one_does_not() {
    let p = Project::new(|_| {});
    let t = p.task("Question");
    let waiting = || Reaction::Waiting("permission".into());
    react(&p.core, &t.session_id, waiting());
    assert_eq!(
        p.host.take_calls(),
        [
            "notify Claude attend votre réponse : Question : permission",
            "attention"
        ]
    );
    react(&p.core, "inconnue", waiting());
    react(&p.core, "inconnue", Reaction::TurnEnded { worked: true });
    assert!(p.host.take_calls().is_empty());
    p.finish();
}

/// Relecteur factice : un faux `claude` qui rend toujours la relecture de `review.json`.
#[cfg(unix)]
fn fake_reviewer(p: &Project, findings: &str) -> crate::settings::Settings {
    use std::os::unix::fs::PermissionsExt;
    let reply = p.base.join("review.json");
    std::fs::write(
        &reply,
        format!(
            r#"{{"type":"result","is_error":false,"structured_output":{{"verdict":"changes","summary":"s","findings":[{findings}]}}}}"#
        ),
    )
    .unwrap();
    let script = p.base.join("claude");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ncat >/dev/null\ncat '{}'\n", reply.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Un autre test qui se dédouble pendant l'écriture garde le script ouvert un instant.
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::process::Command::new(&script)
        .stdin(std::process::Stdio::null())
        .output()
        .is_err()
    {
        assert!(Instant::now() < deadline, "faux claude impossible à lancer");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut settings = p.core.settings.get();
    settings.claude.binary = script.to_string_lossy().into_owned();
    settings
}

#[cfg(unix)]
const MAJOR: &str = r#"{"severity":"major","file":"a.txt","line":1,"title":"t","detail":"d"},{"severity":"external","file":"","line":null,"title":"e","detail":"d"}"#;
#[cfg(unix)]
const MINOR: &str = r#"{"severity":"minor","file":"a.txt","line":1,"title":"t","detail":"d"}"#;

#[cfg(unix)]
impl Project {
    /// Le même projet, relu par le faux relecteur.
    fn reviewed(mut self, findings: &str) -> Self {
        let settings = fake_reviewer(&self, findings);
        self.core = Core::new(CoreParts {
            paths: AppPaths::under(&self.base),
            host: self.host.clone(),
            events: self.host.clone(),
            settings: SettingsState::new(settings),
        });
        crate::tabs::open_folder(&self.core, Some(&self.root)).unwrap();
        self.host.take_calls();
        self.host.take_events();
        self
    }

    fn step_names(&self) -> Vec<Step> {
        self.steps().into_iter().map(|(_, s)| s).collect()
    }
}

/// Le parcours complet : échec, réparation, vérification, relecture, file d'intégration.
#[cfg(unix)]
#[test]
fn from_the_end_of_a_turn_to_the_queue() {
    let p = Project::new(|s| s.tasks.review = ReviewMode::Blocking).reviewed(MINOR);
    let t = p.task("Parcours");
    p.turn(&t);
    assert!(matches!(p.step_names()[..], [Step::RepairSent { .. }]));

    write(&t, "ok.txt", "ok\n");
    p.turn(&t);
    assert_eq!(
        p.step_names(),
        [
            Step::Verified { count: 1 },
            Step::ReviewStarted,
            Step::ReviewEnded,
            Step::Approved { count: 1 }
        ]
    );
    let state = p.state_of(&t);
    assert!(state.verification.unwrap().passed && state.review.unwrap().approved);

    // La mise en file reste une demande de l'utilisateur ; la tâche y est acceptée.
    let queued = || !crate::integration::run_infos(&p.root).unwrap().is_empty();
    assert!(!queued());
    crate::integration::enqueue(&p.root, &t.id).unwrap();
    assert!(queued());
    p.finish();
}

#[cfg(unix)]
#[test]
fn a_blocking_review_sends_its_points_back_to_the_agent() {
    let p = Project::new(|s| {
        s.tasks.review = ReviewMode::Blocking;
        s.tasks.max_attempts = 1;
    })
    .reviewed(MAJOR);
    let t = p.task("Relue");
    write(&t, "ok.txt", "ok\n");
    p.turn(&t);
    // Le point hors dépôt ne compte pas parmi ceux à corriger.
    assert_eq!(p.step_names().last(), Some(&Step::ReviewRepairSent { count: 1 }));
    let messages = p.messages(&t);
    assert!(messages.len() == 1 && messages[0].contains("relecture"), "{messages:?}");

    // Même état : ni vérification ni relecture de plus.
    p.turn(&t);
    assert_eq!(p.step_names(), [Step::ReviewStarted, Step::ReviewEnded]);
    assert!(p.messages(&t).is_empty());
    p.finish();

    // Relecture informative : les points sont annoncés, l'agent n'est pas relancé.
    let p = Project::new(|s| s.tasks.review = ReviewMode::Advisory).reviewed(MAJOR);
    let t = p.task("Informée");
    write(&t, "ok.txt", "ok\n");
    p.turn(&t);
    assert_eq!(p.step_names().last(), Some(&Step::ReviewChanges { count: 1 }));
    assert!(p.messages(&t).is_empty());
    p.finish();
}

/// Du hook reçu au texte tapé dans le terminal de la session, sans aucune interface.
#[cfg(unix)]
#[test]
fn the_report_is_typed_in_the_terminal_of_the_session() {
    use crate::core::WorkspaceId;
    use crate::pty::{PtyEvent, SpawnRequest, spawn};

    let p = Project::new(|_| {});
    let t = p.task("Terminal");
    let (tx, rx) = std::sync::mpsc::channel();
    let request = SpawnRequest {
        program: Some("/bin/cat".into()),
        args: vec![],
        cwd: t.cwd.clone(),
        cols: 200,
        rows: 24,
        env: vec![(SESSION_VAR.into(), t.session_id.clone())],
        shell_command: None,
    };
    let pty = spawn(&p.core, request, Arc::new(tx), &WorkspaceId::tab(1)).unwrap();
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        crate::hooks::announce(&p.core, hook(&t.session_id, event));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seen = Vec::new();
    // `cat` répète la ligne une fois validée : le texte y est alors deux fois (écho compris).
    while String::from_utf8_lossy(&seen).matches("tentative 1/").count() < 2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(PtyEvent::Output(bytes)) => seen.extend(bytes),
            other => panic!("rapport absent ({other:?}) : {}", String::from_utf8_lossy(&seen)),
        }
    }
    p.core.pty.kill(pty);
    while !matches!(rx.recv_timeout(Duration::from_secs(30)), Ok(PtyEvent::Exit { .. })) {}
    assert!(
        p.core.auto.lock().sessions.is_empty(),
        "terminal fermé, session oubliée"
    );
    p.finish();
}

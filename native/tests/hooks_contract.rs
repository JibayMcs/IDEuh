//! Contrat du relais des hooks Claude (`ideuh-native --hook`), figé par des exemples.
//!
//! Chaque fichier de `crates/ideuh-core/tests/contracts/hooks/` décrit un cas : l'entrée lue sur stdin (JSON envoyé
//! par Claude Code), les variables d'environnement, le message attendu sur le socket de l'instance
//! d'IDEuh, la sortie attendue sur stdout et le code de retour. Le test lance le vrai binaire : ce
//! qui est figé, c'est le protocole observable, pas l'implémentation de `hooks.rs`. Le binaire est
//! lancé sans affichage et avec un dossier personnel vide : il ne peut ni ouvrir de fenêtre ni
//! toucher aux dossiers de l'utilisateur.
#![cfg(unix)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SOCKET_ENV: &str = "IDEUH_HOOK_SOCKET";
const DENY_ENV: &str = "IDEUH_DENY_PATHS";
const ALLOW_MCP_ENV: &str = "IDEUH_ALLOW_MCP";
/// Événements suivis par les réglages générés (`EVENTS` dans `hooks.rs` du cœur).
const EVENTS: [&str; 6] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "Notification",
    "Stop",
    "SessionEnd",
];
/// Au-delà, le relais est considéré comme bloqué : son délai d'écriture sur le socket est d'une
/// seconde, il doit finir bien avant.
const NEVER_BLOCK: Duration = Duration::from_secs(10);

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/ideuh-core/tests/contracts/hooks")
}

struct Case {
    name: String,
    env: Vec<(String, String)>,
    stdin: Value,
    /// Message attendu sur le socket, `None` si rien ne doit y être envoyé.
    socket: Option<Value>,
    /// Sortie attendue sur stdout, `None` si stdout doit rester vide.
    stdout: Option<Value>,
    exit_code: i32,
}

fn load_cases() -> Vec<Case> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(cases_dir())
        .expect("dossier tests/contracts/hooks introuvable")
        .map(|entry| entry.expect("lecture du dossier").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "aucun exemple de hook");
    files.iter().map(|path| load_case(path)).collect()
}

fn load_case(path: &Path) -> Case {
    let name = path
        .file_stem()
        .expect("nom d'exemple")
        .to_string_lossy()
        .into_owned();
    let text = std::fs::read_to_string(path).expect("lecture de l'exemple");
    let v: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name} : JSON invalide ({e})"));
    let env: Vec<(String, String)> = v["env"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| {
            let value = value
                .as_str()
                .unwrap_or_else(|| panic!("{name} : env.{key} doit être une chaîne"));
            (key.clone(), value.to_owned())
        })
        .collect();
    let optional = |key: &str| (!v[key].is_null()).then(|| v[key].clone());
    let stdin = v["stdin"].clone();
    assert!(!stdin.is_null(), "{name} : stdin manquant");
    let exit_code = v["exit_code"]
        .as_i64()
        .unwrap_or_else(|| panic!("{name} : exit_code manquant")) as i32;
    Case {
        socket: optional("socket"),
        stdout: optional("stdout"),
        stdin,
        env,
        exit_code,
        name,
    }
}

struct Outcome {
    stdout: String,
    exit_code: Option<i32>,
    elapsed: Duration,
}

/// Lance `ideuh-native --hook` comme le fait Claude Code : l'événement sur stdin, stdin fermé ensuite.
/// L'environnement de la session est nettoyé des variables d'IDEuh avant d'appliquer `env`.
fn run_hook(stdin: &str, env: &[(String, String)], socket: Option<&Path>) -> Outcome {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ideuh-native"));
    let home = tempfile::tempdir().expect("dossier personnel de test");
    cmd.arg("--hook")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for var in [SOCKET_ENV, DENY_ENV, ALLOW_MCP_ENV] {
        cmd.env_remove(var);
    }
    for var in ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
        cmd.env_remove(var);
    }
    for var in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        cmd.env(var, home.path());
    }
    cmd.envs(env.iter().map(|(key, value)| (key, value)));
    if let Some(path) = socket {
        cmd.env(SOCKET_ENV, path);
    }
    let start = Instant::now();
    let mut child = cmd.spawn().expect("lancement de ideuh-native --hook");
    // Écrit à part : un relais qui ne lirait pas son entrée ne doit pas bloquer le test.
    let mut pipe = child.stdin.take().expect("stdin du hook");
    let input = stdin.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = pipe.write_all(input.as_bytes());
    });
    // Un relais bloqué (ou une interface lancée par erreur) est tué : le test échoue sans attendre.
    while child.try_wait().expect("attente du hook").is_none() {
        if start.elapsed() >= NEVER_BLOCK {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ideuh-native --hook bloqué depuis {:?}", start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let elapsed = start.elapsed();
    writer.join().expect("écriture sur stdin");
    let out = child.wait_with_output().expect("sortie du hook");
    Outcome {
        stdout: String::from_utf8(out.stdout).expect("stdout UTF-8"),
        exit_code: out.status.code(),
        elapsed,
    }
}

/// Socket d'écoute simulant l'instance d'IDEuh (`IDEUH_HOOK_SOCKET`).
struct Socket {
    listener: UnixListener,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Socket {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("dossier de test");
        let path = dir.path().join("hook.sock");
        let listener = UnixListener::bind(&path).expect("socket de test");
        Socket {
            listener,
            path,
            _dir: dir,
        }
    }

    /// Ligne reçue après la fin du relais, `None` si rien n'a été envoyé.
    fn received(&self) -> Option<String> {
        self.listener.set_nonblocking(true).expect("socket de test");
        let (stream, _) = self.listener.accept().ok()?;
        stream.set_nonblocking(false).expect("socket de test");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("socket de test");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).ok()?;
        (!line.is_empty()).then_some(line)
    }
}

/// Une seule ligne JSON, terminée par un saut de ligne : c'est le format attendu par le protocole.
fn single_line_json(text: &str, name: &str) -> Value {
    let line = text
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("{name} : la ligne doit finir par un saut de ligne : {text:?}"));
    assert!(
        !line.contains('\n'),
        "{name} : une seule ligne attendue : {text:?}"
    );
    serde_json::from_str(line).unwrap_or_else(|e| panic!("{name} : pas du JSON ({e}) : {text:?}"))
}

fn notification() -> String {
    json!({
        "session_id": "sess-hors-ligne",
        "cwd": "/work/projet",
        "hook_event_name": "Notification",
        "message": "Claude needs your permission to use Bash",
        "notification_type": "permission_prompt"
    })
    .to_string()
}

#[test]
fn chaque_evenement_suivi_a_un_exemple() {
    let cases = load_cases();
    for event in EVENTS {
        assert!(
            cases.iter().any(|c| c.stdin["hook_event_name"] == event),
            "aucun exemple pour l'événement {event}"
        );
    }
}

#[test]
fn chaque_exemple_tient_le_contrat() {
    for case in load_cases() {
        let name = &case.name;
        let socket = Socket::new();
        let run = run_hook(&case.stdin.to_string(), &case.env, Some(&socket.path));

        assert_eq!(
            run.exit_code,
            Some(case.exit_code),
            "{name} : code de retour"
        );
        assert!(
            run.elapsed < NEVER_BLOCK,
            "{name} : le relais a pris {:?}",
            run.elapsed
        );
        match &case.stdout {
            Some(expected) => {
                assert_eq!(
                    &single_line_json(&run.stdout, name),
                    expected,
                    "{name} : stdout"
                );
            }
            None => assert_eq!(
                run.stdout, "",
                "{name} : rien ne doit être écrit sur stdout"
            ),
        }
        match (&case.socket, socket.received()) {
            (Some(expected), Some(line)) => {
                assert_eq!(
                    &single_line_json(&line, name),
                    expected,
                    "{name} : message du socket"
                );
            }
            (None, None) => {}
            (expected, received) => {
                panic!("{name} : socket attendu {expected:?}, reçu {received:?}");
            }
        }
    }
}

#[test]
fn socket_absent_ne_bloque_pas_claude() {
    let dir = tempfile::tempdir().expect("dossier de test");
    let missing = dir.path().join("absent.sock");
    for socket in [Some(missing.as_path()), None] {
        let run = run_hook(&notification(), &[], socket);
        assert_eq!(run.exit_code, Some(0), "le hook doit sortir en succès");
        assert_eq!(run.stdout, "", "rien à décider, rien à écrire");
        assert!(
            run.elapsed < NEVER_BLOCK,
            "socket absent : le relais a pris {:?}",
            run.elapsed
        );
    }
}

#[test]
fn socket_muet_ne_bloque_pas_claude() {
    // Socket écouté mais jamais accepté ni lu : un message plus gros que les tampons du noyau
    // remplit la file, l'écriture atteint son délai, et le relais doit sortir quand même.
    let socket = Socket::new();
    let big = json!({
        "session_id": "sess-muet",
        "cwd": "/work/projet",
        "hook_event_name": "Notification",
        "message": "x".repeat(8 << 20),
        "notification_type": "permission_prompt"
    })
    .to_string();
    let run = run_hook(&big, &[], Some(&socket.path));
    assert_eq!(run.exit_code, Some(0), "le hook doit sortir en succès");
    assert_eq!(run.stdout, "", "rien à décider, rien à écrire");
    assert!(
        run.elapsed < NEVER_BLOCK,
        "socket muet : le relais a pris {:?}",
        run.elapsed
    );
}

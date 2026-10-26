//! Lancement des processus courts (git, claude -p, claude mcp list…) : sans terminal de
//! contrôle, avec délai maximal, entrée standard et sortie capturées, annulables.
//! Les processus longs ont leur propre gestion (PTY : pty.rs, serveurs de langage : lsp.rs).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// Variables qui identifient un processus Claude parent. Si IDEuh est lancé depuis une
/// session Claude (ex. `npm run tauri dev` exécuté par Claude), ses enfants en hériteraient :
/// un `claude` lancé ensuite se croirait sous-session et n'enregistrerait pas son
/// transcript. Les réglages (ANTHROPIC_*, CLAUDE_CODE_EFFORT_LEVEL…) sont conservés.
pub const PARENT_SESSION_VARS: [&str; 15] = [
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_SESSION_ID",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_PERMISSION_DIR",
    "CLAUDE_PERMISSION_SAFETY_NET_MS",
    "CLAUDE_USE_STDIN",
];

/// Variables posées par le lanceur de l'AppImage pour IDEuh lui-même (AppRun et greffon GTK
/// de linuxdeploy), retirées des enfants. Héritées, elles cassent les programmes de
/// l'utilisateur : un `python3` lancé par un hook de Claude prenait la bibliothèque standard
/// de l'AppImage (PYTHONHOME) et s'arrêtait sur « No module named 'encodings' ».
const APPIMAGE_ONLY: [&str; 6] = [
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "GTK_THEME",
    "PYTHONDONTWRITEBYTECODE",
];
/// Listes de chemins (ou chemin seul) : on n'en retire que ce qui est dans l'AppImage.
const APPIMAGE_PATHS: [&str; 21] = [
    "PATH",
    "LD_LIBRARY_PATH",
    "XDG_DATA_DIRS",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
    "QT_PLUGIN_PATH",
    "GSETTINGS_SCHEMA_DIR",
    "GI_TYPELIB_PATH",
    "GIO_MODULE_DIR",
    "GDK_PIXBUF_MODULE_FILE",
    "GTK_DATA_PREFIX",
    "GTK_EXE_PREFIX",
    "GTK_PATH",
    "GTK_IM_MODULE_FILE",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_PATH",
    "GST_PLUGIN_PATH_1_0",
    "GST_PLUGIN_SCANNER",
    "GST_PLUGIN_SCANNER_1_0",
];

/// Environnement des enfants d'une AppImage : (variable, nouvelle valeur ou retrait).
/// Vide hors AppImage (`APPDIR` absent).
fn appimage_fixes(appdir: Option<&str>, get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, Option<String>)> {
    let Some(appdir) = appdir.map(|d| d.trim_end_matches('/')).filter(|d| !d.is_empty()) else {
        return Vec::new();
    };
    let inside = |e: &str| e == appdir || e.starts_with(&format!("{appdir}/"));
    let mut fixes: Vec<_> = APPIMAGE_ONLY.iter().map(|v| (*v, None)).collect();
    for var in APPIMAGE_PATHS {
        let Some(value) = get(var) else { continue };
        let kept: Vec<&str> = value.split(':').filter(|e| !e.is_empty() && !inside(e)).collect();
        fixes.push((var, (!kept.is_empty()).then(|| kept.join(":"))));
    }
    fixes
}

/// Corrections d'environnement pour tout processus lancé par IDEuh : variables d'une
/// session Claude parente et de l'AppImage.
pub fn child_env_fixes() -> impl Iterator<Item = (&'static str, Option<&'static str>)> {
    static FIXES: std::sync::OnceLock<Vec<(&'static str, Option<String>)>> = std::sync::OnceLock::new();
    let fixes =
        FIXES.get_or_init(|| appimage_fixes(std::env::var("APPDIR").ok().as_deref(), |k| std::env::var(k).ok()));
    PARENT_SESSION_VARS
        .iter()
        .map(|v| (*v, None))
        .chain(fixes.iter().map(|(k, v)| (*k, v.as_deref())))
}

/// PATH de l'utilisateur, sans les dossiers de l'AppImage.
pub fn user_path() -> Option<std::ffi::OsString> {
    match child_env_fixes().find(|(k, _)| *k == "PATH") {
        Some((_, value)) => value.map(Into::into),
        None => std::env::var_os("PATH"),
    }
}

/// Environnement de l'utilisateur pour un processus lancé par IDEuh (voir [`child_env_fixes`]).
/// Une variable de l'AppImage déjà fixée sur la commande (PATH des serveurs…) est laissée.
/// Sous Windows, le processus n'ouvre pas de fenêtre de console.
pub fn child_env(cmd: &mut Command) -> &mut Command {
    crate::platform::no_window(cmd);
    let set: Vec<std::ffi::OsString> = cmd.get_envs().map(|(k, _)| k.to_os_string()).collect();
    for (var, value) in child_env_fixes() {
        // Les variables de session Claude ne sont jamais voulues ; les autres peuvent l'être.
        if !PARENT_SESSION_VARS.contains(&var) && set.iter().any(|k| k == var) {
            continue;
        }
        match value {
            Some(v) => cmd.env(var, v),
            None => cmd.env_remove(var),
        };
    }
    cmd
}

/// Permet d'interrompre un processus en cours depuis un autre thread (bouton « Annuler »).
#[derive(Default)]
pub struct Cancel {
    /// Processus en cours et demande d'annulation.
    state: Mutex<(Option<u32>, bool)>,
}

impl Cancel {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new((None, false)),
        }
    }

    /// Tue le processus en cours (tout son groupe). Sans effet s'il n'y en a pas.
    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(pid) = state.0 {
            state.1 = true;
            crate::platform::terminate(pid);
        }
    }

    fn started(&self, pid: u32) {
        *self.state.lock().unwrap() = (Some(pid), false);
    }

    /// Fin du processus : renvoie vrai s'il a été annulé.
    fn finished(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let cancelled = state.1;
        *state = (None, false);
        cancelled
    }
}

pub struct Output {
    pub stdout: String,
    pub stderr: String,
}

/// Processus terminé, avec ou sans succès (voir [`Run::finish`]).
pub struct Finished {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Options d'un lancement : `what` nomme la commande dans les messages d'erreur.
pub struct Run<'a> {
    pub what: &'a str,
    pub timeout: Duration,
    pub stdin: Option<&'a [u8]>,
    pub cancel: Option<&'a Cancel>,
    /// Fichier où recopier la sortie standard au fil de l'eau (suivi en direct).
    pub tee: Option<&'a std::path::Path>,
    /// Applique la limite de mémoire `tasks.memory_max` (vérifications des tâches).
    pub limited: bool,
}

/// Attente des fils de lecture après la mort du groupe : un orphelin échappé (setsid) peut
/// garder les tubes ouverts, la sortie déjà lue est alors rendue telle quelle.
const READER_GRACE: Duration = Duration::from_millis(500);

impl<'a> Run<'a> {
    pub fn new(what: &'a str, timeout: Duration) -> Self {
        Self {
            what,
            timeout,
            stdin: None,
            cancel: None,
            tee: None,
            limited: false,
        }
    }

    pub fn memory_limited(mut self) -> Self {
        self.limited = true;
        self
    }

    pub fn tee(mut self, path: Option<&'a std::path::Path>) -> Self {
        self.tee = path;
        self
    }

    pub fn stdin(mut self, input: &'a [u8]) -> Self {
        self.stdin = Some(input);
        self
    }

    pub fn cancel(mut self, cancel: &'a Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Lance la commande et attend sa fin. Le processus n'a pas de terminal de contrôle
    /// (`setsid`) : ssh, git ou claude ne peuvent pas rester bloqués à demander un mot de
    /// passe. Au-delà du délai, tout son groupe est tué. Une sortie en erreur donne les
    /// dernières lignes de stderr (ou de stdout), celles qui portent l'essentiel.
    pub fn exec(self, cmd: Command) -> Result<Output> {
        let what = self.what;
        let f = self.finish(cmd)?;
        if f.success {
            return Ok(Output {
                stdout: f.stdout,
                stderr: f.stderr,
            });
        }
        let text = if f.stderr.trim().is_empty() {
            &f.stdout
        } else {
            &f.stderr
        };
        let lines: Vec<&str> = text.trim().lines().collect();
        let tail = lines[lines.len().saturating_sub(12)..].join("\n");
        let status = f.code.map_or("interrompu".to_string(), |c| format!("code {c}"));
        Err(Error::msg(format!(
            "{what} : {}",
            if tail.is_empty() { status } else { tail }
        )))
    }

    /// Comme [`Run::exec`], mais une sortie en erreur n'en est pas une : le code et toute la
    /// sortie sont rendus (vérifications des tâches). Délai dépassé et annulation restent
    /// des erreurs.
    ///
    /// Limites connues : la sortie n'est lue que pendant [`READER_GRACE`] après la fin du
    /// processus. Une sortie produite plus tard, par un orphelin qui survit au kill du groupe,
    /// est perdue. Le kill vise le groupe (`pgid` = pid, posé par `setsid`) après `wait()` ; ce
    /// numéro peut en théorie être réutilisé entre-temps, d'où un kill tardif (sans effet sur
    /// un groupe absent). Sous Windows, le kill vise l'arbre du PID (`taskkill /T`) : une fois
    /// `wait()` revenu, ce PID est libéré et peut désigner un autre processus. Le risque est
    /// faible (le kill suit `wait()` de près), mais un processus étranger peut alors être tué
    /// avec ses descendants.
    pub fn finish(self, mut cmd: Command) -> Result<Finished> {
        let what = self.what;
        child_env(&mut cmd);
        let piped_in = self.stdin.is_some();
        let pipes = move |c: &mut Command| {
            c.stdin(if piped_in { Stdio::piped() } else { Stdio::null() })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        };
        pipes(&mut cmd);
        crate::platform::new_group(&mut cmd);
        // Repli silencieux si le scope mémoire ne démarre pas : les vérifications n'ont pas de
        // journal de nœud où consigner l'avertissement.
        let (mut child, _) = if self.limited {
            crate::platform::spawn_limited(&mut cmd, &crate::platform::memory_max(), pipes)
        } else {
            cmd.spawn().map(|child| (child, None))
        }
        .map_err(|e| Error::msg(format!("{what} : lancement impossible ({e})")))?;
        let pid = child.id();
        if let Some(cancel) = self.cancel {
            cancel.started(pid);
        }
        if let Some(input) = self.stdin {
            let mut pipe = child.stdin.take().unwrap();
            let input = input.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&input);
            });
        }
        // Lecture en parallèle : un tube plein bloquerait le processus. La sortie standard est
        // recopiée à mesure dans `tee` s'il y en a un.
        let read = |mut r: Box<dyn Read + Send>, mut tee: Option<std::fs::File>| {
            let buf = Arc::new(Mutex::new(Vec::new()));
            let (done, wait) = std::sync::mpsc::channel();
            let shared = buf.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    shared.lock().unwrap().extend_from_slice(&chunk[..n]);
                    if let Some(tee) = tee.as_mut() {
                        let _ = tee.write_all(&chunk[..n]);
                    }
                }
                let _ = done.send(());
            });
            (buf, wait)
        };
        let tee = self
            .tee
            .and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok());
        let out = read(Box::new(child.stdout.take().unwrap()), tee);
        let err = read(Box::new(child.stderr.take().unwrap()), None);

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() > deadline => {
                    crate::platform::kill(pid);
                    let _ = child.wait();
                    break Err(Error::msg(format!(
                        "{what} : pas de réponse au bout de {} s",
                        self.timeout.as_secs()
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => break Err(e.into()),
            }
        };
        // Fin du processus : ce qui reste de son groupe (nœuds MSBuild, serveurs de build…) est
        // tué, sinon il survit au tour et s'accumule.
        crate::platform::kill(pid);
        let cancelled = self.cancel.is_some_and(Cancel::finished);
        let status = status?;
        if cancelled && !status.success() {
            return Err(Error::msg("annulé"));
        }
        Ok(Finished {
            success: status.success(),
            code: status.code(),
            stdout: collect(out),
            stderr: collect(err),
        })
    }
}

type Reader = (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);

/// Sortie d'un fil de lecture ; si un orphelin hors du groupe garde le tube ouvert, on
/// n'attend que [`READER_GRACE`] et on rend ce qui a été lu.
fn collect((buf, wait): Reader) -> String {
    let _ = wait.recv_timeout(READER_GRACE);
    let bytes = buf.lock().unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tee_copies_stdout_while_running() {
        let file = std::env::temp_dir().join(format!("ideuh-tee-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "avant\n").unwrap();
        let f = Run::new("t", Duration::from_secs(5))
            .tee(Some(&file))
            .finish(sh("echo un; echo deux >&2; echo trois"))
            .unwrap();
        assert_eq!(f.stdout, "un\ntrois\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "avant\nun\ntrois\n");
        std::fs::remove_file(file).unwrap();
    }

    fn sh(script: &str) -> Command {
        let mut cmd = crate::platform::sh();
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn appimage_env_is_removed_for_children() {
        let app = "/tmp/.mount_ideuhX";
        let env = |k: &str| {
            Some(match k {
                "PATH" => format!("{app}/usr/bin/:{app}/bin/:/home/u/.cargo/bin:/usr/bin"),
                "PYTHONHOME" => format!("{app}/usr/"),
                "PERLLIB" => format!("{app}/usr/share/perl5/:"),
                "XDG_DATA_DIRS" => format!("{app}/usr/share/:/usr/share:/usr/local/share"),
                "LD_LIBRARY_PATH" => format!("{app}/usr/lib/:/opt/cuda/lib64"),
                _ => return None,
            })
        };
        let fixes = appimage_fixes(Some(app), env);
        let get = |k: &str| fixes.iter().find(|(v, _)| *v == k).map(|(_, v)| v.clone());
        assert_eq!(get("PATH"), Some(Some("/home/u/.cargo/bin:/usr/bin".into())));
        assert_eq!(get("PYTHONHOME"), Some(None));
        assert_eq!(get("PERLLIB"), Some(None));
        assert_eq!(get("XDG_DATA_DIRS"), Some(Some("/usr/share:/usr/local/share".into())));
        assert_eq!(get("LD_LIBRARY_PATH"), Some(Some("/opt/cuda/lib64".into())));
        assert_eq!(get("APPIMAGE"), Some(None));
        assert_eq!(get("PYTHONPATH"), None, "absente : rien à faire");
        assert!(
            appimage_fixes(None, env).is_empty(),
            "hors AppImage : environnement intact"
        );
    }

    #[test]
    fn captures_output_and_stdin() {
        let out = Run::new("cat", Duration::from_secs(5))
            .stdin(b"bonjour")
            .exec(sh("cat"))
            .unwrap();
        assert_eq!(out.stdout, "bonjour");
    }

    #[test]
    fn failure_reports_last_lines() {
        let err = Run::new("essai", Duration::from_secs(5))
            .exec(sh("echo début >&2; echo erreur finale >&2; exit 3"))
            .err()
            .unwrap()
            .to_string();
        assert!(err.starts_with("essai : "), "{err}");
        assert!(err.ends_with("erreur finale"), "{err}");
    }

    #[test]
    fn finish_keeps_failures() {
        let f = Run::new("essai", Duration::from_secs(5))
            .finish(sh("echo sortie; echo erreur >&2; exit 3"))
            .unwrap();
        assert!(!f.success);
        assert_eq!(f.code, Some(3));
        assert_eq!((f.stdout.as_str(), f.stderr.as_str()), ("sortie\n", "erreur\n"));
    }

    #[test]
    fn timeout_kills_the_group() {
        let started = Instant::now();
        let err = Run::new("lent", Duration::from_millis(300))
            .exec(sh("sleep 5 & sleep 5"))
            .err()
            .unwrap();
        assert!(err.to_string().contains("pas de réponse"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    fn alive_matching(pattern: &str) -> bool {
        Command::new("pgrep")
            .args(["-f", pattern])
            .stdout(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    #[test]
    fn finish_kills_detached_children() {
        let marker = format!("301.{}", uuid::Uuid::new_v4().as_u128() % 100000);
        let started = Instant::now();
        let f = Run::new("orphelin", Duration::from_secs(20))
            .finish(sh(&format!("sleep {marker} & echo fini")))
            .unwrap();
        assert!(f.success);
        assert_eq!(f.stdout, "fini\n");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive_matching(&format!("sleep {marker}")), "orphelin encore en vie");
    }

    #[test]
    fn cancel_from_another_thread() {
        static CANCEL: Cancel = Cancel::new();
        let handle = std::thread::spawn(|| {
            Run::new("long", Duration::from_secs(10))
                .cancel(&CANCEL)
                .exec(sh("sleep 5"))
        });
        std::thread::sleep(Duration::from_millis(300));
        CANCEL.cancel();
        assert_eq!(handle.join().unwrap().err().unwrap().to_string(), "annulé");
        // Sans processus en cours, annuler ne fait rien.
        CANCEL.cancel();
    }

    #[test]
    fn strips_parent_session_vars() {
        let mut cmd = sh("echo \"[$CLAUDECODE][$HOME]\"");
        cmd.env("CLAUDECODE", "1");
        child_env(&mut cmd);
        let out = Run::new("env", Duration::from_secs(5)).exec(cmd).unwrap();
        assert!(out.stdout.starts_with("[]["), "{}", out.stdout);
    }
}

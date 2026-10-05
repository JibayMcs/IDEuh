//! Lancement des processus courts (git, claude -p, claude mcp list…) : sans terminal de
//! contrôle, avec délai maximal, entrée standard et sortie capturées, annulables.
//! Les processus longs ont leur propre gestion (PTY : pty.rs, serveurs de langage : lsp.rs).

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Mutex;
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

/// Retire les variables d'une session Claude parente.
pub fn without_parent_session(cmd: &mut Command) -> &mut Command {
    for var in PARENT_SESSION_VARS {
        cmd.env_remove(var);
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
            kill_group(pid, libc::SIGTERM);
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

fn kill_group(pid: u32, signal: i32) {
    // SAFETY: simple appel système ; le processus est chef de son groupe (setsid).
    unsafe { libc::kill(-(pid as i32), signal) };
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
}

impl<'a> Run<'a> {
    pub fn new(what: &'a str, timeout: Duration) -> Self {
        Self {
            what,
            timeout,
            stdin: None,
            cancel: None,
        }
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
    pub fn finish(self, mut cmd: Command) -> Result<Finished> {
        let what = self.what;
        cmd.stdin(if self.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        // SAFETY: setsid est sûr entre fork et exec (aucune allocation).
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd
            .spawn()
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
        // Lecture en parallèle : un tube plein bloquerait le processus.
        let read = |mut r: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = r.read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).into_owned()
            })
        };
        let out = read(Box::new(child.stdout.take().unwrap()));
        let err = read(Box::new(child.stderr.take().unwrap()));

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() > deadline => {
                    kill_group(pid, libc::SIGKILL);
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
        let cancelled = self.cancel.is_some_and(Cancel::finished);
        let status = status?;
        if cancelled && !status.success() {
            return Err(Error::msg("annulé"));
        }
        Ok(Finished {
            success: status.success(),
            code: status.code(),
            stdout: out.join().unwrap_or_default(),
            stderr: err.join().unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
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
        without_parent_session(&mut cmd);
        let out = Run::new("env", Duration::from_secs(5)).exec(cmd).unwrap();
        assert!(out.stdout.starts_with("[]["), "{}", out.stdout);
    }
}

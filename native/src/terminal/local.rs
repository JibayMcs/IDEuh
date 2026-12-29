//! Pseudo-terminal du prototype : portable-pty directement, sans le cœur d'IDEuh.
//!
//! Trois fils : lecture (alimente l'émulateur), écriture (garde l'ordre des frappes sans jamais
//! bloquer l'interface) et attente de la fin du programme (sous ConPTY, la lecture ne se
//! termine pas d'elle-même).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context as _, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, native_pty_system};
use smol::channel::Receiver;

use super::session::{GridSize, Msg, Pty, Session, Setup};

struct LocalPty {
    input: mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

impl Pty for LocalPty {
    fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }

    fn resize(&self, size: GridSize) {
        if let Ok(master) = self.master.lock() {
            let _ = master.resize(size.pty());
        }
    }

    fn kill(&self) {
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
    }
}

pub fn spawn(mut command: CommandBuilder, setup: Setup) -> Result<(Session, Receiver<Msg>)> {
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "ideuh");
    if let Ok(cwd) = std::env::current_dir() {
        command.cwd(cwd);
    }

    let pair = native_pty_system()
        .openpty(setup.size.pty())
        .context("ouverture du pseudo-terminal")?;
    let mut child = pair
        .slave
        .spawn_command(command)
        .context("lancement impossible")?;
    // Sans cela la lecture ne verrait jamais la fin du programme.
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;

    let (input, input_rx) = mpsc::channel::<Vec<u8>>();
    let pty = Arc::new(LocalPty {
        input,
        killer: Mutex::new(child.clone_killer()),
        master: Mutex::new(pair.master),
    });
    let (session, feed, messages) = Session::new(pty, setup);
    let feed = Arc::new(feed);

    std::thread::Builder::new()
        .name("pty-entree".into())
        .spawn(move || {
            for data in input_rx {
                let written = writer.write_all(&data).and_then(|()| writer.flush());
                if written.is_err() {
                    break;
                }
            }
        })?;

    let output = feed.clone();
    std::thread::Builder::new()
        .name("pty-sortie".into())
        .spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                if !output.output(&buf[..n]) {
                    break;
                }
            }
        })?;

    std::thread::Builder::new()
        .name("pty-attente".into())
        .spawn(move || {
            let code = child.wait().ok().map(|status| status.exit_code());
            feed.tell(Msg::Exited(code));
        })?;

    Ok((session, messages))
}

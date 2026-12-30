//! Instance unique de la version native : un second lancement transmet sa ligne de commande à
//! l'application déjà ouverte, puis se termine.
//!
//! Deux fichiers dans le dossier de configuration (celui des onglets enregistrés, que deux
//! instances écraseraient) :
//!
//! - `native-instance.lock` : verrou exclusif du noyau, seul à faire foi. Il est rendu même après
//!   un plantage ;
//! - `native-instance.sock` : socket local où l'instance reçoit les demandes.
//!
//! Une installation Tauri 0.4.x a sa propre instance unique, sous un autre nom : les deux peuvent tourner en
//! même temps, et le bail de chaque projet (`ideuh_core::lease`) départage qui le pilote.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ideuh_core::platform::net::{UnixListener, UnixStream};
use serde::{Deserialize, Serialize};

const LOCK: &str = "native-instance.lock";
const SOCKET: &str = "native-instance.sock";
const ACK: &str = "ok";
/// Temps laissé à l'autre bout pour écrire ou lire une ligne.
const LINE_TIMEOUT: Duration = Duration::from_secs(5);

/// Ce qu'un second lancement transmet au premier.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Invocation {
    /// Ligne de commande, exécutable compris.
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

pub enum Claim {
    /// Ce processus est l'instance.
    Owner(Instance),
    /// Une instance existe et a reçu la demande.
    Forwarded,
    /// Une instance existe mais n'a pas répondu à temps.
    Unreachable,
}

/// Rendue à la destruction.
pub struct Instance {
    socket: PathBuf,
    // Après `socket` : le socket est retiré (`drop`) avant que le verrou ne soit rendu.
    _lock: File,
}

/// Devient l'instance unique de `dir`, ou transmet la ligne de commande à celle qui l'est. Les
/// demandes reçues avant [`Instance::serve`] attendent dans la file du socket.
pub fn claim(dir: &Path, args: &[String], cwd: &Path, timeout: Duration) -> io::Result<Claim> {
    std::fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK))?;
    let invocation = Invocation {
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
    };
    let deadline = Instant::now() + timeout;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                let socket = dir.join(SOCKET);
                return Ok(Claim::Owner(Instance {
                    socket,
                    _lock: lock,
                }));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(e),
        }
        // L'instance peut ne pas encore écouter (démarrage) ou se fermer : on réessaie alors, le
        // verrou d'abord.
        if forward(&dir.join(SOCKET), &invocation).is_ok() {
            return Ok(Claim::Forwarded);
        }
        if Instant::now() >= deadline {
            return Ok(Claim::Unreachable);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn forward(socket: &Path, invocation: &Invocation) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(LINE_TIMEOUT))?;
    stream.set_write_timeout(Some(LINE_TIMEOUT))?;
    writeln!(stream, "{}", serde_json::to_string(invocation)?)?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply.trim_end() == ACK {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

impl Instance {
    /// Avant de lancer le processus qui remplace celui-ci : plus aucune demande n'est reçue, mais le
    /// verrou est gardé jusqu'à la fin du processus. Le nouveau l'attend ([`claim`]) au lieu de nous
    /// transmettre sa ligne de commande et de se terminer, et n'ouvre rien que nous tenions encore
    /// (baux des projets).
    pub fn retire(self) {
        let _ = std::fs::remove_file(&self.socket);
        // Rendu par le système à la fin du processus.
        std::mem::forget(self);
    }

    /// Écoute les seconds lancements ; `handle` est appelé pour chacun, sur un fil à part.
    pub fn serve(&self, handle: impl Fn(Invocation) + Send + 'static) -> io::Result<()> {
        // Le verrou est à nous : un socket présent est celui d'une instance disparue.
        let _ = std::fs::remove_file(&self.socket);
        let listener = UnixListener::bind(&self.socket)?;
        std::thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    match receive(stream) {
                        Ok(invocation) => handle(invocation),
                        Err(e) => eprintln!("[ideuh] second lancement illisible : {e}"),
                    }
                }
            })?;
        Ok(())
    }
}

fn receive(mut stream: UnixStream) -> io::Result<Invocation> {
    stream.set_read_timeout(Some(LINE_TIMEOUT))?;
    stream.set_write_timeout(Some(LINE_TIMEOUT))?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let invocation = serde_json::from_str(&line)?;
    writeln!(stream, "{ACK}")?;
    Ok(invocation)
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const SHORT: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(10);

    fn args(folder: &str) -> Vec<String> {
        vec!["ideuh-native".into(), folder.into()]
    }

    fn owner(dir: &Path) -> Instance {
        match claim(dir, &args("a"), dir, SHORT).unwrap() {
            Claim::Owner(instance) => instance,
            Claim::Forwarded => panic!("demande transmise à une instance inexistante"),
            Claim::Unreachable => panic!("verrou tenu par personne"),
        }
    }

    #[test]
    fn a_second_launch_hands_its_folder_to_the_first() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        // Reste d'un plantage : ne gêne pas l'instance suivante.
        std::fs::write(dir.join(SOCKET), "").unwrap();
        let first = owner(dir);
        let (tx, rx) = mpsc::channel();
        first.serve(move |i| tx.send(i).unwrap()).unwrap();

        let second = claim(dir, &args("projet"), Path::new("/travail"), LONG).unwrap();
        assert!(matches!(second, Claim::Forwarded));
        let expected = Invocation {
            args: args("projet"),
            cwd: "/travail".into(),
        };
        assert_eq!(rx.recv_timeout(LONG).unwrap(), expected);

        // L'instance fermée, la place est libre.
        drop(first);
        owner(dir);
    }

    /// Redémarrage : le nouveau processus attend la fin de l'ancien, puis prend sa place.
    #[test]
    fn a_retired_instance_makes_the_next_one_wait() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let first = owner(&dir);
        first
            .serve(|_| panic!("demande reçue après le retrait"))
            .unwrap();
        // Tient lieu du processus : le verrou vit aussi longtemps que ce descripteur.
        let process = first._lock.try_clone().unwrap();
        first.retire();
        let next = std::thread::spawn(move || claim(&dir, &args("a"), &dir, LONG).unwrap());
        std::thread::sleep(SHORT);
        assert!(
            !next.is_finished(),
            "place prise ou demande transmise trop tôt"
        );
        process.unlock().unwrap();
        assert!(matches!(next.join().unwrap(), Claim::Owner(_)));
    }

    #[test]
    fn a_silent_instance_is_reported() {
        let temp = tempfile::tempdir().unwrap();
        let _first = owner(temp.path());
        let second = claim(temp.path(), &args("b"), temp.path(), SHORT).unwrap();
        assert!(matches!(second, Claim::Unreachable));
    }
}

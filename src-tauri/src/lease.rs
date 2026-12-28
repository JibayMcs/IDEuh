//! Bail par projet : une seule instance (IDEuh, ou une autre application comme la future
//! version native) pilote l'orchestrateur d'un projet.
//!
//! Le bail est un verrou exclusif du noyau (`flock`, `LockFileEx` sous Windows) sur
//! `.ideuh/lease.lock`, pris à l'ouverture du projet et tenu tant que l'instance l'a ouvert (ou
//! qu'elle y mène encore un graphe). Le noyau le libère si l'instance plante. Le fichier contient
//! `{"pid":…,"app":"…"}` pour afficher qui le tient : ce contenu peut dater d'un ancien détenteur,
//! seul le verrou fait foi. Le fichier n'est jamais supprimé (deux instances pourraient alors
//! verrouiller deux fichiers différents).
//!
//! Une instance sans le bail ouvre le projet normalement, mais son orchestrateur est en lecture
//! seule : voir [`ensure`] et [`hold`]. Elle reprend le bail dès qu'il se libère, à la prochaine
//! action d'orchestration ou par la surveillance périodique ([`watch`]).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::platform::Canonicalize;

/// Nom inscrit dans le fichier du bail par cette application.
pub const APP_NAME: &str = "IDEuh";
const LEASE_FILE: &str = "lease.lock";
/// Période de la surveillance : reprise d'un bail libéré, abandon de ceux devenus inutiles.
const PERIOD: Duration = Duration::from_secs(2);

/// Qui tient le bail d'un projet (`pid` à 0 : inconnu, fichier pas encore écrit).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub app: String,
}

impl Holder {
    /// Message de refus des actions d'orchestration.
    pub fn refusal(&self) -> String {
        let mut who = Vec::new();
        if !self.app.is_empty() && self.app != APP_NAME {
            who.push(self.app.clone());
        }
        if self.pid != 0 {
            who.push(format!("PID {}", self.pid));
        }
        let who = if who.is_empty() {
            String::new()
        } else {
            format!(" ({})", who.join(", "))
        };
        format!(
            "projet piloté par une autre instance d'IDEuh{who} : orchestrateur en lecture seule sur ce projet. \
             Faites l'action depuis cette instance, ou fermez-y le projet."
        )
    }
}

/// Bail tenu : rendu à la destruction.
#[derive(Debug)]
pub struct Lease {
    file: File,
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Déverrouillage explicite : un descripteur dupliqué par un `fork` en cours le
        // garderait sinon jusqu'à son `exec`.
        let _ = unlock(&self.file);
    }
}

/// Résultat d'une prise de bail.
#[derive(Debug)]
pub enum Acquired {
    Mine(Lease),
    Held(Holder),
}

fn lease_file(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join(LEASE_FILE)
}

impl Lease {
    /// Prend le bail du projet `root` au nom de `app`, sans attendre.
    pub fn try_acquire(root: &Path, app: &str) -> Result<Acquired> {
        crate::tasks::ensure_state_dir(root)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lease_file(root))?;
        if !lock(&file)? {
            return Ok(Acquired::Held(holder_written(root).unwrap_or_default()));
        }
        let me = Holder {
            pid: std::process::id(),
            app: app.to_string(),
        };
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(serde_json::to_string(&me)?.as_bytes())?;
        file.flush()?;
        Ok(Acquired::Mine(Lease { file }))
    }
}

/// Dernier détenteur inscrit dans le fichier, qu'il tienne encore le bail ou non. Sans prise de
/// verrou : lisible par un processus qui ne doit surtout pas le disputer (serveur MCP).
pub fn holder_written(root: &Path) -> Option<Holder> {
    let mut text = String::new();
    File::open(lease_file(root)).ok()?.read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(unix)]
fn lock(file: &File) -> io::Result<bool> {
    // `flock` sous Linux.
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(unix)]
fn unlock(file: &File) -> io::Result<()> {
    file.unlock()
}

/// Sous Windows les verrous sont obligatoires : un verrou sur tout le fichier empêcherait les
/// autres instances de lire le détenteur. Un seul octet est donc verrouillé, loin après le
/// contenu.
#[cfg(windows)]
const LOCK_OFFSET_HIGH: u32 = 0x4000_0000;

#[cfg(windows)]
fn overlapped() -> windows_sys::Win32::System::IO::OVERLAPPED {
    // SAFETY: structure C sans invariant, la valeur nulle est valide.
    let mut o: windows_sys::Win32::System::IO::OVERLAPPED = unsafe { std::mem::zeroed() };
    o.Anonymous.Anonymous.OffsetHigh = LOCK_OFFSET_HIGH;
    o
}

#[cfg(windows)]
fn lock(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx};
    let mut o = overlapped();
    // SAFETY: descripteur ouvert le temps de l'appel, `o` valide ; l'appel ne bloque pas.
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle() as _,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut o,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(e)
    }
}

#[cfg(windows)]
fn unlock(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    let mut o = overlapped();
    // SAFETY: descripteur ouvert le temps de l'appel, `o` valide.
    let ok = unsafe { UnlockFileEx(file.as_raw_handle() as _, 0, 1, 0, &mut o) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

// ---------------------------------------------------------------------------
// Baux de cette instance
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Registry {
    held: HashMap<PathBuf, Lease>,
    /// Projets dont le bail a été refusé : le prendre ensuite est une reprise.
    refused: HashSet<PathBuf>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(root: &Path) -> PathBuf {
    root.canonical().unwrap_or_else(|_| root.to_path_buf())
}

/// Tient ou prend le bail du projet. `Err` : une autre instance le tient.
///
/// À la reprise d'un bail d'abord refusé, les graphes laissés « en cours » par l'ancien
/// détenteur sont remis en pause avant que quiconque n'agisse (le verrou du registre est tenu).
fn take(root: &Path) -> std::result::Result<(), Holder> {
    // Projet disparu : rien à protéger, et le dossier ne doit pas être recréé.
    if !root.is_dir() {
        return Ok(());
    }
    let key = key(root);
    let mut reg = registry();
    if reg.held.contains_key(&key) {
        // Le dossier `.ideuh` a pu être supprimé puis recréé : l'ancien verrou ne protège plus.
        if lease_file(&key).exists() {
            return Ok(());
        }
        reg.held.remove(&key);
    }
    match Lease::try_acquire(&key, APP_NAME) {
        Ok(Acquired::Mine(lease)) => {
            reg.held.insert(key.clone(), lease);
            if reg.refused.remove(&key)
                && let Err(e) = crate::scheduler::recover_held(root)
            {
                eprintln!("[ideuh] reprise de {} : {e}", root.display());
            }
            Ok(())
        }
        Ok(Acquired::Held(holder)) => {
            reg.refused.insert(key);
            Err(holder)
        }
        // Système de fichiers sans verrous, dossier en lecture seule… : on ne sait rien d'une
        // autre instance, le projet reste pilotable comme avant le bail.
        Err(e) => {
            eprintln!("[ideuh] bail de {} indisponible : {e}", root.display());
            Ok(())
        }
    }
}

/// Cette instance pilote-t-elle le projet ? Prend le bail s'il est libre.
pub fn hold(root: &Path) -> bool {
    take(root).is_ok()
}

/// Détenteur d'un projet que cette instance ne pilote pas (`None` : elle le pilote).
pub fn other(root: &Path) -> Option<Holder> {
    take(root).err()
}

/// Refuse une action d'orchestration sur un projet piloté par une autre instance.
pub fn ensure(root: &Path) -> Result<()> {
    take(root).map_err(|h| Error::msg(h.refusal()))
}

fn release(key: &Path) {
    let mut reg = registry();
    reg.held.remove(key);
    reg.refused.remove(key);
}

/// Rend les baux des projets qui ne sont plus ouverts et où plus rien ne tourne.
pub fn release_closed(open: &[PathBuf]) {
    let open: HashSet<PathBuf> = open.iter().map(|r| key(r)).collect();
    let closed: Vec<PathBuf> = {
        let reg = registry();
        reg.held
            .keys()
            .chain(reg.refused.iter())
            .filter(|k| !open.contains(*k))
            .cloned()
            .collect()
    };
    for root in closed {
        // Onglet fermé : ses graphes continuent, le bail reste tant qu'ils travaillent.
        if !crate::scheduler::has_activity(&root) && !crate::integration::is_processing(&root) {
            release(&root);
        }
    }
}

/// Surveillance périodique : reprend le bail libéré d'un projet ouvert, rend les baux devenus
/// inutiles et prévient l'interface (`lease:changed`) de tout changement.
pub fn watch(app: AppHandle) {
    std::thread::spawn(move || {
        let mut known: HashMap<PathBuf, Option<Holder>> = HashMap::new();
        loop {
            std::thread::sleep(PERIOD);
            let open = crate::tabs::roots(&app);
            release_closed(&open);
            known.retain(|r, _| open.contains(r));
            for root in open {
                let now = other(&root);
                let before = known.insert(root.clone(), now.clone());
                if before.as_ref() != Some(&now) {
                    crate::tabs::emit_project(&app, &root, "lease:changed", now);
                }
            }
        }
    });
}

/// Détenteur du projet quand ce n'est pas cette instance (bandeau de l'interface).
#[tauri::command]
pub async fn project_lease(root: String, app: AppHandle) -> Result<Option<Holder>> {
    let root = crate::guard::check(&app, &root)?;
    blocking(move || Ok(other(&root))).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-lease-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// Rend le bail que cette instance a pris pour préparer un test.
    pub(crate) fn forget(root: &Path) {
        release(&key(root));
    }

    /// Une autre « instance » : un second descripteur verrouillé, comme un autre processus.
    pub(crate) fn other_instance(root: &Path) -> Lease {
        match Lease::try_acquire(root, "ideuh-native").unwrap() {
            Acquired::Mine(lease) => lease,
            Acquired::Held(h) => panic!("bail déjà tenu : {h:?}"),
        }
    }

    #[test]
    fn second_instance_waits_for_the_release() {
        let root = temp();
        let first = other_instance(&root);
        let Acquired::Held(holder) = Lease::try_acquire(&root, APP_NAME).unwrap() else {
            panic!("deux détenteurs");
        };
        assert_eq!(holder.pid, std::process::id());
        assert_eq!(holder.app, "ideuh-native");
        assert!(!hold(&root));
        let message = ensure(&root).unwrap_err().to_string();
        assert!(
            message.contains("autre instance") && message.contains("PID"),
            "{message}"
        );
        // Fermeture ou plantage : le noyau libère le verrou, le contenu du fichier reste.
        drop(first);
        assert!(hold(&root));
        assert_eq!(other(&root), None);
        assert_eq!(holder_written(&root).unwrap().app, APP_NAME);
        assert!(matches!(
            Lease::try_acquire(&root, "ideuh-native").unwrap(),
            Acquired::Held(_)
        ));
        // Projet fermé, rien ne tourne : le bail est rendu.
        forget(&root);
        drop(other_instance(&root));
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn missing_project_is_not_recreated() {
        let root = temp().join("disparu");
        assert!(hold(&root));
        assert!(!root.exists());
        crate::test_util::remove_dir(root.parent().unwrap());
    }
}

//! Bail par projet : une seule instance (IDEuh, ou une autre application comme la future
//! version native) pilote l'orchestrateur d'un projet.
//!
//! Le bail est un verrou exclusif du noyau (`flock`, `LockFileEx` sous Windows) sur
//! `.ideuh/lease.lock`, tenu tant que l'instance a le projet ouvert (ou qu'elle y mène encore un
//! graphe).
//!
//! **Ouvrir un projet n'y crée rien.** Le bail n'est pris à l'ouverture (et par la surveillance)
//! que si `.ideuh/` existe déjà ; sinon il est pris, et le dossier créé, au premier acte
//! d'orchestration ([`ensure`]). Aucun double pilotage possible : toute action passe par
//! `ensure`, et le verrou du noyau départage deux premiers actes simultanés. Le verrou reste
//! dans le projet plutôt que dans le dossier de données de l'application : celui-ci dépend de
//! l'utilisateur et de l'environnement (`XDG_DATA_HOME`, bac à sable), deux instances pourraient
//! alors verrouiller deux fichiers différents. La version native prend le même fichier.
//!
//! **Pas de libération sous les pieds d'une action.** [`ensure`] et [`pin`] rendent un [`Pin`] :
//! tant qu'il vit, le bail n'est pas rendu. La libération ([`release_closed`]) vérifie les
//! `Pin` et l'activité (graphes, file d'intégration) puis libère sous un même verrou du
//! registre. Une action démarre donc son fil et l'enregistre avant de lâcher son `Pin`. Le noyau le libère si l'instance plante. Le fichier contient
//! `{"pid":…,"app":"…"}` pour afficher qui le tient : ce contenu peut dater d'un ancien détenteur,
//! seul le verrou fait foi. Le fichier n'est jamais supprimé (deux instances pourraient alors
//! verrouiller deux fichiers différents).
//!
//! Une instance sans le bail ouvre le projet normalement, mais son orchestrateur est en lecture
//! seule : voir [`ensure`] et [`pin`]. Elle reprend le bail dès qu'il se libère, à la prochaine
//! action d'orchestration ou par la surveillance périodique ([`watch`]).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::{Core, ProjectEvent};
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

/// Identité d'un fichier sur le disque (périphérique, numéro d'inode ou d'index) : deux chemins
/// de même identité désignent le même fichier, même après une suppression et une recréation.
type FileId = (u64, u64);

#[cfg(unix)]
fn file_id(file: &File) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn file_id(file: &File) -> io::Result<FileId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: descripteur ouvert le temps de l'appel, `info` valide.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}

/// Le fichier `.ideuh/lease.lock` actuel est-il celui que `lease` tient ? Non s'il a été supprimé
/// puis recréé (par une autre instance, par exemple) : le verrou tenu porte alors sur l'ancien.
fn is_current(root: &Path, lease: &Lease) -> bool {
    match (
        File::open(lease_file(root)).and_then(|f| file_id(&f)),
        file_id(&lease.file),
    ) {
        (Ok(now), Ok(mine)) => now == mine,
        _ => false,
    }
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
    /// Actions en cours par projet (nombre de [`Pin`] vivants) : leur bail n'est pas rendu.
    pins: HashMap<PathBuf, usize>,
    /// Projets dont le bail a été refusé : le prendre ensuite est une reprise.
    refused: HashSet<PathBuf>,
    /// Projets dont la dernière prise a échoué pour une autre raison que « déjà pris » : ils restent
    /// pilotables sans protection, l'interface doit le dire.
    unavailable: HashMap<PathBuf, String>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(root: &Path) -> PathBuf {
    root.canonical().unwrap_or_else(|_| root.to_path_buf())
}

/// Retient le bail d'un projet le temps d'une action : il n'est pas rendu tant que ce garde vit.
#[derive(Debug)]
#[must_use = "le bail n'est retenu que tant que le garde vit : `let _lease = …`"]
pub struct Pin(Option<PathBuf>);

impl Drop for Pin {
    fn drop(&mut self) {
        let Some(key) = self.0.take() else { return };
        let mut reg = registry();
        if let Some(n) = reg.pins.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                reg.pins.remove(&key);
            }
        }
    }
}

impl Registry {
    fn pin(&mut self, key: PathBuf) -> Pin {
        *self.pins.entry(key.clone()).or_default() += 1;
        Pin(Some(key))
    }
}

/// Retient et, au besoin, prend le bail du projet. `Err` : une autre instance le tient.
///
/// `create` : acte d'orchestration, `.ideuh/` est créé s'il manque. Sinon (ouverture,
/// surveillance, lecture), un projet sans `.ideuh/` reste intact : personne ne peut y tenir de
/// bail, il n'y a rien à disputer.
///
/// À la reprise d'un bail d'abord refusé, les graphes laissés « en cours » par l'ancien
/// détenteur sont remis en pause avant que quiconque n'agisse (le verrou du registre est tenu).
///
/// Se prend avant le plan d'un graphe, jamais sous lui : voir `scheduler::with_plan`.
fn take(root: &Path, create: bool) -> std::result::Result<Pin, Holder> {
    #[cfg(test)]
    crate::scheduler::assert_outside_plan("prise du bail");
    // Projet disparu : rien à protéger, et le dossier ne doit pas être recréé.
    if !root.is_dir() {
        return Ok(Pin(None));
    }
    let key = key(root);
    let mut reg = registry();
    let current = reg.held.get(&key).map(|lease| is_current(&key, lease));
    if let Some(current) = current {
        // Le dossier `.ideuh` a pu être supprimé puis recréé : le verrou tenu porte alors sur
        // l'ancien fichier, qui ne protège plus rien. On le rend et on reprend le bail.
        if current {
            return Ok(reg.pin(key));
        }
        reg.held.remove(&key);
    }
    if !create && !key.join(crate::tasks::STATE_DIR).is_dir() {
        return Ok(reg.pin(key));
    }
    match Lease::try_acquire(&key, APP_NAME) {
        Ok(Acquired::Mine(lease)) => {
            reg.unavailable.remove(&key);
            reg.held.insert(key.clone(), lease);
            if reg.refused.remove(&key)
                && let Err(e) = crate::scheduler::recover_held(root)
            {
                eprintln!("[ideuh] reprise de {} : {e}", root.display());
            }
            Ok(reg.pin(key))
        }
        Ok(Acquired::Held(holder)) => {
            reg.unavailable.remove(&key);
            reg.refused.insert(key);
            Err(holder)
        }
        // Système de fichiers sans verrous, dossier en lecture seule… : on ne sait rien d'une
        // autre instance, le projet reste pilotable comme avant le bail, et l'interface le signale.
        Err(e) => {
            eprintln!("[ideuh] bail de {} indisponible : {e}", root.display());
            reg.unavailable.insert(key.clone(), e.to_string());
            Ok(reg.pin(key))
        }
    }
}

/// Retient le bail sans rien créer dans le projet (ménage, reprise, lectures qui écrivent).
/// `None` : une autre instance pilote le projet.
pub fn pin(root: &Path) -> Option<Pin> {
    take(root, false).ok()
}

/// Détenteur d'un projet que cette instance ne pilote pas (`None` : elle le pilote, ou personne).
/// Prend le bail s'il est libre et que `.ideuh/` existe.
pub fn other(root: &Path) -> Option<Holder> {
    take(root, false).err()
}

/// Acte d'orchestration : refusé sur un projet piloté par une autre instance, sinon le bail est
/// pris et retenu tant que le [`Pin`] vit.
pub fn ensure(root: &Path) -> Result<Pin> {
    take(root, true).map_err(|h| Error::msg(h.refusal()))
}

/// Rend les baux des projets qui ne sont plus ouverts et où plus rien ne tourne.
pub fn release_closed(open: &[PathBuf]) {
    release_idle(open, |root| {
        crate::scheduler::has_activity(root) || crate::integration::is_processing(root)
    });
}

/// [`release_closed`] avec le contrôle d'activité donné (les tests s'y intercalent). Contrôle et
/// libération se font sous le verrou du registre : aucune prise de bail entre les deux. `busy` ne
/// doit donc pas rappeler ce module.
fn release_idle(open: &[PathBuf], busy: impl Fn(&Path) -> bool) {
    let open: HashSet<PathBuf> = open.iter().map(|r| key(r)).collect();
    let mut reg = registry();
    let closed: Vec<PathBuf> = reg
        .held
        .keys()
        .chain(reg.refused.iter())
        .filter(|k| !open.contains(*k))
        .cloned()
        .collect();
    for root in closed {
        // Onglet fermé : ses graphes continuent, le bail reste tant qu'ils travaillent.
        if !reg.pins.contains_key(&root) && !busy(&root) {
            reg.held.remove(&root);
            reg.refused.remove(&root);
            reg.unavailable.remove(&root);
        }
    }
}

/// Raison pour laquelle le bail n'a pas pu être pris (verrou impossible, erreur d'E/S) : le projet
/// reste pilotable sans protection contre une autre instance. `None` : pris, ou jamais tenté.
pub fn unavailable(root: &Path) -> Option<String> {
    registry().unavailable.get(&key(root)).cloned()
}

/// Surveillance périodique : reprend le bail libéré d'un projet ouvert, rend les baux devenus
/// inutiles et prévient l'interface (`lease:changed`, `lease:warning`) de tout changement.
pub fn watch(core: Core) {
    std::thread::spawn(move || {
        let mut known: HashMap<PathBuf, Option<Holder>> = HashMap::new();
        let mut warned: HashMap<PathBuf, Option<String>> = HashMap::new();
        loop {
            std::thread::sleep(PERIOD);
            let open = crate::tabs::roots(&core);
            release_closed(&open);
            known.retain(|r, _| open.contains(r));
            warned.retain(|r, _| open.contains(r));
            for root in open {
                let now = other(&root);
                let before = known.insert(root.clone(), now.clone());
                if before.as_ref() != Some(&now) {
                    crate::tabs::emit_project(&core, &root, ProjectEvent::LeaseChanged(now));
                }
                let warning = unavailable(&root);
                let before = warned.insert(root.clone(), warning.clone());
                if before.as_ref() != Some(&warning) {
                    crate::tabs::emit_project(&core, &root, ProjectEvent::LeaseWarning(warning));
                }
            }
        }
    });
}

/// Détenteur du projet quand ce n'est pas cette instance (bandeau de l'interface).
pub async fn project_lease(core: &Core, root: &str) -> Result<Option<Holder>> {
    let root = crate::guard::check(core, root)?;
    blocking(move || Ok(other(&root))).await
}

/// Raison pour laquelle le bail du projet n'a pas pu être pris (bandeau de l'interface).
pub async fn project_lease_warning(core: &Core, root: &str) -> Result<Option<String>> {
    let root = crate::guard::check(core, root)?;
    blocking(move || Ok(unavailable(&root))).await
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
        let key = key(root);
        let mut reg = registry();
        reg.held.remove(&key);
        reg.refused.remove(&key);
    }

    /// Libère `root` seul comme s'il était fermé : les autres tests gardent leurs baux.
    fn close(root: &Path, busy: impl Fn() -> bool) {
        let root = key(root);
        release_idle(&[], |r| r != root || busy());
    }

    fn held_by_me(root: &Path) -> bool {
        matches!(Lease::try_acquire(root, "ideuh-native").unwrap(), Acquired::Held(_))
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
        assert!(pin(&root).is_none());
        let message = ensure(&root).unwrap_err().to_string();
        assert!(
            message.contains("autre instance") && message.contains("PID"),
            "{message}"
        );
        // Fermeture ou plantage : le noyau libère le verrou, le contenu du fichier reste.
        drop(first);
        assert!(pin(&root).is_some());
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
        assert!(pin(&root).is_some());
        let _lease = ensure(&root).unwrap();
        assert!(!root.exists());
        crate::test_util::remove_dir(root.parent().unwrap());
    }

    /// Un projet sans `.ideuh` reste intact tant que rien n'est orchestré ; le premier acte crée
    /// le dossier et le bail, qui exclut alors l'autre instance.
    #[test]
    fn lease_is_created_by_the_first_orchestration_only() {
        let root = temp();
        assert!(pin(&root).is_some());
        assert_eq!(other(&root), None);
        assert!(!root.join(".ideuh").exists());
        let lease = ensure(&root).unwrap();
        assert!(held_by_me(&root));
        drop(lease);
        forget(&root);
        // Premier acte de l'autre instance : vu sans avoir rien créé ici.
        std::fs::remove_dir_all(root.join(".ideuh")).unwrap();
        assert_eq!(other(&root), None);
        let theirs = other_instance(&root);
        assert_eq!(other(&root).unwrap().app, "ideuh-native");
        assert!(ensure(&root).is_err());
        drop(theirs);
        forget(&root);
        crate::test_util::remove_dir(root);
    }

    /// Fenêtre entre la prise du bail et le démarrage du graphe : le projet est fermé avant que
    /// l'activité soit enregistrée. Le `Pin` retient le bail.
    #[test]
    fn pinned_lease_is_not_released() {
        let root = temp();
        let lease = ensure(&root).unwrap();
        close(&root, || false);
        assert!(held_by_me(&root), "bail rendu pendant une action");
        drop(lease);
        close(&root, || false);
        drop(other_instance(&root));
        crate::test_util::remove_dir(root);
    }

    /// Un graphe démarre entre le contrôle d'activité et la libération : il attend la fin de la
    /// libération puis reprend le bail, il ne tourne jamais sans.
    #[test]
    fn graph_starting_during_release_keeps_the_lease() {
        use std::sync::mpsc;
        let root = key(&temp());
        drop(ensure(&root).unwrap());
        let (started, has_started) = mpsc::channel();
        let graph = std::cell::RefCell::new(None);
        close(&root, || {
            let (r, started) = (root.clone(), started.clone());
            let (hold_tx, hold_rx) = mpsc::channel::<()>();
            *graph.borrow_mut() = Some((
                std::thread::spawn(move || {
                    let lease = ensure(&r).unwrap();
                    let running = crate::scheduler::test_running(&r);
                    drop(lease);
                    started.send(()).unwrap();
                    let _ = hold_rx.recv();
                    drop(running);
                }),
                hold_tx,
            ));
            // Le graphe ne peut pas démarrer tant que la libération n'est pas finie.
            assert!(has_started.recv_timeout(Duration::from_millis(200)).is_err());
            false
        });
        has_started.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(crate::scheduler::has_activity(&root));
        assert!(held_by_me(&root), "graphe en cours sans bail");
        // Projet toujours fermé : le graphe en cours garde le bail.
        close(&root, || crate::scheduler::has_activity(&root));
        assert!(held_by_me(&root));
        let (thread, hold_tx) = graph.into_inner().unwrap();
        drop(hold_tx);
        thread.join().unwrap();
        forget(&root);
        crate::test_util::remove_dir(root);
    }

    /// `.ideuh` supprimé puis recréé par une autre instance, qui y prend son propre verrou : le
    /// bail gardé porte sur l'ancien fichier, il ne doit plus être considéré comme tenu.
    #[test]
    fn recreated_lease_file_is_not_trusted() {
        let root = temp();
        let mine = ensure(&root).unwrap();
        std::fs::remove_dir_all(root.join(".ideuh")).unwrap();
        let theirs = other_instance(&root);
        assert!(pin(&root).is_none(), "bail gardé sur un fichier remplacé");
        assert!(
            ensure(&root).is_err(),
            "acte accepté pendant que l'autre instance pilote"
        );
        drop(theirs);
        // L'autre instance partie, le bail est repris sur le fichier actuel.
        assert!(pin(&root).is_some());
        assert_eq!(holder_written(&root).unwrap().app, APP_NAME);
        drop(mine);
        forget(&root);
        crate::test_util::remove_dir(root);
    }

    /// Prise impossible (`.ideuh` est un fichier) : le projet reste pilotable, l'interface en est
    /// prévenue ; une prise réussie ensuite efface l'avertissement.
    #[test]
    fn lease_error_is_reported_until_a_later_take() {
        let root = temp();
        std::fs::write(root.join(".ideuh"), "pas un dossier").unwrap();
        let mine = ensure(&root).unwrap();
        assert!(unavailable(&root).is_some(), "erreur de bail non signalée");
        drop(mine);
        std::fs::remove_file(root.join(".ideuh")).unwrap();
        drop(ensure(&root).unwrap());
        assert_eq!(unavailable(&root), None);
        forget(&root);
        crate::test_util::remove_dir(root);
    }
}

//! Ressources des gates partagées par toute la machine : tous les graphes, worktrees, projets et
//! instances d'IDEuh de l'utilisateur passent par les mêmes fichiers de verrou, dans
//! `$XDG_RUNTIME_DIR/ideuh/resources/`, sinon `/run/user/<uid>/ideuh/resources/`, sinon
//! `/tmp/ideuh-<uid>/resources/` (dossier privé, 0700, propriétaire vérifié). Sous Unix, ce dossier
//! ne dépend pas du cache : une instance à cache isolé le partage quand même. Sous Windows, il est
//! dans le dossier de cache de l'utilisateur (voir [`shared_dir`]).
//!
//! Les verrous sont ceux du noyau (`flock`, `LockFileEx` sous Windows), sur des descripteurs que
//! les gates n'héritent pas : si IDEuh meurt, ils tombent avec lui, sans verrou fantôme. Une gate
//! qui lui survit n'en perd pas pour autant ses ressources : son scope systemd porte dans sa
//! description ce qu'elle tient ([`describe`]). Au démarrage suivant, [`recover_orphans`] arrête
//! les scopes orphelins ; celui dont l'arrêt n'est pas confirmé voit ses ressources reprises et
//! gardées jusqu'à la preuve de sa fin, avec un avis visible. Sans scope (repli, Windows), rien ne
//! survit à IDEuh qui soit relié à la gate : les verrous tombent avec lui (exception validée, voir
//! le README).
//!
//! - `machine.lock` : toute gate le prend en partagé, une gate `machine_exclusive` en exclusif ;
//! - `res-<nom>.<n>.lock` : une place d'une ressource (capacité N = N places), et à côté
//!   `.cap`, la capacité déclarée par son titulaire. Quand deux projets déclarent des capacités
//!   différentes, **la plus petite s'applique** : personne n'entre au-delà de sa propre capacité,
//!   ni de celle d'un titulaire en cours ;
//! - `queue/` : un ticket verrouillé par gate en attente, numéroté. Une gate ne passe pas devant
//!   un ticket plus ancien qui veut la même ressource, et un ticket exclusif bloque tout ce qui
//!   arrive après lui, même sans ressource commune : ordre d'arrivée respecté entre processus,
//!   sans famine ;
//! - `queue.lock` : sérialise les tentatives.
//!
//! Une tentative prend tout ou rien (la machine, puis les ressources par nom trié) : un
//! titulaire n'attend jamais rien, aucun interblocage n'est possible.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Variable posée sur chaque gate : ce qu'elle tient déjà. Un IDEuh lancé par elle (tests de
/// bout en bout) ne le redemande pas, il attendrait sa propre gate indéfiniment.
pub const HELD_VAR: &str = "IDEUH_HELD_RESOURCES";
/// Nom sous lequel la barrière machine figure dans [`HELD_VAR`] ; interdit aux ressources.
pub const MACHINE: &str = "machine";
/// Capacité maximale d'une ressource.
pub const MAX_CAPACITY: usize = 64;
/// Intervalle entre deux tentatives d'une gate en attente.
const POLL: Duration = Duration::from_millis(100);
/// Intervalle de surveillance des processus qui ont survécu à l'arrêt de leur gate.
const WATCH: Duration = Duration::from_millis(500);

/// Début de tous les messages d'attente (reconnus par l'interface).
const WAIT_PREFIX: &str = "en attente d";

/// Un nom de ressource sert de nom de fichier.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name != MACHINE
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Ce qu'une gate demande avant de démarrer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Request {
    /// Toute la machine : aucune autre gate pendant la sienne.
    pub exclusive: bool,
    /// Ressources et capacité déclarée de chacune.
    pub resources: Vec<(String, usize)>,
}

/// Pourquoi une gate attend.
#[derive(Debug, Clone, PartialEq)]
pub enum Wait {
    /// Ces ressources sont prises (ou promises à une gate arrivée avant).
    Resources(Vec<String>),
    /// Gate exclusive : les autres gates doivent finir.
    Machine,
    /// Une gate exclusive occupe la machine, ou l'attend depuis plus longtemps.
    Barrier,
}

impl Wait {
    /// Nature de l'attente, dans le journal en direct.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Resources(_) => "resource",
            Self::Machine => "machine",
            Self::Barrier => "barrier",
        }
    }

    pub fn names(&self) -> String {
        match self {
            Self::Resources(names) => names.join(", "),
            Self::Machine | Self::Barrier => String::new(),
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Resources(n) if n.len() == 1 => format!("{WAIT_PREFIX}e la ressource {}", n[0]),
            Self::Resources(n) => format!("{WAIT_PREFIX}es ressources {}", n.join(", ")),
            Self::Machine => format!("{WAIT_PREFIX}e la machine entière (les autres gates doivent finir)"),
            Self::Barrier => format!("{WAIT_PREFIX}e la fin d'une gate exclusive (toute la machine)"),
        }
    }
}

/// La progression d'une vérification annonce-t-elle une attente de ressource ?
pub fn is_waiting(progress: &str) -> bool {
    progress.starts_with(WAIT_PREFIX)
}

/// Verrou d'un fichier, rendu à la destruction. Le déverrouillage explicite vaut même si un
/// processus en cours de lancement détient encore une copie du descripteur.
struct Locked(File);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Ce qu'une gate tient ; tout est rendu à la destruction.
pub struct Lease {
    _locks: Vec<Locked>,
    names: BTreeSet<String>,
}

impl Lease {
    /// Valeur de [`HELD_VAR`] pour les processus de la gate.
    pub fn held(&self) -> String {
        self.names.iter().cloned().collect::<Vec<_>>().join(",")
    }
}

/// Place d'une gate dans la file ; retirée à la destruction.
struct Ticket {
    _lock: Locked,
    path: PathBuf,
    number: u64,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.path.with_extension("info"));
        let _ = std::fs::remove_file(&self.path);
    }
}

fn open(path: &Path) -> io::Result<File> {
    // Ouvert avec O_CLOEXEC (non hérité sous Windows) : les gates ne voient pas ces verrous.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// Verrouille sans attendre ; `None` si un autre le tient.
fn try_lock(file: File, shared: bool) -> io::Result<Option<Locked>> {
    let result = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match result {
        Ok(()) => Ok(Some(Locked(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Les fichiers de verrou d'un dossier.
pub struct Pool {
    dir: PathBuf,
    /// Déjà tenu par la gate qui a lancé ce processus.
    held: BTreeSet<String>,
    /// Dossier de repli dans `/tmp` : son dossier parent doit être privé à l'utilisateur.
    private: bool,
}

/// Dossier commun à toute la machine pour cet utilisateur, et s'il est privé (repli `/tmp`). Sous
/// Windows, dans le dossier de cache (`%LOCALAPPDATA%`) : une instance qui le redirige ne partage
/// pas ses ressources avec les autres.
fn shared_dir() -> (PathBuf, bool) {
    #[cfg(unix)]
    {
        // SAFETY: getuid ne peut pas échouer.
        let uid = unsafe { libc::getuid() };
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| Some(PathBuf::from(format!("/run/user/{uid}"))).filter(|p| p.is_dir()));
        match runtime {
            Some(base) => (base.join("ideuh").join("resources"), false),
            None => (PathBuf::from(format!("/tmp/ideuh-{uid}")).join("resources"), true),
        }
    }
    #[cfg(not(unix))]
    {
        let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
        (base.join("ideuh").join("resources"), false)
    }
}

/// Crée `dir` en 0700 s'il manque, et refuse un dossier qui n'appartient pas à l'utilisateur, qui
/// est un lien, ou qui est ouvert à d'autres : un tiers pourrait y poser des verrous ou des tickets.
#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: getuid ne peut pas échouer.
    let uid = unsafe { libc::getuid() };
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} : dossier partagé non privé (propriétaire ou droits)",
            dir.display()
        )));
    }
    Ok(())
}

/// Ressources de la machine. En test, un dossier propre au processus : la suite tourne
/// elle-même dans une gate, qui tient la barrière de la vraie machine.
pub fn machine() -> &'static Pool {
    static POOL: LazyLock<Pool> = LazyLock::new(|| {
        if cfg!(test) {
            return Pool::new(std::env::temp_dir().join(format!("ideuh-test-resources-{}", std::process::id())));
        }
        let (dir, private) = shared_dir();
        let mut pool = Pool::new(dir);
        pool.private = private;
        pool.held = std::env::var(HELD_VAR)
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        pool
    });
    &POOL
}

impl Pool {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            held: BTreeSet::new(),
            private: false,
        }
    }

    /// Attend que tout ce que demande `request` soit libre et le prend. `on_wait` est prévenu
    /// quand l'attente commence puis à chaque changement de motif ; `None` : `cancelled` a
    /// demandé l'abandon.
    pub fn acquire(
        &self,
        request: &Request,
        cancelled: &dyn Fn() -> bool,
        mut on_wait: impl FnMut(&Wait),
    ) -> io::Result<Option<Lease>> {
        if self.private {
            #[cfg(unix)]
            private_dir(self.dir.parent().unwrap_or(&self.dir))?;
        }
        std::fs::create_dir_all(self.dir.join("queue"))?;
        // Déjà titulaire de la barrière machine : rien à reprendre sur elle.
        let nested = self.held.contains(MACHINE);
        let mut resources: Vec<(String, usize)> = request
            .resources
            .iter()
            .filter(|(name, _)| !self.held.contains(name))
            .cloned()
            .collect();
        resources.sort();
        resources.dedup_by(|b, a| a.0 == b.0);
        let request = Request {
            exclusive: request.exclusive && !nested,
            resources,
        };
        if nested && request.resources.is_empty() {
            return Ok(Some(Lease {
                _locks: vec![],
                names: self.held.clone(),
            }));
        }
        let mut ticket: Option<Ticket> = None;
        let mut reason = None;
        loop {
            let wait = {
                let queue = open(&self.dir.join("queue.lock"))?;
                queue.lock()?;
                let _queue = Locked(queue);
                let before = ticket.as_ref().map(|t| t.number);
                let attempt = match self.ahead(&request, before)? {
                    Some(wait) => Err(wait),
                    None => self.take(&request, nested)?,
                };
                match attempt {
                    Ok(lease) => {
                        drop(ticket.take());
                        return Ok(Some(lease));
                    }
                    Err(wait) => {
                        if ticket.is_none() {
                            ticket = Some(self.enqueue(&request)?);
                        }
                        wait
                    }
                }
            };
            if reason.as_ref() != Some(&wait) {
                on_wait(&wait);
                reason = Some(wait);
            }
            if cancelled() {
                return Ok(None);
            }
            std::thread::sleep(POLL);
            // Annulée pendant la pause : ne pas démarrer même si la place vient de se libérer.
            if cancelled() {
                return Ok(None);
            }
        }
    }

    /// Tickets des gates en attente, par numéro ; ceux d'un processus mort sont retirés.
    fn tickets(&self) -> io::Result<Vec<(u64, Request)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.dir.join("queue"))?.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "ticket") {
                continue;
            }
            let Some(number) = path.file_stem().and_then(|s| s.to_str()?.parse::<u64>().ok()) else {
                continue;
            };
            let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
                continue;
            };
            let info = path.with_extension("info");
            if try_lock(file, false)?.is_some() {
                let _ = std::fs::remove_file(&info);
                let _ = std::fs::remove_file(&path);
                continue;
            }
            // Illisible : dans le doute, il passe avant tout le monde.
            let request = std::fs::read_to_string(&info)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Request {
                    exclusive: true,
                    resources: vec![],
                });
            out.push((number, request));
        }
        out.sort_by_key(|(n, _)| *n);
        Ok(out)
    }

    /// Un ticket plus ancien que `number` (tous, sans ticket) a-t-il priorité sur `request` ?
    fn ahead(&self, request: &Request, number: Option<u64>) -> io::Result<Option<Wait>> {
        let mut wanted = BTreeSet::new();
        for (n, other) in self.tickets()? {
            if number.is_some_and(|mine| n >= mine) {
                break;
            }
            if request.exclusive {
                return Ok(Some(Wait::Machine));
            }
            if other.exclusive {
                return Ok(Some(Wait::Barrier));
            }
            for (name, _) in &request.resources {
                if other.resources.iter().any(|(o, _)| o == name) {
                    wanted.insert(name.clone());
                }
            }
        }
        Ok((!wanted.is_empty()).then(|| Wait::Resources(wanted.into_iter().collect())))
    }

    fn enqueue(&self, request: &Request) -> io::Result<Ticket> {
        let counter = self.dir.join("seq");
        let last = std::fs::read_to_string(&counter)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .unwrap_or(0);
        // Compteur perdu : on repart après les tickets présents.
        let number = last.max(self.tickets()?.last().map_or(0, |(n, _)| *n)) + 1;
        std::fs::write(&counter, number.to_string())?;
        let path = self.dir.join("queue").join(format!("{number:020}.ticket"));
        let lock = try_lock(open(&path)?, false)?.ok_or_else(|| io::Error::other("ticket déjà pris"))?;
        let ticket = Ticket {
            _lock: lock,
            path,
            number,
        };
        std::fs::write(ticket.path.with_extension("info"), serde_json::to_string(request)?)?;
        Ok(ticket)
    }

    /// Tout ou rien, sous `queue.lock`. Un échec relâche ce qui avait été pris.
    fn take(&self, request: &Request, nested: bool) -> io::Result<Result<Lease, Wait>> {
        let mut locks = Vec::new();
        let mut names = self.held.clone();
        if !nested {
            match try_lock(open(&self.dir.join("machine.lock"))?, !request.exclusive)? {
                Some(lock) => locks.push(lock),
                None if request.exclusive => return Ok(Err(Wait::Machine)),
                None => return Ok(Err(Wait::Barrier)),
            }
            names.insert(MACHINE.to_string());
        }
        let mut busy = Vec::new();
        for (name, capacity) in &request.resources {
            match self.take_slot(name, *capacity)? {
                Some(lock) => {
                    locks.push(lock);
                    names.insert(name.clone());
                }
                None => busy.push(name.clone()),
            }
        }
        Ok(if busy.is_empty() {
            Ok(Lease { _locks: locks, names })
        } else {
            Err(Wait::Resources(busy))
        })
    }

    /// Une place libre de la ressource, si le nombre de titulaires reste sous la plus petite
    /// capacité (la sienne et celles des titulaires).
    fn take_slot(&self, name: &str, capacity: usize) -> io::Result<Option<Locked>> {
        let slot = |i: usize| self.dir.join(format!("res-{name}.{i}.lock"));
        let cap = |i: usize| self.dir.join(format!("res-{name}.{i}.cap"));
        let mut limit = capacity.clamp(1, MAX_CAPACITY);
        let mut taken = 0;
        let mut free = None;
        for i in 0..MAX_CAPACITY {
            if !slot(i).exists() {
                free = free.or(Some(i));
                continue;
            }
            // Sonde : le verrou obtenu est aussitôt rendu.
            if try_lock(open(&slot(i))?, false)?.is_some() {
                free = free.or(Some(i));
                continue;
            }
            taken += 1;
            let theirs = std::fs::read_to_string(cap(i)).ok().and_then(|t| t.trim().parse().ok());
            limit = limit.min(theirs.unwrap_or(1));
        }
        let Some(i) = free.filter(|_| taken < limit) else {
            return Ok(None);
        };
        let Some(lock) = try_lock(open(&slot(i))?, false)? else {
            return Ok(None);
        };
        std::fs::write(cap(i), capacity.clamp(1, MAX_CAPACITY).to_string())?;
        Ok(Some(lock))
    }
}

/// Repère, dans la description d'un scope de gate, de la demande de ressources qui suit.
const DESCRIPTION_TAG: &str = "ressources=";

/// Description du scope d'une gate : son nom et sa demande, relue par [`described`].
pub fn describe(gate: &str, request: &Request) -> String {
    let json = serde_json::to_string(request).unwrap_or_default();
    // Le nom est assaini : la demande reste le dernier champ, et rien n'y est interprété par systemd.
    let name: String = gate
        .chars()
        .map(|c| if c.is_control() || c == '%' { ' ' } else { c })
        .collect();
    format!("Gate IDEuh « {name} », {DESCRIPTION_TAG}{json}")
}

/// Demande de ressources lue dans la description d'un scope ([`describe`]).
pub fn described(description: &str) -> Option<Request> {
    let (_, json) = description.rsplit_once(DESCRIPTION_TAG)?;
    serde_json::from_str(json.trim()).ok()
}

/// Scope d'une gate laissé par une instance disparue, que l'arrêt n'a pas terminé à coup sûr.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OrphanHold {
    pub unit: String,
    /// Ressources reprises (la machine comprise), séparées par des virgules ; la machine en
    /// exclusif si la description du scope ne les dit pas.
    pub resources: String,
}

/// Avis déjà émis, pour une fenêtre ouverte après coup.
static ORPHAN_HOLDS: std::sync::Mutex<Vec<OrphanHold>> = std::sync::Mutex::new(Vec::new());

/// Scopes orphelins dont les ressources sont encore gardées (avis de l'interface).
#[cfg(test)]
pub fn orphan_holds() -> Vec<OrphanHold> {
    ORPHAN_HOLDS.lock().unwrap().clone()
}

/// Au démarrage : arrête les scopes de gates d'une instance disparue (voir
/// [`crate::platform::clean_orphan_scopes`]) et garde les ressources de ceux dont l'arrêt n'est
/// pas confirmé jusqu'à la preuve de leur fin. `notify` reçoit un avis par scope gardé, puis
/// chaque fin de garde (`None`).
pub fn recover_orphans(notify: impl Fn(&OrphanHold, bool) + Send + Sync + 'static) {
    // Clones de relecture de sécurité d'une instance disparue (voir `security::sweep_orphans`).
    crate::security::sweep_orphans();
    let orphans = crate::platform::clean_orphan_scopes();
    for unit in &orphans.cleaned {
        eprintln!("[ideuh] scope orphelin {unit} arrêté");
    }
    hold_orphans(machine(), orphans.unconfirmed, notify);
}

/// Reprend dans `pool` les ressources de chaque scope non confirmé, en arrière-plan (elles ont
/// pu être prises entre-temps : la reprise attend son tour), et les garde jusqu'à ce que
/// `gone` du scope le dise fini. `notify(avis, gardé)` : vrai à la reprise, faux à la fin.
pub fn hold_orphans(
    pool: &'static Pool,
    orphans: Vec<crate::platform::UnconfirmedScope>,
    notify: impl Fn(&OrphanHold, bool) + Send + Sync + 'static,
) {
    let notify = std::sync::Arc::new(notify);
    for orphan in orphans {
        // Demande inconnue (description illisible) : la machine est tenue en exclusif, faute de
        // savoir quelles ressources la gate occupe encore.
        let request = described(&orphan.description).unwrap_or_else(|| {
            eprintln!(
                "[ideuh] scope orphelin {} : description illisible, machine tenue en exclusif jusqu'à sa fin",
                orphan.unit
            );
            whole_machine()
        });
        let mut names: Vec<String> = request.resources.iter().map(|(n, _)| n.clone()).collect();
        // Toute gate tient la machine, en partagé ou en exclusif (voir `take`).
        if request.exclusive {
            names.insert(0, format!("{MACHINE} (exclusive)"));
        } else {
            names.push(MACHINE.to_string());
        }
        let hold = OrphanHold {
            unit: orphan.unit.clone(),
            resources: names.join(", "),
        };
        eprintln!(
            "[ideuh] scope orphelin {} : arrêt non confirmé, ressources gardées jusqu'à sa fin ({})",
            hold.unit, hold.resources
        );
        ORPHAN_HOLDS.lock().unwrap().push(hold.clone());
        notify(&hold, true);
        let notify = notify.clone();
        let gone = std::sync::Mutex::new(orphan.gone);
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            // Pendant l'attente des ressources, le scope est surveillé au rythme de `hold_until`.
            let ended = || {
                if last.elapsed() < WATCH {
                    return false;
                }
                last = std::time::Instant::now();
                (gone.lock().unwrap())()
            };
            let ended = std::sync::Mutex::new(ended);
            let take = |request: &Request| pool.acquire(request, &|| (ended.lock().unwrap())(), |_| {});
            // Reprise impossible (erreur du dossier des ressources) : la machine en exclusif, comme
            // pour une demande inconnue.
            let lease = take(&request)
                .or_else(|e| {
                    eprintln!(
                        "[ideuh] scope orphelin {} : ressources non reprises ({e}), machine tenue en exclusif",
                        hold.unit
                    );
                    take(&whole_machine())
                })
                .unwrap_or_else(|e| {
                    eprintln!("[ideuh] scope orphelin {} : machine non reprise ({e})", hold.unit);
                    None
                });
            let done = move || {
                ORPHAN_HOLDS.lock().unwrap().retain(|h| *h != hold);
                eprintln!("[ideuh] scope orphelin {} terminé, ressources rendues", hold.unit);
                notify(&hold, false);
            };
            match lease {
                Some(lease) => {
                    let mut gone = gone;
                    hold_until(Box::new(Finally(Some(lease), Some(done))), move || {
                        (gone.get_mut().unwrap())()
                    });
                }
                None => {
                    // Rien à garder (fin prouvée pendant l'attente, reprise impossible) :
                    // la fin est quand même attendue pour lever l'avis.
                    let mut gone = gone;
                    while !(gone.get_mut().unwrap())() {
                        std::thread::sleep(WATCH);
                    }
                    done();
                }
            }
        });
    }
}

/// Toute la machine en exclusif, sans autre ressource : ce que garde un scope orphelin dont la
/// demande est inconnue.
fn whole_machine() -> Request {
    Request {
        exclusive: true,
        resources: Vec::new(),
    }
}

/// Rend `T` puis appelle `F` à la destruction.
struct Finally<T, F: FnOnce()>(Option<T>, Option<F>);

impl<T, F: FnOnce()> Drop for Finally<T, F> {
    fn drop(&mut self) {
        drop(self.0.take());
        if let Some(f) = self.1.take() {
            f();
        }
    }
}

/// Garde `hold` jusqu'à ce que `gone` dise que les processus ont disparu : une gate dont le
/// nettoyage n'est pas confirmé (état D) occupe toujours ses ressources.
pub fn hold_until(hold: Box<dyn Send>, mut gone: impl FnMut() -> bool + Send + 'static) {
    std::thread::spawn(move || {
        while !gone() {
            std::thread::sleep(WATCH);
        }
        drop(hold);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;

    fn pool() -> Arc<Pool> {
        let dir = std::env::temp_dir().join(format!("ideuh-resources-{}", uuid::Uuid::new_v4()));
        Arc::new(Pool::new(dir))
    }

    fn need(resources: &[(&str, usize)]) -> Request {
        Request {
            exclusive: false,
            resources: resources.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
        }
    }

    fn exclusive() -> Request {
        Request {
            exclusive: true,
            resources: vec![],
        }
    }

    /// Prend tout de suite, ou rend le motif d'attente.
    fn now(pool: &Pool, request: &Request) -> Result<Lease, Wait> {
        let mut why = None;
        match pool.acquire(request, &|| true, |w| why = Some(w.clone())).unwrap() {
            Some(lease) => Ok(lease),
            None => Err(why.unwrap()),
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(20), "délai dépassé");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Acquisition dans un fil ; le drapeau passe à vrai quand elle réussit.
    fn in_thread(pool: &Arc<Pool>, request: Request) -> (std::thread::JoinHandle<Lease>, Arc<AtomicBool>) {
        let (pool, got) = (pool.clone(), Arc::new(AtomicBool::new(false)));
        let waiting = Arc::new(AtomicBool::new(false));
        let (flag, queued) = (got.clone(), waiting.clone());
        let handle = std::thread::spawn(move || {
            let lease = pool
                .acquire(&request, &|| false, |_| queued.store(true, Ordering::SeqCst))
                .unwrap()
                .unwrap();
            flag.store(true, Ordering::SeqCst);
            lease
        });
        wait_for(|| waiting.load(Ordering::SeqCst) || got.load(Ordering::SeqCst));
        (handle, got)
    }

    /// Chaque demande, répétée dans son fil ; rend le maximum de titulaires simultanés de `gpu`.
    fn hammer(pool: &Arc<Pool>, requests: Vec<Request>) -> usize {
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = requests
            .into_iter()
            .map(|request| {
                let (pool, active, max) = (pool.clone(), active.clone(), max.clone());
                std::thread::spawn(move || {
                    for _ in 0..3 {
                        let _lease = pool.acquire(&request, &|| false, |_| {}).unwrap().unwrap();
                        let gpu = request.resources.iter().any(|(n, _)| n == "gpu");
                        if gpu {
                            max.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        }
                        std::thread::sleep(Duration::from_millis(15));
                        if gpu {
                            active.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        wait_for(|| threads.iter().all(|t| t.is_finished()));
        threads.into_iter().for_each(|t| t.join().unwrap());
        max.load(Ordering::SeqCst)
    }

    /// La description d'un scope rend la demande de sa gate, quel que soit son nom.
    #[test]
    fn a_scope_description_carries_the_request() {
        let request = Request {
            exclusive: true,
            resources: vec![("gpu".into(), 1), ("port-db".into(), 3)],
        };
        for name in ["rendu", "rendu, ressources=faux %n", "ligne\nsuivante"] {
            let description = describe(name, &request);
            assert!(
                !description.contains('%') && !description.contains('\n'),
                "{description}"
            );
            assert_eq!(described(&description), Some(request.clone()), "{description}");
        }
        assert_eq!(described("Gate sans ressources connues"), None);
    }

    /// Scope orphelin à l'arrêt non confirmé : ses ressources sont reprises et gardées jusqu'à la
    /// preuve de sa fin, avec un avis à la reprise et à la fin.
    #[test]
    fn an_unconfirmed_orphan_keeps_its_resources_until_it_ends() {
        let pool: &'static Pool = Box::leak(Box::new(Pool::new(
            std::env::temp_dir().join(format!("ideuh-resources-{}", uuid::Uuid::new_v4())),
        )));
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        let unit = format!("ideuh-gate-1-{}.scope", uuid::Uuid::new_v4().simple());
        let orphan = crate::platform::UnconfirmedScope {
            unit: unit.clone(),
            description: describe("rendu", &need(&[("gpu", 1)])),
            gone: Box::new(move || flag.load(Ordering::SeqCst)),
        };
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notices.clone();
        hold_orphans(pool, vec![orphan], move |hold, held| {
            seen.lock().unwrap().push((hold.clone(), held));
        });
        let hold = OrphanHold {
            unit: unit.clone(),
            resources: "gpu, machine".into(),
        };
        assert_eq!(*notices.lock().unwrap(), vec![(hold.clone(), true)]);
        assert!(orphan_holds().contains(&hold));
        // Reprise en arrière-plan : la ressource devient prise.
        wait_for(|| now(pool, &need(&[("gpu", 1)])).is_err());
        assert_eq!(
            now(pool, &need(&[("gpu", 1)])).err(),
            Some(Wait::Resources(vec!["gpu".into()]))
        );
        // Une gate exclusive attend aussi : l'orphelin tient la machine.
        assert!(now(pool, &exclusive()).is_err());
        ended.store(true, Ordering::SeqCst);
        wait_for(|| now(pool, &need(&[("gpu", 1)])).is_ok());
        wait_for(|| notices.lock().unwrap().len() == 2);
        assert_eq!(notices.lock().unwrap()[1], (hold.clone(), false));
        assert!(!orphan_holds().contains(&hold));
    }

    /// Scope orphelin à la description illisible (faux systemctl) : la machine est tenue en
    /// exclusif jusqu'à la preuve de sa fin, puis rendue.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_orphan_with_an_unreadable_description_holds_the_whole_machine() {
        let pool: &'static Pool = Box::leak(Box::new(Pool::new(
            std::env::temp_dir().join(format!("ideuh-resources-{}", uuid::Uuid::new_v4())),
        )));
        let dir = std::env::temp_dir().join(format!("ideuh-orphelins-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let systemctl = crate::platform::fake_systemctl(&dir);
        // Propriétaire mort (PID 0 jamais attribué à un processus utilisateur), pas de description.
        let unit = format!("ideuh-gate-0-1-{}.scope", uuid::Uuid::new_v4().simple());
        std::fs::write(dir.join("units"), format!("{unit} loaded active running\n")).unwrap();
        let orphans = crate::platform::clean_orphan_scopes_with(systemctl);
        assert!(orphans.cleaned.is_empty());
        assert_eq!(orphans.unconfirmed.len(), 1);
        assert_eq!(orphans.unconfirmed[0].description, "");
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notices.clone();
        hold_orphans(pool, orphans.unconfirmed, move |hold, held| {
            seen.lock().unwrap().push((hold.clone(), held));
        });
        let hold = OrphanHold {
            unit: unit.clone(),
            resources: "machine (exclusive)".into(),
        };
        assert_eq!(*notices.lock().unwrap(), vec![(hold.clone(), true)]);
        // Reprise en arrière-plan : plus aucune gate, même sans ressource, ne passe.
        wait_for(|| now(pool, &need(&[])).is_err());
        assert!(now(pool, &need(&[("gpu", 1)])).is_err());
        assert!(now(pool, &exclusive()).is_err());
        std::fs::write(dir.join("gone"), "").unwrap();
        wait_for(|| now(pool, &need(&[("gpu", 1)])).is_ok());
        wait_for(|| notices.lock().unwrap().len() == 2);
        assert_eq!(notices.lock().unwrap()[1], (hold, false));
        crate::test_util::remove_dir(dir);
    }

    /// Reprise en erreur (dossier des ressources inutilisable) : la machine en exclusif est tentée
    /// à son tour, et l'avis est levé à la fin du scope.
    #[cfg(unix)]
    #[test]
    fn an_orphan_whose_resources_cannot_be_taken_still_ends() {
        // Un fichier à la place du dossier : toute reprise échoue.
        let file = std::env::temp_dir().join(format!("ideuh-resources-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "").unwrap();
        let pool: &'static Pool = Box::leak(Box::new(Pool::new(file.join("pool"))));
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        let orphan = crate::platform::UnconfirmedScope {
            unit: format!("ideuh-gate-1-2-{}.scope", uuid::Uuid::new_v4().simple()),
            description: describe("rendu", &need(&[("gpu", 1)])),
            gone: Box::new(move || flag.load(Ordering::SeqCst)),
        };
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notices.clone();
        hold_orphans(pool, vec![orphan], move |hold, held| {
            seen.lock().unwrap().push((hold.clone(), held));
        });
        assert!(pool.acquire(&whole_machine(), &|| true, |_| {}).is_err());
        ended.store(true, Ordering::SeqCst);
        wait_for(|| notices.lock().unwrap().len() == 2);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn threads_never_share_a_single_slot() {
        let pool = pool();
        assert_eq!(hammer(&pool, vec![need(&[("gpu", 1)]); 4]), 1);
        assert!(hammer(&pool, vec![need(&[("gpu", 2)]); 4]) <= 2);
        crate::test_util::remove_dir(&pool.dir);
    }

    #[test]
    fn several_resources_never_deadlock() {
        let pool = pool();
        let requests = vec![
            need(&[("gpu", 1), ("db", 1)]),
            need(&[("db", 1), ("gpu", 1)]),
            need(&[("db", 1)]),
            need(&[("gpu", 1)]),
            exclusive(),
            need(&[]),
        ];
        assert_eq!(hammer(&pool, requests), 1);
        crate::test_util::remove_dir(&pool.dir);
    }

    #[test]
    fn the_smallest_declared_capacity_applies() {
        let pool = pool();
        let two = now(&pool, &need(&[("gpu", 2)])).ok().unwrap();
        let also = now(&pool, &need(&[("gpu", 2)])).ok().unwrap();
        assert!(now(&pool, &need(&[("gpu", 2)])).is_err());
        drop((two, also));
        // Un titulaire qui n'en veut qu'une ferme la ressource aux autres, et inversement.
        let one = now(&pool, &need(&[("gpu", 1)])).ok().unwrap();
        assert_eq!(
            now(&pool, &need(&[("gpu", 2)])).err(),
            Some(Wait::Resources(vec!["gpu".into()]))
        );
        drop(one);
        let _two = now(&pool, &need(&[("gpu", 2)])).ok().unwrap();
        assert!(now(&pool, &need(&[("gpu", 1)])).is_err());
        crate::test_util::remove_dir(&pool.dir);
    }

    #[test]
    fn an_exclusive_gate_is_a_barrier_without_starvation() {
        let pool = pool();
        let running = now(&pool, &need(&[])).ok().unwrap();
        // Deux gates sans ressource tournent ensemble.
        drop(now(&pool, &need(&[])).ok().unwrap());
        assert_eq!(now(&pool, &exclusive()).err(), Some(Wait::Machine));
        let (alone, got_alone) = in_thread(&pool, exclusive());
        // Elle attend : aucune nouvelle gate ne passe devant elle.
        assert_eq!(now(&pool, &need(&[])).err(), Some(Wait::Barrier));
        let (next, got_next) = in_thread(&pool, need(&[]));
        assert!(!got_alone.load(Ordering::SeqCst));
        drop(running);
        wait_for(|| got_alone.load(Ordering::SeqCst));
        let lease = alone.join().unwrap();
        std::thread::sleep(POLL * 3);
        assert!(!got_next.load(Ordering::SeqCst));
        drop(lease);
        wait_for(|| got_next.load(Ordering::SeqCst));
        drop(next.join().unwrap());
        crate::test_util::remove_dir(&pool.dir);
    }

    #[test]
    fn waiters_are_served_in_order_and_can_give_up() {
        let pool = pool();
        let first = now(&pool, &need(&[("gpu", 1), ("db", 1)])).ok().unwrap();
        let (both, got_both) = in_thread(&pool, need(&[("gpu", 1), ("db", 1)]));
        let (late, got_late) = in_thread(&pool, need(&[("gpu", 1)]));
        // Une ressource que personne n'attend reste disponible.
        drop(now(&pool, &need(&[("autre", 1)])).ok().unwrap());
        drop(first);
        wait_for(|| got_both.load(Ordering::SeqCst));
        assert!(!got_late.load(Ordering::SeqCst));
        drop(both.join().unwrap());
        drop(late.join().unwrap());
        // Une attente abandonnée ne laisse pas de ticket qui bloquerait les suivantes.
        let held = now(&pool, &need(&[])).ok().unwrap();
        assert!(now(&pool, &exclusive()).is_err());
        drop(now(&pool, &need(&[])).ok().unwrap());
        drop(held);
        crate::test_util::remove_dir(&pool.dir);
    }

    #[test]
    fn a_nested_ideuh_does_not_wait_for_its_own_gate() {
        let pool = pool();
        let outer = now(&pool, &need(&[("gpu", 1)])).ok().unwrap();
        assert_eq!(outer.held(), "gpu,machine");
        let mut inner = Pool::new(pool.dir.clone());
        inner.held = outer.held().split(',').map(String::from).collect();
        let nested = Request {
            exclusive: true,
            ..need(&[("gpu", 1)])
        };
        assert!(now(&inner, &nested).is_ok());
        crate::test_util::remove_dir(&pool.dir);
    }

    #[cfg(unix)]
    #[test]
    fn shared_directories_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ideuh-private-{}", uuid::Uuid::new_v4()));
        let open = root.join("ouvert");
        std::fs::create_dir_all(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&open).is_err());
        let private = root.join("prive");
        private_dir(&private).unwrap();
        assert_eq!(std::fs::metadata(&private).unwrap().permissions().mode() & 0o777, 0o700);
        // Un lien vers un dossier privé n'est pas accepté à la place.
        let link = root.join("lien");
        std::os::unix::fs::symlink(&private, &link).unwrap();
        assert!(private_dir(&link).is_err());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn held_until_the_processes_are_gone() {
        let pool = pool();
        let lease = now(&pool, &need(&[("gpu", 1)])).ok().unwrap();
        let gone = Arc::new(AtomicBool::new(false));
        let flag = gone.clone();
        hold_until(Box::new(lease), move || flag.load(Ordering::SeqCst));
        std::thread::sleep(WATCH * 2);
        assert!(now(&pool, &need(&[("gpu", 1)])).is_err());
        gone.store(true, Ordering::SeqCst);
        wait_for(|| now(&pool, &need(&[("gpu", 1)])).is_ok());
        crate::test_util::remove_dir(&pool.dir);
    }

    const CHILD_DIR: &str = "IDEUH_TEST_HOLDER_DIR";

    /// Processus titulaire de `another_process_holds_until_it_dies` ; sans effet seul.
    #[test]
    fn child_holder() {
        let Some(dir) = std::env::var_os(CHILD_DIR) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let pool = Pool::new(dir.clone());
        let _lease = pool.acquire(&need(&[("gpu", 1)]), &|| false, |_| {}).unwrap();
        std::fs::write(dir.join("held"), "").unwrap();
        // Tué par le test ; la limite évite un orphelin si le test meurt avant.
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn another_process_holds_until_it_dies() {
        let pool = pool();
        std::fs::create_dir_all(&pool.dir).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["resources::tests::child_holder", "--exact", "--nocapture"])
            .env(CHILD_DIR, &pool.dir)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        wait_for(|| pool.dir.join("held").exists());
        assert_eq!(
            now(&pool, &need(&[("gpu", 1)])).err(),
            Some(Wait::Resources(vec!["gpu".into()]))
        );
        assert!(now(&pool, &exclusive()).is_err());
        // Mort brutale (comme un plantage d'IDEuh) : le noyau rend les verrous.
        child.kill().unwrap();
        child.wait().unwrap();
        wait_for(|| now(&pool, &need(&[("gpu", 1)])).is_ok());
        assert!(now(&pool, &exclusive()).is_ok());
        crate::test_util::remove_dir(&pool.dir);
    }
}

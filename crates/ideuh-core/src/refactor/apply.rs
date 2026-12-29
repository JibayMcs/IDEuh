//! Application d'un plan, en entier ou pas du tout, et annulation du dernier.
//!
//! Chaque opération élémentaire note son inverse dans un journal. Au premier échec, le journal est
//! rejoué à l'envers et le projet retrouve son état de départ. Une suppression ne fait que mettre
//! le fichier de côté (dans le même dossier) : il ne part à la corbeille qu'une fois tout le plan
//! réussi.
//!
//! Les fichiers ouverts dans l'éditeur sont modifiés dans leur document ([`Buffers`]), à
//! enregistrer comme toute modification ; les autres sur le disque.

use std::fs::{self, Permissions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::Plan;
use crate::core::Core;
use crate::error::{Error, Result};
use crate::guard;
use crate::lsp_client::position::{Text, apply_edits};
use crate::lsp_client::types::FileEdit;
use crate::platform::Canonicalize;

/// Au-delà, le contenu d'une suppression n'est pas gardé pour l'annulation : il reste à la
/// corbeille.
const MAX_SNAPSHOT: u64 = 16 * 1024 * 1024;

/// Documents ouverts dans l'éditeur.
pub trait Buffers {
    /// Texte du document ouvert sur ce fichier ; `None` s'il ne l'est pas.
    fn text(&self, path: &Path) -> Option<String>;
    /// Remplace tout le texte d'un document ouvert (annulable dans l'éditeur).
    fn set_text(&mut self, path: &Path, text: &str) -> Result<()>;
    /// Un fichier ou un dossier a été renommé : les documents suivent.
    fn renamed(&mut self, _from: &Path, _to: &Path) {}
    /// Un fichier ou un dossier a été supprimé (annoncé quand tout le plan a réussi).
    fn closed(&mut self, _path: &Path) {}
}

/// Aucun document ouvert : tout passe par le disque.
pub struct NoBuffers;

impl Buffers for NoBuffers {
    fn text(&self, _path: &Path) -> Option<String> {
        None
    }

    fn set_text(&mut self, path: &Path, _text: &str) -> Result<()> {
        Err(Error::msg(format!("« {} » n'est pas ouvert", path.display())))
    }
}

/// Opération élémentaire. Les chemins sont ceux du plan, autorisés à chaque exécution.
#[derive(Debug, Clone)]
enum Op {
    /// Remplace le contenu d'un fichier, seulement s'il vaut encore `expect` (quand il est donné).
    Write {
        path: PathBuf,
        expect: Option<Vec<u8>>,
        data: Vec<u8>,
    },
    Create {
        path: PathBuf,
        data: Vec<u8>,
        permissions: Option<Permissions>,
    },
    /// Recrée un lien symbolique supprimé.
    Link {
        path: PathBuf,
        target: PathBuf,
    },
    /// Retire un fichier créé par le refactoring, s'il n'a pas changé depuis.
    Remove {
        path: PathBuf,
        expect: Vec<u8>,
    },
    MakeDir {
        path: PathBuf,
    },
    /// Retire un dossier créé par le refactoring, s'il est resté vide.
    RemoveDir {
        path: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    /// Met de côté ce qui doit être supprimé.
    Stash {
        path: PathBuf,
    },
    Unstash {
        path: PathBuf,
        stash: PathBuf,
    },
}

/// Ce qui a été mis de côté par une suppression.
struct Stashed {
    /// Emplacement d'origine.
    original: PathBuf,
    /// Emplacement actuel (suit les renommages des dossiers parents).
    stash: PathBuf,
    /// De quoi le recréer ; `None` : trop gros ou illisible.
    restore: Option<Vec<Op>>,
}

/// Ce dont l'exécution a besoin : le garde-fou des chemins, la corbeille et les documents.
pub(super) struct Env<'a> {
    pub resolve: &'a dyn Fn(&Path) -> Result<PathBuf>,
    pub trash: &'a dyn Fn(&Path) -> Result<()>,
    pub buffers: &'a mut dyn Buffers,
}

impl Env<'_> {
    /// Comme `resolve`, sans suivre un lien symbolique final : on renomme ou supprime le lien.
    fn entry(&self, path: &Path) -> Result<PathBuf> {
        match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => Ok((self.resolve)(parent)?.join(name)),
            _ => Err(Error::msg(format!("chemin invalide : {}", path.display()))),
        }
    }
}

#[derive(Default)]
struct Transaction {
    /// Inverses des opérations faites, dans l'ordre où elles l'ont été.
    log: Vec<Op>,
    stashed: Vec<Stashed>,
    /// Chemins supprimés : leurs documents ne comptent plus.
    gone: Vec<PathBuf>,
    renames: Vec<(PathBuf, PathBuf)>,
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn failed(what: &str, path: &Path, e: impl std::fmt::Display) -> Error {
    Error::msg(format!("{what} « {} » : {e}", path.display()))
}

/// Écrit par un fichier temporaire renommé : jamais de fichier à moitié écrit.
fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let real = path.canonical().map_err(|e| failed("lecture de", path, e))?;
    let permissions = fs::metadata(&real)
        .map_err(|e| failed("lecture de", path, e))?
        .permissions();
    if permissions.readonly() {
        return Err(failed("écriture de", path, "fichier en lecture seule"));
    }
    let parent = real
        .parent()
        .ok_or_else(|| failed("écriture de", path, "sans dossier"))?;
    let tmp = parent.join(format!(".ideuh-tmp-{}", uuid::Uuid::new_v4()));
    let written = fs::write(&tmp, data)
        .and_then(|()| fs::set_permissions(&tmp, permissions))
        .and_then(|()| fs::rename(&tmp, &real));
    written.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        failed("écriture de", path, e)
    })
}

#[cfg(unix)]
fn make_link(target: &Path, path: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(windows)]
fn make_link(target: &Path, path: &Path) -> std::io::Result<()> {
    if path.parent().is_some_and(|p| p.join(target).is_dir()) {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

/// Opérations qui recréent `real` (et son contenu) à l'emplacement `path`, parents d'abord.
fn snapshot(path: &Path, real: &Path, budget: &mut u64, ops: &mut Vec<Op>) -> Option<()> {
    let meta = fs::symlink_metadata(real).ok()?;
    let path_buf = path.to_path_buf();
    if meta.file_type().is_symlink() {
        ops.push(Op::Link {
            path: path_buf,
            target: fs::read_link(real).ok()?,
        });
    } else if meta.is_dir() {
        ops.push(Op::MakeDir { path: path_buf });
        for entry in fs::read_dir(real).ok()? {
            let name = entry.ok()?.file_name();
            snapshot(&path.join(&name), &real.join(&name), budget, ops)?;
        }
    } else {
        *budget = budget.checked_sub(meta.len())?;
        ops.push(Op::Create {
            path: path_buf,
            data: fs::read(real).ok()?,
            permissions: Some(meta.permissions()),
        });
    }
    Some(())
}

impl Transaction {
    fn buffer(&self, env: &Env, path: &Path) -> Option<String> {
        if self.gone.iter().any(|g| path.starts_with(g)) {
            return None;
        }
        env.buffers.text(path)
    }

    /// Contenu actuel : celui du document s'il est ouvert, sinon celui du disque.
    fn content(&self, env: &Env, path: &Path) -> Result<Vec<u8>> {
        if let Some(text) = self.buffer(env, path) {
            return Ok(text.into_bytes());
        }
        let real = (env.resolve)(path)?;
        fs::read(&real).map_err(|e| failed("lecture de", path, e))
    }

    fn run(&mut self, env: &mut Env, op: Op) -> Result<()> {
        match op {
            Op::Write { path, expect, data } => {
                let current = self.content(env, &path)?;
                if current == data {
                    return Ok(());
                }
                if expect.is_some_and(|e| e != current) {
                    return Err(Error::msg(format!("« {} » a été modifié depuis", path.display())));
                }
                if self.buffer(env, &path).is_some() {
                    let text = std::str::from_utf8(&data).map_err(|e| failed("écriture de", &path, e))?;
                    env.buffers.set_text(&path, text)?;
                } else {
                    write_atomic(&(env.resolve)(&path)?, &data)?;
                }
                self.log.push(Op::Write {
                    path,
                    expect: Some(data),
                    data: current,
                });
            }
            Op::Create {
                path,
                data,
                permissions,
            } => {
                let real = env.entry(&path)?;
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&real)
                    .map_err(|e| failed("création de", &path, e))?;
                let written = file.write_all(&data).and_then(|()| match permissions {
                    Some(p) => file.set_permissions(p),
                    None => Ok(()),
                });
                if let Err(e) = written {
                    let _ = fs::remove_file(&real);
                    return Err(failed("création de", &path, e));
                }
                self.gone.retain(|g| *g != path);
                self.log.push(Op::Remove { path, expect: data });
            }
            Op::Link { path, target } => {
                make_link(&target, &env.entry(&path)?).map_err(|e| failed("création du lien", &path, e))?;
                self.gone.retain(|g| *g != path);
                self.log.push(Op::Remove {
                    path,
                    expect: Vec::new(),
                });
            }
            Op::Remove { path, expect } => {
                let real = env.entry(&path)?;
                let Ok(meta) = fs::symlink_metadata(&real) else {
                    return Ok(());
                };
                if meta.file_type().is_symlink() {
                    let target = fs::read_link(&real)?;
                    fs::remove_file(&real).map_err(|e| failed("suppression de", &path, e))?;
                    self.log.push(Op::Link { path, target });
                    return Ok(());
                }
                let data = fs::read(&real).map_err(|e| failed("lecture de", &path, e))?;
                if data != expect && self.buffer(env, &path).is_none_or(|t| t.into_bytes() != expect) {
                    return Err(Error::msg(format!("« {} » a été modifié depuis", path.display())));
                }
                fs::remove_file(&real).map_err(|e| failed("suppression de", &path, e))?;
                self.gone.push(path.clone());
                self.log.push(Op::Create {
                    path,
                    data,
                    permissions: Some(meta.permissions()),
                });
            }
            Op::MakeDir { path } => {
                fs::create_dir(env.entry(&path)?).map_err(|e| failed("création du dossier", &path, e))?;
                self.gone.retain(|g| *g != path);
                self.log.push(Op::RemoveDir { path });
            }
            Op::RemoveDir { path } => {
                // Non vide : quelqu'un y a mis autre chose depuis, il reste.
                if fs::remove_dir(env.entry(&path)?).is_ok() {
                    self.log.push(Op::MakeDir { path });
                }
            }
            Op::Rename { from, to } => {
                let (source, target) = (env.entry(&from)?, env.entry(&to)?);
                if exists(&target) && !same_entry(&source, &target) {
                    return Err(Error::msg(format!("« {} » existe déjà", to.display())));
                }
                fs::rename(&source, &target).map_err(|e| failed("renommage de", &from, e))?;
                for s in &mut self.stashed {
                    if let Ok(rest) = s.stash.strip_prefix(&source) {
                        s.stash = target.join(rest);
                    }
                }
                self.gone.retain(|g| *g != to);
                env.buffers.renamed(&from, &to);
                self.renames.push((from.clone(), to.clone()));
                self.log.push(Op::Rename { from: to, to: from });
            }
            Op::Stash { path } => {
                let real = env.entry(&path)?;
                let (Some(parent), Some(name)) = (real.parent(), real.file_name()) else {
                    return Err(failed("suppression de", &path, "chemin invalide"));
                };
                // Contenu gardé pour l'annulation : le document ouvert fait foi.
                let mut restore = Vec::new();
                let mut budget = MAX_SNAPSHOT;
                let saved = snapshot(&path, &real, &mut budget, &mut restore).is_some();
                if let (Some(text), [Op::Create { data, .. }]) = (self.buffer(env, &path), restore.as_mut_slice()) {
                    *data = text.into_bytes();
                }
                let dir = parent.join(format!(".ideuh-refactor-{}", uuid::Uuid::new_v4()));
                fs::create_dir(&dir).map_err(|e| failed("suppression de", &path, e))?;
                let stash = dir.join(name);
                if let Err(e) = fs::rename(&real, &stash) {
                    let _ = fs::remove_dir(&dir);
                    return Err(failed("suppression de", &path, e));
                }
                for s in &mut self.stashed {
                    if let Ok(rest) = s.stash.strip_prefix(&real) {
                        s.stash = stash.join(rest);
                    }
                }
                self.stashed.push(Stashed {
                    original: real,
                    stash: stash.clone(),
                    restore: saved.then_some(restore),
                });
                self.gone.push(path.clone());
                self.log.push(Op::Unstash { path, stash });
            }
            Op::Unstash { path, stash } => {
                let real = env.entry(&path)?;
                if exists(&real) {
                    return Err(Error::msg(format!("« {} » existe déjà", path.display())));
                }
                fs::rename(&stash, &real).map_err(|e| failed("restauration de", &path, e))?;
                if let Some(dir) = stash.parent() {
                    let _ = fs::remove_dir(dir);
                }
                for s in &mut self.stashed {
                    if let Ok(rest) = s.stash.strip_prefix(&stash) {
                        s.stash = real.join(rest);
                    }
                }
                self.stashed.retain(|s| s.stash != real);
                self.gone.retain(|g| *g != path);
            }
        }
        Ok(())
    }

    /// Crée les dossiers parents manquants, un par un pour pouvoir les retirer.
    fn parents(&mut self, env: &mut Env, path: &Path) -> Result<()> {
        let mut missing = Vec::new();
        let mut dir = path.parent();
        while let Some(d) = dir {
            if exists(&(env.resolve)(d)?) {
                break;
            }
            missing.push(d.to_path_buf());
            dir = d.parent();
        }
        for path in missing.into_iter().rev() {
            self.run(env, Op::MakeDir { path })?;
        }
        Ok(())
    }

    fn step(&mut self, env: &mut Env, step: &FileEdit) -> Result<()> {
        match step {
            FileEdit::Edit { path, edits, .. } => {
                let not_text = || Error::msg(format!("« {} » n'est pas un fichier texte", path.display()));
                let bytes = self.content(env, path)?;
                if bytes.contains(&0) {
                    return Err(not_text());
                }
                let text = Text::new(String::from_utf8(bytes).map_err(|_| not_text())?);
                let new = apply_edits(&text, edits)
                    .ok_or_else(|| Error::msg(format!("« {} » : éditions qui se recouvrent", path.display())))?;
                let write = Op::Write {
                    path: path.clone(),
                    expect: None,
                    data: new.into_bytes(),
                };
                self.run(env, write)
            }
            FileEdit::Create {
                path,
                overwrite,
                ignore_if_exists,
            } => {
                let path = path.clone();
                if exists(&env.entry(&path)?) {
                    if *overwrite {
                        let write = Op::Write {
                            path,
                            expect: None,
                            data: Vec::new(),
                        };
                        return self.run(env, write);
                    }
                    if *ignore_if_exists {
                        return Ok(());
                    }
                    return Err(Error::msg(format!("« {} » existe déjà", path.display())));
                }
                self.parents(env, &path)?;
                let create = Op::Create {
                    path,
                    data: Vec::new(),
                    permissions: None,
                };
                self.run(env, create)
            }
            FileEdit::Rename {
                from,
                to,
                overwrite,
                ignore_if_exists,
            } => {
                let (source, target) = (env.entry(from)?, env.entry(to)?);
                if !exists(&source) {
                    return Err(Error::msg(format!("« {} » est introuvable", from.display())));
                }
                if exists(&target) && !same_entry(&source, &target) {
                    if *overwrite {
                        self.run(env, Op::Stash { path: to.clone() })?;
                    } else if *ignore_if_exists {
                        return Ok(());
                    }
                }
                self.parents(env, to)?;
                let rename = Op::Rename {
                    from: from.clone(),
                    to: to.clone(),
                };
                self.run(env, rename)
            }
            FileEdit::Delete {
                path,
                recursive,
                ignore_if_missing,
            } => {
                let real = env.entry(path)?;
                let Ok(meta) = fs::symlink_metadata(&real) else {
                    if *ignore_if_missing {
                        return Ok(());
                    }
                    return Err(Error::msg(format!("« {} » est introuvable", path.display())));
                };
                if meta.is_dir() && !recursive && fs::read_dir(&real)?.next().is_some() {
                    return Err(Error::msg(format!("« {} » n'est pas vide", path.display())));
                }
                self.run(env, Op::Stash { path: path.clone() })
            }
        }
    }

    /// Défait ce qui a été fait. Renvoie ce qui n'a pas pu l'être.
    fn rollback(mut self, env: &mut Env) -> Vec<String> {
        let log = std::mem::take(&mut self.log);
        log.into_iter()
            .rev()
            .filter_map(|op| self.run(env, op).err().map(|e| e.to_string()))
            .collect()
    }

    /// Envoie à la corbeille ce qui a été supprimé, et rend le journal d'annulation.
    fn commit(mut self, env: &mut Env, title: String) -> Applied {
        let mut lost = Vec::new();
        let mut undo = Vec::new();
        for op in std::mem::take(&mut self.log) {
            match op {
                Op::Unstash { path, .. } => {
                    // Le même rang que la mise de côté : les suppressions sont dans l'ordre.
                    let restore = self
                        .stashed
                        .iter_mut()
                        .find(|s| env.entry(&path).is_ok_and(|p| p == s.original) && s.restore.is_some())
                        .and_then(|s| s.restore.take());
                    match restore {
                        // Le journal est rejoué à l'envers : les parents d'abord à l'exécution.
                        Some(ops) => undo.extend(ops.into_iter().rev()),
                        None => lost.push(path),
                    }
                }
                op => undo.push(op),
            }
        }
        let mut kept = Vec::new();
        for s in &self.stashed {
            if !exists(&s.stash) {
                continue;
            }
            let dir = s.stash.parent().map(Path::to_path_buf);
            // À la corbeille depuis sa place d'origine, pour qu'elle sache l'y remettre.
            let back = !exists(&s.original) && fs::rename(&s.stash, &s.original).is_ok();
            let from = if back { &s.original } else { &s.stash };
            if (env.trash)(from).is_err() {
                if back && fs::rename(&s.original, &s.stash).is_err() {
                    kept.push(s.original.clone());
                } else {
                    kept.push(s.stash.clone());
                }
            }
            if let Some(dir) = dir {
                let _ = fs::remove_dir(dir);
            }
        }
        for path in &self.gone {
            env.buffers.closed(path);
        }
        Applied {
            title,
            renames: self.renames,
            lost,
            kept,
            undo,
        }
    }
}

/// Deux écritures du même fichier (changement de casse sur un disque qui l'ignore).
fn same_entry(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        && matches!((a.canonical(), b.canonical()), (Ok(a), Ok(b)) if a == b)
}

/// Un refactoring appliqué.
#[derive(Debug, Clone)]
pub struct Applied {
    pub title: String,
    /// Fichiers et dossiers déplacés, à signaler aux serveurs de langage (`didRenameFiles`).
    pub renames: Vec<(PathBuf, PathBuf)>,
    /// Supprimés que l'annulation ne recréera pas (trop gros) : ils sont à la corbeille.
    pub lost: Vec<PathBuf>,
    /// Supprimés que la corbeille a refusés, laissés à cet emplacement.
    pub kept: Vec<PathBuf>,
    undo: Vec<Op>,
}

/// Le résultat d'une annulation.
#[derive(Debug, Clone)]
pub struct Undone {
    pub title: String,
    pub renames: Vec<(PathBuf, PathBuf)>,
    /// Voir [`Applied::lost`].
    pub lost: Vec<PathBuf>,
}

pub(super) fn apply_in(plan: &Plan, env: &mut Env) -> Result<Applied> {
    let mut transaction = Transaction::default();
    for step in &plan.steps {
        if let Err(e) = transaction.step(env, step) {
            return Err(rolled_back(&plan.title, e, transaction.rollback(env)));
        }
    }
    Ok(transaction.commit(env, plan.title.clone()))
}

pub(super) fn undo_in(applied: &Applied, env: &mut Env) -> Result<Undone> {
    let mut transaction = Transaction::default();
    for op in applied.undo.iter().rev() {
        if let Err(e) = transaction.run(env, op.clone()) {
            return Err(rolled_back(&applied.title, e, transaction.rollback(env)));
        }
    }
    let done = transaction.commit(env, applied.title.clone());
    Ok(Undone {
        title: done.title,
        renames: done.renames,
        lost: applied.lost.clone(),
    })
}

fn rolled_back(title: &str, error: Error, failures: Vec<String>) -> Error {
    if failures.is_empty() {
        Error::msg(format!("{title} : rien n'a été modifié. {error}"))
    } else {
        Error::msg(format!(
            "{title} : {error}. Restauration incomplète : {}",
            failures.join(" ; ")
        ))
    }
}

/// Le dernier refactoring appliqué (le seul annulable).
#[derive(Default)]
pub struct History(Mutex<Option<Applied>>);

fn trash_path(path: &Path) -> Result<()> {
    trash::delete(path).map_err(|e| Error::msg(format!("corbeille : {e}")))
}

/// Applique le plan, en entier ou pas du tout. Bloquant ; à appeler là où les documents peuvent
/// être modifiés.
pub fn apply(core: &Core, plan: &Plan, buffers: &mut dyn Buffers) -> Result<Applied> {
    let resolve = |path: &Path| guard::check(core, path);
    let mut env = Env {
        resolve: &resolve,
        trash: &trash_path,
        buffers,
    };
    let applied = apply_in(plan, &mut env)?;
    *core.refactors.0.lock().unwrap() = Some(applied.clone());
    Ok(applied)
}

/// Annule le dernier refactoring, en entier ou pas du tout (un fichier modifié depuis le refuse ;
/// l'annulation reste alors disponible). `None` : rien à annuler.
pub fn undo(core: &Core, buffers: &mut dyn Buffers) -> Result<Option<Undone>> {
    let Some(applied) = core.refactors.0.lock().unwrap().take() else {
        return Ok(None);
    };
    let resolve = |path: &Path| guard::check(core, path);
    let mut env = Env {
        resolve: &resolve,
        trash: &trash_path,
        buffers,
    };
    match undo_in(&applied, &mut env) {
        Ok(undone) => Ok(Some(undone)),
        Err(e) => {
            core.refactors.0.lock().unwrap().get_or_insert(applied);
            Err(e)
        }
    }
}

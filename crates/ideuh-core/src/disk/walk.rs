//! Parcours d'un dossier pour en mesurer le poids : les liens symboliques (et jonctions) ne
//! sont jamais suivis, et un fichier à plusieurs liens physiques est identifié (inode sous Unix,
//! identifiant de fichier sous Windows) pour n'être compté qu'une fois.

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::Path;

/// (périphérique ou volume, inode ou index de fichier).
pub(super) type FileId = (u64, u64);

/// Fichier rencontré : place occupée et, s'il a plusieurs liens, identité et nombre de liens.
pub(super) struct FileSize {
    pub bytes: u64,
    pub shared: Option<(FileId, u64)>,
}

#[cfg(unix)]
pub(super) fn file_size(_path: &Path, meta: &Metadata) -> FileSize {
    use std::os::unix::fs::MetadataExt;
    FileSize {
        bytes: meta.blocks() * 512,
        shared: (meta.nlink() > 1).then(|| ((meta.dev(), meta.ino()), meta.nlink())),
    }
}

#[cfg(windows)]
pub(super) fn file_size(path: &Path, meta: &Metadata) -> FileSize {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // Accès 0 : les métadonnées seules, sans gêner qui tient le fichier ouvert.
    let shared = (!meta.file_type().is_symlink())
        .then(|| std::fs::OpenOptions::new().access_mode(0).open(path).ok())
        .flatten()
        .and_then(|file| {
            // SAFETY: structure C sans invariant, la valeur nulle est valide.
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: descripteur ouvert le temps de l'appel, `info` valide.
            let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
            let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
            (ok != 0 && info.nNumberOfLinks > 1).then(|| {
                (
                    (u64::from(info.dwVolumeSerialNumber), index),
                    u64::from(info.nNumberOfLinks),
                )
            })
        });
    FileSize {
        bytes: meta.len(),
        shared,
    }
}

/// Parcourt `dir`. `classify(dossier parent, nom, est un dossier, contexte du parent)` donne le
/// contexte d'une entrée, ou `None` pour l'ignorer ; `file` reçoit chaque fichier.
pub(super) fn walk<C: Copy>(
    dir: &Path,
    context: C,
    classify: &mut dyn FnMut(&Path, &str, bool, C) -> Option<C>,
    file: &mut dyn FnMut(C, FileSize),
) {
    let mut stack = vec![(dir.to_path_buf(), context)];
    while let Some((dir, context)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // Ne suit pas les liens : un lien vers un dossier est compté comme un fichier.
            let Ok(meta) = entry.metadata() else { continue };
            let name = entry.file_name();
            let Some(inner) = classify(&dir, &name.to_string_lossy(), meta.is_dir(), context) else {
                continue;
            };
            if meta.is_dir() {
                stack.push((entry.path(), inner));
            } else {
                file(inner, file_size(&entry.path(), &meta));
            }
        }
    }
}

/// Compteur d'un poids : chaque fichier à liens physiques n'est compté qu'à sa première visite.
#[derive(Default)]
pub(super) struct Seen(HashSet<FileId>);

impl Seen {
    pub fn count(&mut self, f: &FileSize) -> u64 {
        match f.shared {
            Some((id, _)) if !self.0.insert(id) => 0,
            _ => f.bytes,
        }
    }
}

/// Place libérée en supprimant des dossiers : un fichier à liens physiques n'est libéré que
/// lorsque tous ses liens ont été parcourus (un lien resté ailleurs le garde sur le disque).
#[derive(Default)]
pub(super) struct Freed(HashMap<FileId, u64>);

impl Freed {
    /// Ce que supprimer `dir` libère, en plus des dossiers déjà passés.
    pub fn of(&mut self, dir: &Path) -> u64 {
        let mut total = 0;
        walk(dir, (), &mut |_, _, _, ()| Some(()), &mut |(), f| match f.shared {
            Some((id, links)) => {
                let seen = self.0.entry(id).or_default();
                *seen += 1;
                if *seen == links {
                    total += f.bytes;
                }
            }
            None => total += f.bytes,
        });
        total
    }
}

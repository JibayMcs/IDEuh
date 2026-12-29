//! Parcours d'un dossier pour en mesurer le poids : les liens symboliques (et jonctions) ne
//! sont jamais suivis, et un fichier à plusieurs liens physiques est identifié (par son
//! inode) sous Unix pour n'être compté qu'une fois ; voir [`file_size`] pour Windows.

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::Path;

/// (périphérique, inode).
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

/// Sous Windows, les métadonnées d'un parcours ne donnent ni l'identifiant ni le nombre de liens,
/// et ouvrir chaque fichier pour les lire coûterait trop sur un `target/` ou un `node_modules` :
/// un fichier à plusieurs liens physiques y est compté une fois par lien (poids et place
/// récupérable surestimés).
#[cfg(windows)]
pub(super) fn file_size(_path: &Path, meta: &Metadata) -> FileSize {
    FileSize {
        bytes: meta.len(),
        shared: None,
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

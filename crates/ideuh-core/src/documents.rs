//! Tampons des fichiers ouverts, partagés entre l'onglet du fichier et le côté « modifié » du
//! diff : modifié ou non, version connue du disque, rechargement ou conflit quand le fichier
//! change sur le disque. Porté de `src/lib/documents.ts`.
//!
//! Rien ici ne lit ni n'écrit. L'interface passe par [`crate::fs::read_file`] et
//! [`crate::fs::write_file`], et rend compte :
//!
//! 1. ouverture : [`Documents::opening`], lecture, [`Documents::opened`] ;
//! 2. frappe : [`Documents::edited`] ;
//! 3. enregistrement : [`Documents::to_save`], écriture, [`Documents::saved`] ;
//! 4. fichier modifié sur le disque : lecture, [`Documents::disk_changed`] ;
//! 5. conflit tranché pour le disque : lecture, [`Documents::discard`] ; pour le tampon :
//!    [`Documents::keep`].
//!
//! `T` est le texte de l'éditeur : `String`, ou une corde (« rope ») dont la copie et la
//! comparaison sont peu coûteuses.

use std::collections::HashMap;

use crate::error::Result;
use crate::fs::FileContent;

const BOM: char = '\u{feff}';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status<'a> {
    Loading,
    Ready,
    Binary,
    TooLarge { size: u64 },
    Error { message: &'a str },
}

/// Forme du fichier sur le disque, rendue à l'enregistrement : le texte de l'éditeur n'a ni BOM ni
/// CRLF.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Format {
    crlf: bool,
    bom: bool,
}

impl Format {
    /// Sépare le texte de sa forme. Un mélange de fins de ligne est gardé tel quel.
    fn decode(content: &str) -> (String, Self) {
        let text = content.strip_prefix(BOM);
        let bom = text.is_some();
        let text = text.unwrap_or(content);
        let newlines = text.matches('\n').count();
        let crlf = newlines > 0 && text.matches("\r\n").count() == newlines;
        let text = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text.to_string()
        };
        (text, Self { crlf, bom })
    }

    fn encode(self, text: &str) -> String {
        let mut content = if self.crlf {
            // Un CRLF collé dans l'éditeur n'est pas doublé.
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        if self.bom {
            content.insert(0, BOM);
        }
        content
    }
}

#[derive(Debug)]
struct Buffer<T> {
    text: T,
    /// Dernière version lue ou écrite sur le disque.
    saved: T,
    format: Format,
    /// Version du disque, quand il a changé alors que le tampon a des modifications non
    /// enregistrées.
    conflict: Option<(T, Format)>,
}

#[derive(Debug)]
enum Doc<T> {
    Loading,
    Open(Buffer<T>),
    Binary,
    TooLarge(u64),
    Error(String),
}

/// Écriture à faire ; `text` est à rendre à [`Documents::saved`] une fois `content` écrit.
#[derive(Debug, Clone, PartialEq)]
pub struct Save<T> {
    pub text: T,
    pub content: String,
}

/// Effet d'une relecture du disque.
#[derive(Debug, Clone, PartialEq)]
pub enum DiskChange<T> {
    /// Rien à changer dans l'éditeur.
    Unchanged,
    /// Texte à mettre dans l'éditeur, en une modification annulable.
    Reloaded(T),
    /// Le disque a changé et le tampon aussi : le tampon est gardé, à l'utilisateur de trancher.
    Conflict,
}

/// Documents ouverts, par chemin absolu.
#[derive(Debug)]
pub struct Documents<T = String>(HashMap<String, Doc<T>>);

impl<T> Default for Documents<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Clone + PartialEq + for<'a> From<&'a str>> Documents<T> {
    fn buffer(&self, path: &str) -> Option<&Buffer<T>> {
        match self.0.get(path)? {
            Doc::Open(buffer) => Some(buffer),
            _ => None,
        }
    }

    fn buffer_mut(&mut self, path: &str) -> Option<&mut Buffer<T>> {
        match self.0.get_mut(path)? {
            Doc::Open(buffer) => Some(buffer),
            _ => None,
        }
    }

    /// Annonce une ouverture. Vrai : le fichier est à lire ; faux : il est déjà ouvert, ou en
    /// cours de lecture.
    pub fn opening(&mut self, path: &str) -> bool {
        if matches!(self.0.get(path), Some(Doc::Loading | Doc::Open(_))) {
            return false;
        }
        self.0.insert(path.to_string(), Doc::Loading);
        true
    }

    /// Résultat de la lecture ; renvoie le texte à éditer, si c'en est un. Sans effet si le
    /// document a été fermé pendant la lecture, ou s'il est déjà ouvert.
    pub fn opened(&mut self, path: &str, content: Result<FileContent>) -> Option<&T> {
        let doc = self.0.get_mut(path)?;
        if matches!(doc, Doc::Loading) {
            *doc = match content {
                Ok(FileContent::Text { content }) => {
                    let (text, format) = Format::decode(&content);
                    let text = T::from(&text);
                    Doc::Open(Buffer {
                        saved: text.clone(),
                        text,
                        format,
                        conflict: None,
                    })
                }
                Ok(FileContent::Binary) => Doc::Binary,
                Ok(FileContent::TooLarge { size }) => Doc::TooLarge(size),
                Err(e) => Doc::Error(e.to_string()),
            };
        }
        self.text(path)
    }

    pub fn close(&mut self, path: &str) {
        self.0.remove(path);
    }

    pub fn status(&self, path: &str) -> Option<Status<'_>> {
        Some(match self.0.get(path)? {
            Doc::Loading => Status::Loading,
            Doc::Open(_) => Status::Ready,
            Doc::Binary => Status::Binary,
            Doc::TooLarge(size) => Status::TooLarge { size: *size },
            Doc::Error(message) => Status::Error { message },
        })
    }

    pub fn text(&self, path: &str) -> Option<&T> {
        self.buffer(path).map(|b| &b.text)
    }

    /// Fichiers dont le tampon est ouvert : ceux à relire quand le disque change.
    pub fn open_paths(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|(_, doc)| matches!(doc, Doc::Open(_)))
            .map(|(path, _)| path.as_str())
    }

    /// Le tampon a des modifications non enregistrées. Revenir au texte enregistré (annulation)
    /// les efface.
    pub fn is_dirty(&self, path: &str) -> bool {
        self.buffer(path).is_some_and(|b| b.text != b.saved)
    }

    pub fn has_conflict(&self, path: &str) -> bool {
        self.buffer(path).is_some_and(|b| b.conflict.is_some())
    }

    /// Les fins de ligne du fichier sont des CRLF.
    pub fn is_crlf(&self, path: &str) -> bool {
        self.buffer(path).is_some_and(|b| b.format.crlf)
    }

    /// Texte de l'éditeur après une modification.
    pub fn edited(&mut self, path: &str, text: T) {
        if let Some(buffer) = self.buffer_mut(path) {
            buffer.text = text;
        }
    }

    /// Contenu à écrire, dans la forme d'origine du fichier. Un conflit n'empêche pas
    /// d'enregistrer : le tampon remplace alors la version du disque.
    pub fn to_save(&self, path: &str) -> Option<Save<T>>
    where
        T: ToString,
    {
        self.buffer(path).map(|b| Save {
            text: b.text.clone(),
            content: b.format.encode(&b.text.to_string()),
        })
    }

    /// Écriture réussie de `text` (celui de [`Save`]) : ce qui a été tapé pendant l'écriture reste
    /// à enregistrer.
    pub fn saved(&mut self, path: &str, text: T) {
        if let Some(buffer) = self.buffer_mut(path) {
            buffer.saved = text;
            buffer.conflict = None;
        }
    }

    /// Un fichier ouvert a changé sur le disque (typiquement : Claude vient de l'éditer). Sans
    /// modification locale, il est rechargé ; sinon le conflit est signalé plutôt que d'écraser le
    /// travail en cours. Un fichier devenu illisible ou binaire laisse le tampon tel quel ; un
    /// fichier supprimé n'est pas à signaler ici.
    pub fn disk_changed(&mut self, path: &str, content: &FileContent) -> DiskChange<T> {
        self.reread(path, content, false)
    }

    /// Conflit tranché pour le disque : les modifications locales sont abandonnées.
    pub fn discard(&mut self, path: &str, content: &FileContent) -> DiskChange<T> {
        self.reread(path, content, true)
    }

    /// Conflit tranché pour le tampon : la version du disque est connue, et ne sera plus signalée.
    /// Le tampon reste à enregistrer.
    pub fn keep(&mut self, path: &str) {
        if let Some(buffer) = self.buffer_mut(path)
            && let Some((disk, format)) = buffer.conflict.take()
        {
            buffer.saved = disk;
            buffer.format = format;
        }
    }

    /// Le fichier `old` s'appelle maintenant `new` : son tampon suit, tel quel.
    pub fn renamed(&mut self, old: &str, new: &str) {
        if let Some(doc) = self.0.remove(old) {
            self.0.insert(new.to_string(), doc);
        }
    }

    fn reread(&mut self, path: &str, content: &FileContent, discard: bool) -> DiskChange<T> {
        let (Some(buffer), FileContent::Text { content }) = (self.buffer_mut(path), content) else {
            return DiskChange::Unchanged;
        };
        let (disk, format) = Format::decode(content);
        let disk = T::from(&disk);
        // Le tampon est déjà celui du disque.
        if buffer.text == disk {
            buffer.saved = disk;
            buffer.format = format;
            buffer.conflict = None;
            return DiskChange::Unchanged;
        }
        if !discard && buffer.text != buffer.saved {
            // Fichier réécrit à l'identique, ou revenu à la version connue : rien à trancher.
            if disk == buffer.saved {
                buffer.conflict = None;
                return DiskChange::Unchanged;
            }
            buffer.conflict = Some((disk, format));
            return DiskChange::Conflict;
        }
        *buffer = Buffer {
            text: disk.clone(),
            saved: disk.clone(),
            format,
            conflict: None,
        };
        DiskChange::Reloaded(disk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    const P: &str = "/p/a.rs";

    fn file(content: &str) -> FileContent {
        FileContent::Text {
            content: content.into(),
        }
    }

    fn open(content: &str) -> Documents {
        let mut docs = Documents::default();
        assert!(docs.opening(P));
        docs.opened(P, Ok(file(content)));
        docs
    }

    #[test]
    fn a_document_is_read_once() {
        let mut docs = Documents::<String>::default();
        assert_eq!(docs.status(P), None);
        assert!(docs.opening(P));
        assert_eq!(docs.status(P), Some(Status::Loading));
        assert!(!docs.opening(P));
        assert_eq!(docs.opened(P, Ok(file("a"))).unwrap(), "a");
        assert_eq!(docs.status(P), Some(Status::Ready));
        assert!(!docs.opening(P));
        // Une seconde lecture n'écrase pas le tampon.
        docs.edited(P, "ab".into());
        assert_eq!(docs.opened(P, Ok(file("a"))).unwrap(), "ab");
        assert_eq!(docs.open_paths().collect::<Vec<_>>(), [P]);
        docs.close(P);
        assert_eq!((docs.status(P), docs.is_dirty(P)), (None, false));
        // Fermé pendant la lecture.
        assert!(docs.opening(P));
        docs.close(P);
        assert_eq!(docs.opened(P, Ok(file("a"))), None);
        assert_eq!(docs.status(P), None);
    }

    #[test]
    fn a_file_that_cannot_be_edited_can_be_tried_again() {
        let mut docs = Documents::<String>::default();
        let mut status = |content| {
            assert!(docs.opening(P));
            assert_eq!(docs.opened(P, content), None);
            assert_eq!(docs.open_paths().count(), 0);
            format!("{:?}", docs.status(P).unwrap())
        };
        assert_eq!(status(Ok(FileContent::Binary)), "Binary");
        assert_eq!(status(Ok(FileContent::TooLarge { size: 9 })), "TooLarge { size: 9 }");
        assert_eq!(status(Err(Error::msg("refusé"))), "Error { message: \"refusé\" }");
    }

    #[test]
    fn a_buffer_is_dirty_until_saved_or_undone() {
        let mut docs = open("a");
        docs.edited(P, "ab".into());
        assert!(docs.is_dirty(P));
        docs.edited(P, "a".into());
        assert!(!docs.is_dirty(P));
        docs.edited(P, "ab".into());
        let save = docs.to_save(P).unwrap();
        // Frappe pendant l'écriture : elle reste à enregistrer.
        docs.edited(P, "abc".into());
        docs.saved(P, save.text);
        assert!(docs.is_dirty(P));
        let save = docs.to_save(P).unwrap();
        docs.saved(P, save.text);
        assert!(!docs.is_dirty(P));
    }

    #[test]
    fn a_clean_buffer_follows_the_disk() {
        let mut docs = open("a");
        assert_eq!(docs.disk_changed(P, &file("a")), DiskChange::Unchanged);
        assert_eq!(docs.disk_changed(P, &file("b")), DiskChange::Reloaded("b".into()));
        assert_eq!((docs.text(P).unwrap().as_str(), docs.is_dirty(P)), ("b", false));
        assert_eq!(docs.disk_changed(P, &FileContent::Binary), DiskChange::Unchanged);
        assert_eq!(docs.disk_changed("/autre", &file("b")), DiskChange::Unchanged);
        assert_eq!(docs.text(P).unwrap(), "b");
    }

    #[test]
    fn a_dirty_buffer_is_never_overwritten() {
        let mut docs = open("a");
        docs.edited(P, "local".into());
        // Réécrit à l'identique : pas de conflit.
        assert_eq!(docs.disk_changed(P, &file("a")), DiskChange::Unchanged);
        assert!(!docs.has_conflict(P));
        assert_eq!(docs.disk_changed(P, &file("disque")), DiskChange::Conflict);
        assert!(docs.has_conflict(P) && docs.is_dirty(P));
        assert_eq!(docs.text(P).unwrap(), "local");
        // Le disque revient à la version connue, ou rejoint le tampon.
        docs.disk_changed(P, &file("a"));
        assert!(!docs.has_conflict(P) && docs.is_dirty(P));
        docs.disk_changed(P, &file("disque"));
        assert_eq!(docs.disk_changed(P, &file("local")), DiskChange::Unchanged);
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));
    }

    #[test]
    fn a_conflict_is_settled_either_way() {
        let conflict = || {
            let mut docs = open("a");
            docs.edited(P, "local".into());
            docs.disk_changed(P, &file("disque"));
            docs
        };
        let mut docs = conflict();
        assert_eq!(docs.discard(P, &file("disque")), DiskChange::Reloaded("disque".into()));
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        let mut docs = conflict();
        let save = docs.to_save(P).unwrap();
        assert_eq!(save.content, "local");
        docs.saved(P, save.text);
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        // Gardé : la même version du disque ne redemande rien, une autre si.
        let mut docs = conflict();
        docs.keep(P);
        assert!(!docs.has_conflict(P) && docs.is_dirty(P));
        assert_eq!(docs.disk_changed(P, &file("disque")), DiskChange::Unchanged);
        assert_eq!(docs.disk_changed(P, &file("autre")), DiskChange::Conflict);
        assert_eq!(docs.text(P).unwrap(), "local");
    }

    #[test]
    fn a_renamed_file_keeps_its_buffer() {
        let mut docs = open("a");
        docs.edited(P, "local".into());
        docs.renamed(P, "/p/b.rs");
        assert_eq!(docs.status(P), None);
        assert!(docs.is_dirty("/p/b.rs"));
        assert_eq!(docs.text("/p/b.rs").unwrap(), "local");
    }

    #[test]
    fn the_form_of_the_file_is_kept() {
        let mut docs = open("\u{feff}é\r\nà\r\n");
        assert_eq!(docs.text(P).unwrap(), "é\nà\n");
        docs.edited(P, "ê\nà\n".into());
        assert_eq!(docs.to_save(P).unwrap().content, "\u{feff}ê\r\nà\r\n");
        // Seules les fins de ligne changent sur le disque : le tampon suit sans rechargement.
        docs.edited(P, "é\nà\n".into());
        assert_eq!(docs.disk_changed(P, &file("é\nà\n")), DiskChange::Unchanged);
        assert_eq!(docs.to_save(P).unwrap().content, "é\nà\n");
        // Fins de ligne mélangées : gardées telles quelles.
        let docs = open("a\r\nb\n");
        assert_eq!(docs.to_save(P).unwrap().content, "a\r\nb\n");
    }
}

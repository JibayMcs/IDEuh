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
//! comparaison sont peu coûteuses. Chaque texte donné ici vient avec sa longueur en octets, qui lui
//! sert d'empreinte : deux textes de longueurs différentes ne sont jamais comparés caractère par
//! caractère, ce qui garde le coût d'une frappe indépendant de la taille du fichier. À longueur
//! égale, la comparaison s'arrête à la première différence. Un compteur de modifications évite aussi
//! de comparer le tampon au texte qui vient d'être enregistré quand rien n'a été tapé entre-temps.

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
/// CRLF. Partagée par l'éditeur natif et le cœur : une seule façon de lire et d'écrire la forme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Format {
    crlf: bool,
    bom: bool,
}

impl Format {
    /// Sépare le texte de sa forme. Un mélange de fins de ligne est gardé tel quel.
    pub fn decode(content: &str) -> (String, Self) {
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

    /// Les fins de ligne du fichier sont des CRLF.
    pub fn is_crlf(self) -> bool {
        self.crlf
    }

    /// Le contenu à écrire : le texte rendu dans la forme d'origine du fichier.
    pub fn encode(self, text: &str) -> String {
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

/// Un texte et sa longueur en octets.
#[derive(Debug, Clone)]
struct Version<T> {
    text: T,
    len: usize,
}

impl<T: PartialEq> Version<T> {
    /// Diffère de `other` : la longueur d'abord, le texte seulement si elle est égale.
    fn differs(&self, other: &Self) -> bool {
        self.len != other.len || self.text != other.text
    }
}

fn version<T: for<'a> From<&'a str>>(text: &str) -> Version<T> {
    Version {
        text: T::from(text),
        len: text.len(),
    }
}

/// Version du disque qui diffère du tampon, à trancher par l'utilisateur.
#[derive(Debug)]
struct Conflict<T> {
    disk: Version<T>,
    format: Format,
    /// L'écriture en cours remplace cette version en connaissance de cause : elle était déjà signalée
    /// quand l'utilisateur a enregistré.
    overwritten: bool,
    /// Le disque a changé pendant une écriture, réussie depuis : on ne sait pas laquelle des deux
    /// versions y est restée. Le document compte comme modifié jusqu'à la relecture suivante.
    raced: bool,
}

#[derive(Debug)]
struct Buffer<T> {
    text: Version<T>,
    /// Nombre de modifications du texte, pour savoir s'il a changé sans le comparer.
    edits: u64,
    /// `edits` au dernier [`Documents::to_save`].
    saving: Option<u64>,
    /// Dernière version lue ou écrite sur le disque.
    saved: Version<T>,
    /// `text` diffère de `saved`. Recalculé à chaque changement, pas à chaque lecture.
    dirty: bool,
    format: Format,
    /// Version du disque, quand il a changé alors que le tampon a des modifications non
    /// enregistrées.
    conflict: Option<Conflict<T>>,
}

impl<T: Clone + PartialEq> Buffer<T> {
    fn new(version: Version<T>, format: Format) -> Self {
        Self {
            saved: version.clone(),
            text: version,
            edits: 0,
            saving: None,
            dirty: false,
            format,
            conflict: None,
        }
    }

    fn settle(&mut self) {
        self.dirty = self.text.differs(&self.saved);
    }

    fn raced(&self) -> bool {
        self.conflict.as_ref().is_some_and(|c| c.raced)
    }
}

#[derive(Debug)]
enum Doc<T> {
    Loading,
    Open(Buffer<T>),
    Binary,
    TooLarge(u64),
    Error(String),
}

/// Écriture à faire ; `text` (de longueur `len`) est à rendre à [`Documents::saved`] une fois
/// `content` écrit.
#[derive(Debug, Clone, PartialEq)]
pub struct Save<T> {
    pub text: T,
    pub len: usize,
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
    /// Version du disque demandée ([`Documents::discard`]), mais le fichier est devenu binaire ou trop
    /// gros : le tampon et le conflit restent tels quels, et c'est à dire.
    Unreadable,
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
                    Doc::Open(Buffer::new(version(&text), format))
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
        self.buffer(path).map(|b| &b.text.text)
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
        self.buffer(path).is_some_and(|b| b.dirty || b.raced())
    }

    /// Le disque a changé alors que le tampon a des modifications non enregistrées. Le conflit
    /// n'est plus signalé quand le texte revient à la version enregistrée : rien n'est à trancher.
    pub fn has_conflict(&self, path: &str) -> bool {
        self.buffer(path)
            .is_some_and(|b| b.raced() || (b.dirty && b.conflict.is_some()))
    }

    /// Les fins de ligne du fichier sont des CRLF.
    pub fn is_crlf(&self, path: &str) -> bool {
        self.buffer(path).is_some_and(|b| b.format.crlf)
    }

    /// Texte de l'éditeur après une modification, et sa longueur en octets.
    pub fn edited(&mut self, path: &str, text: T, len: usize) {
        if let Some(buffer) = self.buffer_mut(path) {
            buffer.text = Version { text, len };
            buffer.edits += 1;
            buffer.settle();
        }
    }

    /// Contenu à écrire, dans la forme d'origine du fichier. Un conflit n'empêche pas
    /// d'enregistrer : le tampon remplace alors la version du disque qui a été signalée.
    pub fn to_save(&mut self, path: &str) -> Option<Save<T>>
    where
        T: ToString,
    {
        let buffer = self.buffer_mut(path)?;
        buffer.saving = Some(buffer.edits);
        if let Some(conflict) = &mut buffer.conflict {
            conflict.overwritten = true;
        }
        Some(Save {
            text: buffer.text.text.clone(),
            len: buffer.text.len,
            content: buffer.format.encode(&buffer.text.text.to_string()),
        })
    }

    /// Écriture réussie de `text` (de longueur `len`, ceux de [`Save`]) : ce qui a été tapé
    /// pendant l'écriture reste à enregistrer.
    ///
    /// Le conflit signalé avant l'enregistrement est tranché. Celui d'une version arrivée sur le
    /// disque pendant l'écriture reste, sauf si c'est le texte écrit : personne n'a choisi de la
    /// remplacer, et elle a pu passer après. La relecture qui suit une écriture tranche : elle retrouve
    /// le texte écrit, ou confirme le conflit.
    pub fn saved(&mut self, path: &str, text: T, len: usize) {
        if let Some(buffer) = self.buffer_mut(path) {
            buffer.saved = Version { text, len };
            let conflict = buffer.conflict.take();
            buffer.conflict = conflict
                .filter(|c| !c.overwritten && c.disk.differs(&buffer.saved))
                .map(|c| Conflict { raced: true, ..c });
            if buffer.saving.take() == Some(buffer.edits) {
                buffer.dirty = false;
            } else {
                buffer.settle();
            }
        }
    }

    /// Un fichier ouvert a changé sur le disque (typiquement : Claude vient de l'éditer). Sans
    /// modification locale, il est rechargé ; sinon le conflit est signalé plutôt que d'écraser le
    /// travail en cours. Un fichier devenu illisible ou binaire laisse le tampon tel quel ; un
    /// fichier supprimé n'est pas à signaler ici.
    pub fn disk_changed(&mut self, path: &str, content: &FileContent) -> DiskChange<T> {
        self.reread(path, content, false)
    }

    /// Conflit tranché pour le disque : les modifications locales sont abandonnées, sauf si le fichier
    /// n'est plus du texte à éditer ([`DiskChange::Unreadable`]).
    pub fn discard(&mut self, path: &str, content: &FileContent) -> DiskChange<T> {
        if self.buffer(path).is_some() && !matches!(content, FileContent::Text { .. }) {
            return DiskChange::Unreadable;
        }
        self.reread(path, content, true)
    }

    /// Conflit tranché pour le tampon : la version du disque est connue, et ne sera plus signalée.
    /// Le tampon reste à enregistrer.
    pub fn keep(&mut self, path: &str) {
        if let Some(buffer) = self.buffer_mut(path)
            && let Some(conflict) = buffer.conflict.take()
        {
            buffer.saved = conflict.disk;
            buffer.format = conflict.format;
            buffer.settle();
        }
    }

    /// Le fichier `old` s'appelle maintenant `new` : son tampon suit, tel quel.
    ///
    /// `new` doit être libre : l'appelant ferme ou met de côté ce qui l'occupe avant, sans quoi le
    /// document qui s'y trouvait est remplacé sans avertissement.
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
        let disk: Version<T> = version(&disk);
        // Le tampon est déjà celui du disque.
        if !buffer.text.differs(&disk) {
            buffer.saved = disk;
            buffer.format = format;
            buffer.conflict = None;
            buffer.settle();
            return DiskChange::Unchanged;
        }
        let raced = buffer.raced();
        if !discard && (buffer.dirty || raced) {
            // Fichier réécrit à l'identique, ou revenu à la version connue : rien à trancher.
            if !disk.differs(&buffer.saved) {
                buffer.conflict = None;
                return DiskChange::Unchanged;
            }
            // Même version relue pendant l'écriture qui la remplace : rien de nouveau.
            let overwritten = matches!(&buffer.conflict, Some(c) if c.overwritten && !disk.differs(&c.disk));
            buffer.conflict = Some(Conflict {
                disk,
                format,
                overwritten,
                raced,
            });
            return DiskChange::Conflict;
        }
        let reloaded = disk.text.clone();
        *buffer = Buffer::new(disk, format);
        DiskChange::Reloaded(reloaded)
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

    /// Frappe : le texte de l'éditeur devient `text`.
    fn edit(docs: &mut Documents, text: &str) {
        docs.edited(P, text.into(), text.len());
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
        edit(&mut docs, "ab");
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
        edit(&mut docs, "ab");
        assert!(docs.is_dirty(P));
        edit(&mut docs, "a");
        assert!(!docs.is_dirty(P));
        edit(&mut docs, "ab");
        let save = docs.to_save(P).unwrap();
        // Frappe pendant l'écriture : elle reste à enregistrer.
        edit(&mut docs, "abc");
        docs.saved(P, save.text, save.len);
        assert!(docs.is_dirty(P));
        let save = docs.to_save(P).unwrap();
        docs.saved(P, save.text, save.len);
        assert!(!docs.is_dirty(P));
    }

    #[test]
    fn a_text_of_the_same_length_is_compared_in_full() {
        let mut docs = open("ab");
        edit(&mut docs, "ba");
        assert!(docs.is_dirty(P));
        edit(&mut docs, "ab");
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
        edit(&mut docs, "local");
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
    fn a_conflict_ends_when_the_text_is_back_to_the_saved_version() {
        let mut docs = open("a");
        edit(&mut docs, "local");
        assert_eq!(docs.disk_changed(P, &file("disque")), DiskChange::Conflict);
        assert!(docs.has_conflict(P));
        // Annulation jusqu'à la version enregistrée : plus rien à trancher.
        edit(&mut docs, "a");
        assert!(!docs.is_dirty(P) && !docs.has_conflict(P));
        // Le tampon propre suit de nouveau le disque.
        assert_eq!(
            docs.disk_changed(P, &file("disque")),
            DiskChange::Reloaded("disque".into())
        );
    }

    #[test]
    fn a_conflict_is_settled_either_way() {
        let conflict = || {
            let mut docs = open("a");
            edit(&mut docs, "local");
            docs.disk_changed(P, &file("disque"));
            docs
        };
        let mut docs = conflict();
        assert_eq!(docs.discard(P, &file("disque")), DiskChange::Reloaded("disque".into()));
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        let mut docs = conflict();
        let save = docs.to_save(P).unwrap();
        assert_eq!(save.content, "local");
        docs.saved(P, save.text, save.len);
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        // Gardé : la même version du disque ne redemande rien, une autre si.
        let mut docs = conflict();
        docs.keep(P);
        assert!(!docs.has_conflict(P) && docs.is_dirty(P));
        assert_eq!(docs.disk_changed(P, &file("disque")), DiskChange::Unchanged);
        assert_eq!(docs.disk_changed(P, &file("autre")), DiskChange::Conflict);
        assert_eq!(docs.text(P).unwrap(), "local");
    }

    /// Un autre programme écrit le fichier entre la demande d'enregistrement et sa fin.
    #[test]
    fn a_change_during_a_save_is_still_a_conflict() {
        let race = |disk: &str| {
            let mut docs = open("a");
            edit(&mut docs, "local");
            let save = docs.to_save(P).unwrap();
            docs.disk_changed(P, &file(disk));
            docs.saved(P, save.text, save.len);
            docs
        };
        // Le disque avait déjà le texte écrit.
        let docs = race("local");
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        let mut docs = race("disque");
        assert!(docs.has_conflict(P) && docs.is_dirty(P));
        // Relecture : l'autre version est restée, l'enregistrement est perdu et à trancher.
        assert_eq!(docs.disk_changed(P, &file("disque")), DiskChange::Conflict);
        assert!(docs.has_conflict(P) && docs.is_dirty(P));
        assert_eq!(docs.text(P).unwrap(), "local");
        // Enregistrer de nouveau la remplace, cette fois en connaissance de cause.
        let save = docs.to_save(P).unwrap();
        docs.disk_changed(P, &file("disque"));
        docs.saved(P, save.text, save.len);
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        // Relecture : c'est notre texte qui est resté.
        let mut docs = race("disque");
        assert_eq!(docs.disk_changed(P, &file("local")), DiskChange::Unchanged);
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));

        // Le même, avec une frappe pendant l'écriture.
        let mut docs = race("disque");
        edit(&mut docs, "local2");
        assert_eq!(docs.disk_changed(P, &file("local")), DiskChange::Unchanged);
        assert!(!docs.has_conflict(P) && docs.is_dirty(P));

        // L'utilisateur garde son texte, ou reprend le disque.
        let mut docs = race("disque");
        docs.keep(P);
        assert!(!docs.has_conflict(P) && docs.is_dirty(P));
        let mut docs = race("disque");
        assert_eq!(docs.discard(P, &file("disque")), DiskChange::Reloaded("disque".into()));
        assert!(!docs.has_conflict(P) && !docs.is_dirty(P));
    }

    #[test]
    fn discarding_for_a_file_that_is_no_longer_text_is_reported() {
        let mut docs = open("a");
        edit(&mut docs, "local");
        docs.disk_changed(P, &file("disque"));
        for content in [FileContent::Binary, FileContent::TooLarge { size: 9 }] {
            assert_eq!(docs.discard(P, &content), DiskChange::Unreadable);
            assert!(docs.has_conflict(P));
            assert_eq!(docs.text(P).unwrap(), "local");
        }
        assert_eq!(docs.discard("/autre", &FileContent::Binary), DiskChange::Unchanged);
    }

    /// Texte dont les comparaisons sont comptées.
    #[derive(Debug, Clone)]
    struct Counted(String);

    thread_local! {
        static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl From<&str> for Counted {
        fn from(text: &str) -> Self {
            Self(text.into())
        }
    }

    impl std::fmt::Display for Counted {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    #[test]
    fn typing_and_saving_do_not_compare_the_whole_text() {
        let mut docs = Documents::<Counted>::default();
        docs.opening(P);
        docs.opened(P, Ok(file("a")));
        for text in ["ab", "abc", "abcd"] {
            docs.edited(P, text.into(), text.len());
        }
        let save = docs.to_save(P).unwrap();
        docs.saved(P, save.text, save.len);
        assert!(!docs.is_dirty(P));
        assert_eq!(COMPARED.get(), 0);
    }

    #[test]
    fn a_renamed_file_keeps_its_buffer() {
        let mut docs = open("a");
        edit(&mut docs, "local");
        docs.renamed(P, "/p/b.rs");
        assert_eq!(docs.status(P), None);
        assert!(docs.is_dirty("/p/b.rs"));
        assert_eq!(docs.text("/p/b.rs").unwrap(), "local");
    }

    #[test]
    fn the_form_of_the_file_is_kept() {
        let mut docs = open("\u{feff}é\r\nà\r\n");
        assert_eq!(docs.text(P).unwrap(), "é\nà\n");
        edit(&mut docs, "ê\nà\n");
        assert_eq!(docs.to_save(P).unwrap().content, "\u{feff}ê\r\nà\r\n");
        // Seules les fins de ligne changent sur le disque : le tampon suit sans rechargement.
        edit(&mut docs, "é\nà\n");
        assert_eq!(docs.disk_changed(P, &file("é\nà\n")), DiskChange::Unchanged);
        assert_eq!(docs.to_save(P).unwrap().content, "é\nà\n");
        // Fins de ligne mélangées : gardées telles quelles.
        let mut docs = open("a\r\nb\n");
        assert_eq!(docs.to_save(P).unwrap().content, "a\r\nb\n");
    }

    #[test]
    fn the_format_is_shared_by_decode_and_encode() {
        let (text, format) = Format::decode("\u{feff}a\r\nb\r\n");
        assert_eq!((text.as_str(), format.bom, format.crlf), ("a\nb\n", true, true));
        assert_eq!(format.encode("c\nd\n"), "\u{feff}c\r\nd\r\n");
        assert_eq!(Format::default().encode("x\r\ny"), "x\r\ny");
    }
}

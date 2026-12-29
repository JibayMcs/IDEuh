//! Modèle des onglets de fichiers : ordre, onglet actif, renommages. Sans affichage ni disque.

use std::path::{Path, PathBuf};

pub struct Tab<T> {
    /// Stable tant que l'onglet est ouvert, même si le fichier est renommé.
    pub id: u64,
    pub path: PathBuf,
    pub data: T,
}

pub struct Tabs<T> {
    items: Vec<Tab<T>>,
    active: Option<u64>,
    last_id: u64,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            active: None,
            last_id: 0,
        }
    }
}

/// Onglets à fermer, par rapport à celui du menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Others,
}

impl<T> Tabs<T> {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Tab<T>> {
        self.items.iter()
    }

    pub fn get(&self, id: u64) -> Option<&Tab<T>> {
        self.items.iter().find(|tab| tab.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Tab<T>> {
        self.items.iter_mut().find(|tab| tab.id == id)
    }

    pub fn at(&self, index: usize) -> Option<&Tab<T>> {
        self.items.get(index)
    }

    pub fn index(&self, id: u64) -> Option<usize> {
        self.items.iter().position(|tab| tab.id == id)
    }

    pub fn find(&self, path: &Path) -> Option<&Tab<T>> {
        self.items.iter().find(|tab| tab.path == path)
    }

    pub fn find_mut(&mut self, path: &Path) -> Option<&mut Tab<T>> {
        self.items.iter_mut().find(|tab| tab.path == path)
    }

    pub fn active(&self) -> Option<&Tab<T>> {
        self.get(self.active?)
    }

    pub fn activate(&mut self, id: u64) {
        if self.index(id).is_some() {
            self.active = Some(id);
        }
    }

    /// Ajoute un onglet à la fin. Le fichier ne doit pas être déjà ouvert.
    pub fn push(&mut self, path: PathBuf, data: T) -> u64 {
        self.last_id += 1;
        self.items.push(Tab {
            id: self.last_id,
            path,
            data,
        });
        self.last_id
    }

    /// Ferme un onglet ; s'il était actif, son voisin de droite prend la place, sinon le dernier.
    pub fn close(&mut self, id: u64) -> Option<Tab<T>> {
        let index = self.index(id)?;
        let closed = self.items.remove(index);
        if self.active == Some(id) {
            let next = index.min(self.items.len().saturating_sub(1));
            self.active = self.items.get(next).map(|tab| tab.id);
        }
        Some(closed)
    }

    /// Déplace l'onglet de la position `from` à la position `to`.
    pub fn reorder(&mut self, from: usize, to: usize) {
        if from < self.items.len() && to < self.items.len() {
            let tab = self.items.remove(from);
            self.items.insert(to, tab);
        }
    }

    /// Met les onglets de `ids` en tête, dans cet ordre.
    pub fn put_first(&mut self, ids: &[u64]) {
        let rank = |tab: &Tab<T>| ids.iter().position(|id| *id == tab.id);
        self.items
            .sort_by_key(|tab| rank(tab).unwrap_or(usize::MAX));
    }

    pub fn beside(&self, id: u64, side: Side) -> Vec<u64> {
        let Some(at) = self.index(id) else {
            return Vec::new();
        };
        let kept = |index: usize| match side {
            Side::Left => index < at,
            Side::Right => index > at,
            Side::Others => index != at,
        };
        let tabs = self.items.iter().enumerate();
        tabs.filter(|(index, _)| kept(*index))
            .map(|(_, tab)| tab.id)
            .collect()
    }

    /// Onglets du fichier `path`, ou des fichiers du dossier `path`.
    pub fn under(&self, path: &Path) -> Vec<u64> {
        let tabs = self.items.iter();
        tabs.filter(|tab| tab.path.starts_with(path))
            .map(|tab| tab.id)
            .collect()
    }
}

/// Chemin de `path` après le renommage de `old` (lui-même ou un dossier parent) en `new`.
pub fn renamed(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    // `join` d'un reste vide ajouterait un séparateur final.
    Some(match rest.as_os_str().is_empty() {
        true => new.to_path_buf(),
        false => new.join(rest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(names: &[&str]) -> Tabs<()> {
        let mut tabs = Tabs::default();
        for name in names {
            let id = tabs.push(PathBuf::from(name), ());
            tabs.activate(id);
        }
        tabs
    }

    fn names(tabs: &Tabs<()>) -> String {
        let names: Vec<_> = tabs.iter().map(|t| t.path.to_string_lossy()).collect();
        names.join(" ")
    }

    fn active(tabs: &Tabs<()>) -> Option<String> {
        tabs.active().map(|t| t.path.to_string_lossy().into_owned())
    }

    #[test]
    fn closing_activates_the_neighbour() {
        let mut tabs = open(&["a", "b", "c"]);
        tabs.activate(2);
        tabs.close(2);
        assert_eq!(
            (names(&tabs), active(&tabs)),
            ("a c".into(), Some("c".into()))
        );
        tabs.close(3);
        assert_eq!(active(&tabs), Some("a".into()));
        // Un onglet inactif ne change pas l'onglet actif.
        let id = tabs.push("d".into(), ());
        tabs.close(id);
        assert_eq!(active(&tabs), Some("a".into()));
        tabs.close(1);
        assert_eq!(active(&tabs), None);
        assert!(tabs.close(1).is_none());
    }

    #[test]
    fn reordering_keeps_the_active_tab() {
        let mut tabs = open(&["a", "b", "c"]);
        tabs.reorder(2, 0);
        assert_eq!(
            (names(&tabs), active(&tabs)),
            ("c a b".into(), Some("c".into()))
        );
        tabs.reorder(0, 9);
        assert_eq!(names(&tabs), "c a b");
        tabs.put_first(&[2, 1]);
        assert_eq!(names(&tabs), "b a c");
        assert_eq!(tabs.beside(1, Side::Left), [2]);
        assert_eq!(tabs.beside(1, Side::Right), [3]);
        assert_eq!(tabs.beside(1, Side::Others), [2, 3]);
    }

    #[test]
    fn a_renamed_folder_moves_its_files() {
        let moved = |path: &str| renamed(Path::new(path), Path::new("/p/a"), Path::new("/p/b"));
        assert_eq!(moved("/p/a"), Some("/p/b".into()));
        assert_eq!(moved("/p/a/x.rs"), Some("/p/b/x.rs".into()));
        assert_eq!(moved("/p/ab"), None);
        assert_eq!(open(&["/p/a/x", "/p/ab"]).under(Path::new("/p/a")), [1]);
    }
}

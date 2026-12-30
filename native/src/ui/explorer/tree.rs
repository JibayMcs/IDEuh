//! État de l'arbre des fichiers, sans affichage ni disque : dossiers lus, dépliés, lignes
//! visibles, curseur, saisie en cours et états Git.
//!
//! Le modèle ne lit rien lui-même : chaque opération rend la liste des dossiers à lire
//! ([`Reads`]), et le résultat lui est rendu par [`Tree::receive`]. Un dossier n'est lu qu'à son
//! ouverture, et oublié quand on le replie : le rouvrir le relit.
//!
//! Les chemins sont ceux du cœur : absolus, séparés par `/`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ideuh_core::fs::DirEntry;
use ideuh_core::git::ChangeKind;

/// Dossiers dont la lecture est à lancer.
pub type Reads = Vec<String>;

/// Saisie dans l'arbre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    Create { dir: String, is_dir: bool },
    Rename { path: String },
}

/// Ligne visible. Elle désigne une entrée dans la liste de son dossier, sans la copier.
#[derive(Clone)]
pub enum Row {
    Entry {
        listing: Arc<Vec<DirEntry>>,
        index: usize,
        depth: usize,
    },
    /// Saisie du nom d'un élément à créer.
    NewEntry { is_dir: bool, depth: usize },
    /// Dossier déplié dont la lecture est en cours.
    Loading { depth: usize },
}

impl Row {
    pub fn entry(&self) -> Option<&DirEntry> {
        match self {
            Self::Entry { listing, index, .. } => listing.get(*index),
            Self::NewEntry { .. } | Self::Loading { .. } => None,
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Self::Entry { depth, .. } | Self::NewEntry { depth, .. } | Self::Loading { depth } => {
                *depth
            }
        }
    }
}

/// `path` est `base` ou se trouve dessous.
pub fn is_under(path: &str, base: &str) -> bool {
    path.strip_prefix(base)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Dossier d'un chemin.
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `path` peut être déplacé dans `dir` : ni là où il est déjà, ni en lui-même.
pub fn can_move(path: &str, dir: &str) -> bool {
    dir != parent(path) && !is_under(dir, path)
}

/// Dernier élément d'un chemin.
pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

pub struct Tree {
    root: String,
    /// Dossiers dépliés, racine comprise. Un dossier caché sous un parent replié le reste.
    expanded: HashSet<String>,
    /// Contenu des dossiers lus.
    listings: HashMap<String, Arc<Vec<DirEntry>>>,
    /// Lectures en cours ; `true` : à relancer à l'arrivée, le dossier a changé depuis.
    reading: HashMap<String, bool>,
    rows: Vec<Row>,
    cursor: Option<String>,
    edit: Option<Edit>,
    changes: HashMap<String, ChangeKind>,
}

impl Tree {
    pub fn new(root: String) -> (Self, Reads) {
        let mut tree = Self {
            expanded: HashSet::from([root.clone()]),
            root,
            listings: HashMap::new(),
            reading: HashMap::new(),
            rows: Vec::new(),
            cursor: None,
            edit: None,
            changes: HashMap::new(),
        };
        let root = tree.root.clone();
        let reads = tree.read(vec![root]);
        tree.rebuild();
        (tree, reads)
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Dossiers dépliés, racine comprise, dans l'ordre alphabétique.
    pub fn expanded(&self) -> Vec<String> {
        let mut dirs: Vec<String> = self.expanded.iter().cloned().collect();
        dirs.sort();
        dirs
    }

    pub fn is_expanded(&self, dir: &str) -> bool {
        self.expanded.contains(dir)
    }

    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn set_cursor(&mut self, path: impl Into<String>) {
        self.cursor = Some(path.into());
    }

    /// Ligne d'une entrée, si elle est visible.
    pub fn position(&self, path: &str) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.entry().is_some_and(|e| e.path == path))
    }

    /// Ligne de la saisie en cours.
    pub fn edit_position(&self) -> Option<usize> {
        match self.edit.as_ref()? {
            Edit::Rename { path } => self.position(path),
            Edit::Create { .. } => self
                .rows
                .iter()
                .position(|row| matches!(row, Row::NewEntry { .. })),
        }
    }

    /// Entrée lue, visible ou non.
    pub fn entry(&self, path: &str) -> Option<&DirEntry> {
        self.listings
            .get(parent(path))?
            .iter()
            .find(|e| e.path == path)
    }

    pub fn change(&self, path: &str) -> Option<ChangeKind> {
        self.changes.get(path).copied()
    }

    pub fn set_changes(&mut self, changes: impl IntoIterator<Item = (String, ChangeKind)>) {
        self.changes = changes.into_iter().collect();
    }

    // -----------------------------------------------------------------------
    // Lectures
    // -----------------------------------------------------------------------

    /// Parmi `dirs`, ceux dont la lecture est à lancer ; les autres seront relus à leur arrivée.
    fn read(&mut self, dirs: Vec<String>) -> Reads {
        dirs.into_iter()
            .filter(|dir| match self.reading.get_mut(dir) {
                Some(again) => {
                    *again = true;
                    false
                }
                None => {
                    self.reading.insert(dir.clone(), false);
                    true
                }
            })
            .collect()
    }

    /// Résultat d'une lecture ; `None` : le dossier est illisible ou a disparu.
    pub fn receive(&mut self, dir: &str, entries: Option<Vec<DirEntry>>) -> Reads {
        let Some(again) = self.reading.remove(dir) else {
            // Lecture abandonnée : dossier replié, renommé ou supprimé entre-temps.
            return Vec::new();
        };
        let mut wanted = Vec::new();
        match entries {
            Some(entries) => {
                // Sous-dossiers disparus : on les oublie, sinon un homonyme créé plus tard
                // s'ouvrirait tout seul.
                if let Some(old) = self.listings.get(dir) {
                    let still: HashSet<&str> = entries
                        .iter()
                        .filter(|e| e.is_dir)
                        .map(|e| e.path.as_str())
                        .collect();
                    let gone: Vec<String> = old
                        .iter()
                        .filter(|e| e.is_dir && !still.contains(e.path.as_str()))
                        .map(|e| e.path.clone())
                        .collect();
                    for path in gone {
                        self.forget(&path);
                    }
                }
                // Sous-dossiers restés dépliés (réouverture, renommage) : à lire à leur tour.
                wanted.extend(
                    entries
                        .iter()
                        .filter(|e| {
                            e.is_dir
                                && self.expanded.contains(&e.path)
                                && !self.listings.contains_key(&e.path)
                                && !self.reading.contains_key(&e.path)
                        })
                        .map(|e| e.path.clone()),
                );
                self.listings.insert(dir.to_string(), Arc::new(entries));
                if again {
                    wanted.push(dir.to_string());
                }
            }
            None if dir == self.root => {
                self.listings.insert(dir.to_string(), Arc::default());
            }
            None => self.forget(dir),
        }
        let reads = self.read(wanted);
        self.rebuild();
        reads
    }

    /// Oublie un dossier disparu et tout ce qu'il contenait.
    fn forget(&mut self, base: &str) {
        self.expanded.retain(|p| !is_under(p, base));
        self.listings.retain(|p, _| !is_under(p, base));
        self.reading.retain(|p, _| !is_under(p, base));
    }

    /// Des chemins ont changé sur le disque : les dossiers lus qui les contiennent sont relus.
    pub fn changed(&mut self, paths: &[String]) -> Reads {
        let mut dirs: HashSet<&str> = HashSet::new();
        // Les règles d'exclusion ont changé : le grisé de tout l'arbre est à revoir.
        let ignore_rules = paths
            .iter()
            .any(|p| file_name(p) == ".gitignore" || p.ends_with("/info/exclude"));
        for path in paths {
            dirs.insert(parent(path));
            dirs.insert(path);
        }
        let mut dirs: Vec<String> = self
            .listings
            .keys()
            .chain(self.reading.keys())
            .filter(|dir| ignore_rules || dirs.contains(dir.as_str()))
            .cloned()
            .collect();
        dirs.sort();
        dirs.dedup();
        self.read(dirs)
    }

    /// Relit des dossiers, s'ils sont affichés.
    pub fn reload(&mut self, dirs: &[&str]) -> Reads {
        let mut dirs: Vec<String> = dirs
            .iter()
            .filter(|dir| self.listings.contains_key(**dir) || self.reading.contains_key(**dir))
            .map(|dir| dir.to_string())
            .collect();
        dirs.dedup();
        self.read(dirs)
    }

    // -----------------------------------------------------------------------
    // Dépliage
    // -----------------------------------------------------------------------

    pub fn expand(&mut self, dir: &str) -> Reads {
        if !self.expanded.insert(dir.to_string()) {
            return Vec::new();
        }
        let reads = self.read(vec![dir.to_string()]);
        self.rebuild();
        reads
    }

    /// Redéplie les dossiers d'une session précédente. Seuls ceux qui sont affichés sont lus ; les
    /// autres le seront à la lecture de leur parent.
    pub fn restore(&mut self, dirs: Vec<String>) -> Reads {
        let inside = |dir: &String| is_under(dir, &self.root);
        let dirs: Vec<String> = dirs.into_iter().filter(inside).collect();
        self.expanded.extend(dirs.iter().cloned());
        let (listings, reading) = (&self.listings, &self.reading);
        let shown = |dir: &String| {
            listings.contains_key(parent(dir))
                && !listings.contains_key(dir)
                && !reading.contains_key(dir)
        };
        let reads = self.read(dirs.into_iter().filter(shown).collect());
        self.rebuild();
        reads
    }

    /// Replie un dossier. Ses sous-dossiers restent marqués dépliés, mais leur contenu est
    /// oublié : rien n'est tenu à jour pour ce qui n'est pas affiché.
    pub fn collapse(&mut self, dir: &str) {
        if dir == self.root || !self.expanded.remove(dir) {
            return;
        }
        self.listings.retain(|p, _| !is_under(p, dir));
        self.reading.retain(|p, _| !is_under(p, dir));
        // Le curseur et la saisie ne restent pas sur une ligne cachée.
        if self
            .cursor
            .as_deref()
            .is_some_and(|c| c != dir && is_under(c, dir))
        {
            self.cursor = Some(dir.to_string());
        }
        let hidden = match &self.edit {
            Some(Edit::Create { dir: target, .. }) => is_under(target, dir),
            Some(Edit::Rename { path }) => path != dir && is_under(path, dir),
            None => false,
        };
        if hidden {
            self.edit = None;
        }
        self.rebuild();
    }

    /// Replie tout, y compris ce qui était déplié sous un dossier replié.
    pub fn collapse_all(&mut self) {
        let root = &self.root;
        self.expanded.retain(|p| p == root);
        self.listings.retain(|p, _| p == root);
        self.reading.retain(|p, _| p == root);
        // Le curseur remonte au dossier de premier niveau qui le contenait.
        if let Some(cursor) = &mut self.cursor
            && is_under(cursor, root)
            && let Some(end) = cursor[root.len()..].match_indices('/').nth(1)
        {
            cursor.truncate(root.len() + end.0);
        }
        let hidden = match &self.edit {
            Some(Edit::Create { dir, .. }) => dir != root,
            Some(Edit::Rename { path }) => parent(path) != root,
            None => false,
        };
        if hidden {
            self.edit = None;
        }
        self.rebuild();
    }

    /// Déplie les dossiers qui mènent à `path` et y pose le curseur ; rien hors du projet.
    pub fn reveal(&mut self, path: &str) -> Reads {
        if path == self.root || !is_under(path, &self.root) {
            return Vec::new();
        }
        let inside = path[self.root.len()..].match_indices('/');
        let dirs = inside.map(|(at, _)| path[..self.root.len() + at].to_string());
        let dirs: Vec<String> = dirs.collect();
        let reads = dirs.iter().flat_map(|dir| self.expand(dir)).collect();
        self.set_cursor(path);
        reads
    }

    /// Dossier où tombe ce qui est déposé sur la ligne `row` : celui de la ligne, ou celui qui la
    /// contient ; la racine sous la dernière ligne.
    pub fn drop_dir(&self, row: usize) -> &str {
        let Some(line) = self.rows.get(row) else {
            return &self.root;
        };
        match line.entry() {
            Some(entry) if entry.is_dir => &entry.path,
            Some(entry) => parent(&entry.path),
            // Attente ou saisie : le dossier déplié juste au-dessus.
            None => self.rows[..row]
                .iter()
                .rev()
                .find(|above| above.depth() < line.depth())
                .and_then(Row::entry)
                .map_or(&self.root, |entry| &entry.path),
        }
    }

    pub fn toggle(&mut self, dir: &str) -> Reads {
        if self.expanded.contains(dir) {
            self.collapse(dir);
            Vec::new()
        } else {
            self.expand(dir)
        }
    }

    // -----------------------------------------------------------------------
    // Curseur
    // -----------------------------------------------------------------------

    /// Déplace le curseur de `delta` entrées et rend sa ligne.
    pub fn move_cursor(&mut self, delta: isize) -> Option<usize> {
        let Some(at) = self.cursor.as_deref().and_then(|c| self.position(c)) else {
            return self.cursor_to(0, 1);
        };
        let target = at.saturating_add_signed(delta);
        self.cursor_to(target, delta.signum())
    }

    pub fn cursor_first(&mut self) -> Option<usize> {
        self.cursor_to(0, 1)
    }

    pub fn cursor_last(&mut self) -> Option<usize> {
        self.cursor_to(usize::MAX, -1)
    }

    /// Pose le curseur sur l'entrée la plus proche de `row`, en cherchant d'abord dans le sens
    /// `step` (les lignes de saisie et d'attente ne se sélectionnent pas).
    fn cursor_to(&mut self, row: usize, step: isize) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let row = row.min(last);
        let is_entry = |i: &usize| self.rows[*i].entry().is_some();
        let forward = || (row..=last).find(is_entry);
        let backward = || (0..=row).rev().find(is_entry);
        let found = if step < 0 {
            backward().or_else(forward)
        } else {
            forward().or_else(backward)
        }?;
        self.cursor = self.rows[found].entry().map(|e| e.path.clone());
        Some(found)
    }

    /// Flèche droite : déplie le dossier courant, ou descend à son premier élément.
    pub fn right(&mut self) -> Reads {
        let Some(path) = self.cursor.clone() else {
            return Vec::new();
        };
        match self.entry(&path) {
            Some(e) if e.is_dir && !self.expanded.contains(&path) => self.expand(&path),
            Some(e) if e.is_dir => {
                self.move_cursor(1);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Flèche gauche : replie le dossier courant, ou remonte à son parent.
    pub fn left(&mut self) {
        let Some(path) = self.cursor.clone() else {
            return;
        };
        if self.expanded.contains(&path) {
            self.collapse(&path);
        } else if self.position(parent(&path)).is_some() {
            self.cursor = Some(parent(&path).to_string());
        }
    }

    // -----------------------------------------------------------------------
    // Saisie, renommage, suppression
    // -----------------------------------------------------------------------

    pub fn edit(&self) -> Option<&Edit> {
        self.edit.as_ref()
    }

    /// Ouvre la saisie d'un nouvel élément dans `dir`, déplié au besoin.
    pub fn start_create(&mut self, dir: &str, is_dir: bool) -> Reads {
        self.edit = Some(Edit::Create {
            dir: dir.to_string(),
            is_dir,
        });
        let reads = self.expand(dir);
        self.rebuild();
        reads
    }

    pub fn start_rename(&mut self, path: &str) {
        if path != self.root && self.entry(path).is_some() {
            self.edit = Some(Edit::Rename {
                path: path.to_string(),
            });
            self.rebuild();
        }
    }

    /// Termine la saisie (validée ou abandonnée) et la rend.
    pub fn take_edit(&mut self) -> Option<Edit> {
        let edit = self.edit.take();
        if edit.is_some() {
            self.rebuild();
        }
        edit
    }

    /// `old` s'appelle maintenant `new` : le curseur et les dossiers dépliés suivent, et les
    /// dossiers concernés sont relus.
    pub fn renamed(&mut self, old: &str, new: &str) -> Reads {
        let remap = |p: &str| match is_under(p, old) {
            true => format!("{new}{}", &p[old.len()..]),
            false => p.to_string(),
        };
        self.expanded = self.expanded.iter().map(|p| remap(p)).collect();
        self.cursor = self.cursor.as_deref().map(remap);
        // Les entrées portent leur chemin complet : ce qui était lu sous l'ancien est à relire.
        self.listings.retain(|p, _| !is_under(p, old));
        self.reading.retain(|p, _| !is_under(p, old));
        let reads = self.reload(&[parent(old), parent(new)]);
        self.rebuild();
        reads
    }

    /// `path` a été supprimé : le curseur passe à sa voisine et son dossier est relu.
    pub fn removed(&mut self, path: &str) -> Reads {
        if self.cursor.as_deref().is_some_and(|c| is_under(c, path)) {
            let at = self.position(path);
            // La voisine suivante hors de l'élément supprimé, sinon la précédente.
            self.cursor = at.and_then(|at| {
                let outside = |row: &Row| {
                    row.entry()
                        .filter(|e| !is_under(&e.path, path))
                        .map(|e| e.path.clone())
                };
                self.rows[at..]
                    .iter()
                    .find_map(outside)
                    .or_else(|| self.rows[..at].iter().rev().find_map(outside))
            });
        }
        self.forget(path);
        let reads = self.reload(&[parent(path)]);
        self.rebuild();
        reads
    }

    // -----------------------------------------------------------------------
    // Lignes visibles
    // -----------------------------------------------------------------------

    fn rebuild(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.clear();
        // Parcours sans récursion : (contenu d'un dossier, prochaine entrée).
        let mut stack: Vec<(Arc<Vec<DirEntry>>, usize)> = Vec::new();
        self.open_rows(&self.root, 0, &mut rows, &mut stack);
        while let Some(top) = stack.last_mut() {
            let (listing, index) = (top.0.clone(), top.1);
            if index >= listing.len() {
                stack.pop();
                continue;
            }
            top.1 += 1;
            let depth = stack.len() - 1;
            let entry = &listing[index];
            rows.push(Row::Entry {
                listing: listing.clone(),
                index,
                depth,
            });
            if entry.is_dir && self.expanded.contains(&entry.path) {
                self.open_rows(&entry.path, depth + 1, &mut rows, &mut stack);
            }
        }
        self.rows = rows;
    }

    /// Début du contenu d'un dossier déplié : saisie, puis attente ou entrées à parcourir.
    fn open_rows(
        &self,
        dir: &str,
        depth: usize,
        rows: &mut Vec<Row>,
        stack: &mut Vec<(Arc<Vec<DirEntry>>, usize)>,
    ) {
        if let Some(Edit::Create {
            dir: target,
            is_dir,
        }) = &self.edit
            && target == dir
        {
            rows.push(Row::NewEntry {
                is_dir: *is_dir,
                depth,
            });
        }
        match self.listings.get(dir) {
            Some(listing) => stack.push((listing.clone(), 0)),
            None => rows.push(Row::Loading { depth }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contenu d'un dossier : un nom finissant par `/` est un sous-dossier.
    fn listing(dir: &str, names: &[&str]) -> Option<Vec<DirEntry>> {
        Some(
            names
                .iter()
                .map(|name| {
                    let is_dir = name.ends_with('/');
                    let name = name.trim_end_matches('/');
                    DirEntry {
                        name: name.into(),
                        path: format!("{dir}/{name}"),
                        is_dir,
                        ignored: false,
                    }
                })
                .collect(),
        )
    }

    /// Lignes visibles, indentées : `?` pour la saisie, `…` pour l'attente.
    fn shown(tree: &Tree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|row| {
                let text = match row {
                    Row::Entry { .. } => row.entry().unwrap().name.clone(),
                    Row::NewEntry { .. } => "?".into(),
                    Row::Loading { .. } => "…".into(),
                };
                format!("{}{text}", " ".repeat(row.depth()))
            })
            .collect()
    }

    /// `/p` avec `src/` (déplié, contenant `ui/` et `main.rs`) et `a.txt`.
    fn sample() -> Tree {
        let (mut tree, reads) = Tree::new("/p".into());
        assert_eq!(reads, ["/p"]);
        assert_eq!(shown(&tree), ["…"]);
        assert!(
            tree.receive("/p", listing("/p", &["src/", "a.txt"]))
                .is_empty()
        );
        assert_eq!(tree.expand("/p/src"), ["/p/src"]);
        assert_eq!(shown(&tree), ["src", " …", "a.txt"]);
        tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs"]));
        tree
    }

    #[test]
    fn folders_are_read_only_when_opened() {
        let mut tree = sample();
        assert_eq!(shown(&tree), ["src", " ui", " main.rs", "a.txt"]);
        // Replié puis rouvert : relu, et le sous-dossier resté déplié l'est à son tour.
        assert_eq!(tree.expand("/p/src/ui"), ["/p/src/ui"]);
        tree.receive("/p/src/ui", listing("/p/src/ui", &["mod.rs"]));
        tree.collapse("/p/src");
        assert_eq!(shown(&tree), ["src", "a.txt"]);
        assert_eq!(tree.toggle("/p/src"), ["/p/src"]);
        let reads = tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs"]));
        assert_eq!(reads, ["/p/src/ui"]);
        assert_eq!(shown(&tree), ["src", " ui", "  …", " main.rs", "a.txt"]);
    }

    #[test]
    fn changes_reload_only_the_shown_folders() {
        let mut tree = sample();
        // Dossier replié : rien à relire.
        assert!(tree.changed(&["/p/src/ui/x.rs".into()]).is_empty());
        assert_eq!(tree.changed(&["/p/src/new.rs".into()]), ["/p/src"]);
        // Nouveau changement pendant la lecture : une seule relecture, à l'arrivée.
        assert!(tree.changed(&["/p/src/other.rs".into()]).is_empty());
        let reads = tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs", "new.rs"]));
        assert_eq!(reads, ["/p/src"]);
        assert_eq!(shown(&tree), ["src", " ui", " main.rs", " new.rs", "a.txt"]);
        assert!(tree.receive("/p/src", listing("/p/src", &[])).is_empty());
        assert_eq!(shown(&tree), ["src", "a.txt"]);
        // Les règles d'exclusion changent : tout est relu.
        assert_eq!(tree.changed(&["/p/.gitignore".into()]), ["/p", "/p/src"]);
    }

    #[test]
    fn vanished_folders_are_forgotten() {
        let mut tree = sample();
        tree.changed(&["/p/src".into()]);
        assert!(tree.receive("/p/src", None).is_empty());
        assert!(!tree.is_expanded("/p/src"));
        // Un dossier de même nom créé ensuite reste fermé.
        tree.changed(&["/p/src".into()]);
        tree.receive("/p", listing("/p", &["src/", "a.txt"]));
        assert_eq!(shown(&tree), ["src", "a.txt"]);
        // La racine illisible reste là, vide.
        tree.changed(&["/p/a.txt".into()]);
        tree.receive("/p", None);
        assert!(tree.rows().is_empty());
        assert_eq!(tree.move_cursor(1), None);
    }

    #[test]
    fn keyboard_moves_through_the_rows() {
        let mut tree = sample();
        assert_eq!(tree.move_cursor(1), Some(0));
        assert_eq!(tree.cursor(), Some("/p/src"));
        tree.right();
        assert_eq!(tree.cursor(), Some("/p/src/ui"));
        tree.left();
        assert_eq!(tree.cursor(), Some("/p/src"));
        tree.move_cursor(100);
        assert_eq!(tree.cursor(), Some("/p/a.txt"));
        tree.cursor_first();
        tree.left();
        assert_eq!(shown(&tree), ["src", "a.txt"]);
        assert_eq!(tree.right(), ["/p/src"]);
        // La ligne d'attente ne se sélectionne pas.
        assert_eq!(tree.move_cursor(1), Some(2));
        assert_eq!(tree.move_cursor(-1), Some(0));
        assert_eq!(tree.cursor_last(), Some(2));
    }

    #[test]
    fn collapsing_brings_the_cursor_back() {
        let mut tree = sample();
        tree.set_cursor("/p/src/main.rs");
        tree.start_rename("/p/src/main.rs");
        tree.collapse("/p/src");
        assert_eq!(tree.cursor(), Some("/p/src"));
        assert_eq!(tree.edit(), None);
    }

    #[test]
    fn everything_collapses_at_once() {
        let mut tree = sample();
        tree.expand("/p/src/ui");
        tree.receive("/p/src/ui", listing("/p/src/ui", &["mod.rs"]));
        tree.set_cursor("/p/src/ui/mod.rs");
        tree.start_rename("/p/src/ui/mod.rs");
        tree.collapse_all();
        assert_eq!(shown(&tree), ["src", "a.txt"]);
        assert_eq!((tree.cursor(), tree.edit()), (Some("/p/src"), None));
        // Rien ne se rouvre tout seul dessous.
        assert_eq!(tree.expand("/p/src"), ["/p/src"]);
        let reads = tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs"]));
        assert!(reads.is_empty());
        tree.set_cursor("/p/a.txt");
        tree.collapse_all();
        assert_eq!(tree.cursor(), Some("/p/a.txt"));
    }

    #[test]
    fn revealing_opens_the_way_to_a_file() {
        let (mut tree, _) = Tree::new("/p".into());
        tree.receive("/p", listing("/p", &["src/", "a.txt"]));
        assert_eq!(tree.reveal("/p/src/ui/mod.rs"), ["/p/src", "/p/src/ui"]);
        // Dans le désordre : le sous-dossier est lu avant son parent.
        tree.receive("/p/src/ui", listing("/p/src/ui", &["mod.rs"]));
        tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs"]));
        assert_eq!(tree.position("/p/src/ui/mod.rs"), Some(2));
        assert_eq!(tree.cursor(), Some("/p/src/ui/mod.rs"));
        // Déplié sous un dossier replié : sa relecture suit celle du parent.
        tree.collapse("/p/src");
        assert_eq!(tree.reveal("/p/src/ui/mod.rs"), ["/p/src"]);
        assert_eq!(
            tree.receive("/p/src", listing("/p/src", &["ui/", "main.rs"])),
            ["/p/src/ui"]
        );
        assert!(tree.reveal("/ailleurs/x").is_empty());
        assert_eq!(tree.cursor(), Some("/p/src/ui/mod.rs"));
    }

    #[test]
    fn a_drop_lands_in_the_folder_under_the_pointer() {
        let mut tree = sample();
        tree.expand("/p/src/ui");
        assert_eq!(shown(&tree), ["src", " ui", "  …", " main.rs", "a.txt"]);
        let dirs: Vec<&str> = (0..6).map(|row| tree.drop_dir(row)).collect();
        assert_eq!(
            dirs,
            ["/p/src", "/p/src/ui", "/p/src/ui", "/p/src", "/p", "/p"]
        );
        assert!(can_move("/p/a.txt", "/p/src"));
        assert!(!can_move("/p/a.txt", "/p"));
        assert!(!can_move("/p/src", "/p/src/ui"));
        assert!(can_move("/p/src", "/p/src2"));
    }

    #[test]
    fn a_new_entry_is_typed_in_its_folder() {
        let mut tree = sample();
        assert_eq!(tree.start_create("/p/src/ui", false), ["/p/src/ui"]);
        assert_eq!(
            shown(&tree),
            ["src", " ui", "  ?", "  …", " main.rs", "a.txt"]
        );
        assert_eq!(tree.edit_position(), Some(2));
        assert_eq!(
            tree.take_edit(),
            Some(Edit::Create {
                dir: "/p/src/ui".into(),
                is_dir: false
            })
        );
        assert_eq!(shown(&tree), ["src", " ui", "  …", " main.rs", "a.txt"]);
        // La racine ne se renomme pas.
        tree.start_rename("/p");
        assert_eq!(tree.edit(), None);
    }

    #[test]
    fn renaming_keeps_folders_open() {
        let mut tree = sample();
        tree.expand("/p/src/ui");
        tree.receive("/p/src/ui", listing("/p/src/ui", &["mod.rs"]));
        tree.set_cursor("/p/src");
        assert_eq!(tree.renamed("/p/src", "/p/lib"), ["/p"]);
        assert_eq!(tree.cursor(), Some("/p/lib"));
        let reads = tree.receive("/p", listing("/p", &["lib/", "a.txt"]));
        assert_eq!(reads, ["/p/lib"]);
        let reads = tree.receive("/p/lib", listing("/p/lib", &["ui/", "main.rs"]));
        assert_eq!(reads, ["/p/lib/ui"]);
        tree.receive("/p/lib/ui", listing("/p/lib/ui", &["mod.rs"]));
        assert_eq!(
            shown(&tree),
            ["lib", " ui", "  mod.rs", " main.rs", "a.txt"]
        );
        // Un voisin au nom plus long n'est pas emporté.
        assert!(!is_under("/p/library", "/p/lib"));
    }

    #[test]
    fn deleting_moves_the_cursor_to_a_neighbour() {
        let mut tree = sample();
        tree.set_cursor("/p/src/main.rs");
        assert_eq!(tree.removed("/p/src"), ["/p"]);
        assert_eq!(tree.cursor(), Some("/p/a.txt"));
        tree.receive("/p", listing("/p", &["a.txt"]));
        assert_eq!(shown(&tree), ["a.txt"]);
        tree.removed("/p/a.txt");
        assert_eq!(tree.cursor(), None);
    }

    #[test]
    fn git_states_are_kept_by_path() {
        let mut tree = sample();
        tree.set_changes([("/p/a.txt".to_string(), ChangeKind::Modified)]);
        assert_eq!(tree.change("/p/a.txt"), Some(ChangeKind::Modified));
        assert_eq!(tree.change("/p/src/main.rs"), None);
    }

    #[test]
    fn a_folder_of_50_000_files_stays_fast() {
        let (mut tree, _) = Tree::new("/p".into());
        let names: Vec<String> = (0..50_000).map(|i| format!("f{i}.txt")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let entries = listing("/p", &names);
        let start = std::time::Instant::now();
        tree.receive("/p", entries);
        tree.cursor_last();
        tree.move_cursor(-10);
        assert_eq!(tree.rows().len(), 50_000);
        assert_eq!(tree.cursor(), Some("/p/f49989.txt"));
        // Très large : garde-fou contre un retour à un coût quadratique, pas une mesure.
        assert!(start.elapsed().as_secs() < 5);
    }
}

//! Points d'arrêt d'un projet, par fichier (lignes à partir de 1).
//!
//! L'éditeur les déplace pendant la frappe, mais le programme et le disque en sont encore au fichier
//! enregistré : un déplacement n'est transmis au cœur (session en cours, enregistrement) qu'une fois
//! le fichier enregistré, et abandonné avec ses modifications. Un retrait, lui, part tout de suite
//! tant qu'aucune ligne n'a bougé : le disque a le même point d'arrêt.

use std::collections::{BTreeMap, BTreeSet};

type Files = BTreeMap<String, Vec<u32>>;

#[derive(Default)]
pub(super) struct Breakpoints {
    /// Lignes affichées.
    shown: Files,
    /// Lignes transmises au cœur.
    sent: Files,
    /// Fichiers dont l'éditeur a déplacé des points depuis la dernière transmission : leurs lignes
    /// affichées ne désignent plus celles du disque.
    displaced: BTreeSet<String>,
}

fn put(files: &mut Files, path: &str, lines: Vec<u32>) {
    if lines.is_empty() {
        files.remove(path);
    } else {
        files.insert(path.to_string(), lines);
    }
}

impl Breakpoints {
    /// Ceux que le cœur a retrouvés.
    pub fn new(files: Files) -> Self {
        Self {
            shown: files.clone(),
            sent: files,
            displaced: BTreeSet::new(),
        }
    }

    pub fn lines(&self, path: &str) -> &[u32] {
        self.shown.get(path).map_or(&[], Vec::as_slice)
    }

    pub fn files(&self) -> impl Iterator<Item = &String> {
        self.shown.keys()
    }

    /// Tous, dans l'ordre d'affichage.
    pub fn iter(&self) -> impl Iterator<Item = (&str, u32)> {
        let files = self.shown.iter();
        files.flat_map(|(path, lines)| lines.iter().map(move |line| (path.as_str(), *line)))
    }

    pub fn toggle(&mut self, path: &str, line: u32) {
        let mut lines = self.lines(path).to_vec();
        match lines.binary_search(&line) {
            Ok(index) => drop(lines.remove(index)),
            Err(index) => lines.insert(index, line),
        }
        put(&mut self.shown, path, lines);
    }

    /// Lignes que l'éditeur affiche maintenant.
    pub fn moved(&mut self, path: &str, mut lines: Vec<u32>) {
        lines.sort_unstable();
        lines.dedup();
        if self.lines(path) != lines {
            self.displaced.insert(path.to_string());
        }
        put(&mut self.shown, path, lines);
    }

    pub fn clear(&mut self) {
        self.shown.clear();
    }

    /// Bascule un point d'arrêt, et rend les lignes à transmettre. Sur un tampon modifié, un ajout
    /// attend l'enregistrement : sa ligne ne correspond pas encore au disque. Un retrait est
    /// transmis si aucun point du fichier n'a bougé : seules des bascules les distinguent.
    pub fn toggle_sent(&mut self, path: &str, line: u32, dirty: bool) -> Option<Vec<u32>> {
        self.toggle(path, line);
        if !dirty {
            return self.commit(path);
        }
        let mut lines = self.sent.get(path)?.clone();
        let index = lines.binary_search(&line).ok()?;
        if self.displaced.contains(path) || self.lines(path).contains(&line) {
            return None;
        }
        lines.remove(index);
        put(&mut self.sent, path, lines.clone());
        Some(lines)
    }

    /// Lignes à transmettre au cœur pour un fichier, si elles ont changé.
    pub fn commit(&mut self, path: &str) -> Option<Vec<u32>> {
        self.displaced.remove(path);
        let lines = self.lines(path).to_vec();
        if self.sent.get(path).map_or(&[][..], Vec::as_slice) == lines {
            return None;
        }
        put(&mut self.sent, path, lines.clone());
        Some(lines)
    }

    /// Abandonne les déplacements qui n'ont pas été transmis ; `false` s'il n'y en a pas.
    pub fn revert(&mut self, path: &str) -> bool {
        self.displaced.remove(path);
        let lines = self.sent.get(path).cloned().unwrap_or_default();
        let changed = self.lines(path) != lines;
        put(&mut self.shown, path, lines);
        changed
    }

    /// Fichiers connus du cœur.
    pub fn sent(&self) -> Vec<String> {
        self.sent.keys().cloned().collect()
    }

    /// Fichier renommé : lignes à transmettre pour chacun des deux noms. Si son tampon est modifié,
    /// ce sont celles du disque qui changent de nom ; les affichées attendent l'enregistrement.
    pub fn renamed(&mut self, from: &str, to: &str, dirty: bool) -> [Option<Vec<u32>>; 2] {
        let lines = self.shown.remove(from).unwrap_or_default();
        put(&mut self.shown, to, lines);
        if !dirty {
            return [self.commit(from), self.commit(to)];
        }
        if self.displaced.remove(from) {
            self.displaced.insert(to.to_string());
        }
        let lines = self.sent.remove(from).unwrap_or_default();
        let before = self.sent.get(to).cloned().unwrap_or_default();
        put(&mut self.sent, to, lines.clone());
        [
            (!lines.is_empty()).then(Vec::new),
            (before != lines).then_some(lines),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toggle_on_a_modified_buffer_waits_for_the_save() {
        let mut points = Breakpoints::new([("/a".to_string(), vec![2, 5])].into());
        // Une ligne ajoutée au-dessus : les points suivent dans le texte non enregistré.
        points.moved("/a", vec![3, 6]);
        assert_eq!(points.toggle_sent("/a", 4, true), None);
        assert_eq!(points.lines("/a"), [3, 4, 6]);
        // Rien n'est parti : le programme et le store gardent les lignes du disque.
        assert_eq!(points.sent(), ["/a"]);
        assert_eq!(points.commit("/a"), Some(vec![3, 4, 6]));

        // Sur un tampon propre, la bascule est transmise tout de suite.
        assert_eq!(points.toggle_sent("/a", 4, false), Some(vec![3, 6]));
    }

    #[test]
    fn a_removal_on_a_modified_buffer_is_sent_while_nothing_moved() {
        let mut points = Breakpoints::new([("/a".to_string(), vec![2, 5])].into());
        // L'ajout attend, le retrait part seul.
        assert_eq!(points.toggle_sent("/a", 9, true), None);
        assert_eq!(points.toggle_sent("/a", 5, true), Some(vec![2]));
        assert_eq!(points.lines("/a"), [2, 9]);
        // Un ajout jamais transmis se retire sans rien transmettre.
        assert_eq!(points.toggle_sent("/a", 9, true), None);
        assert_eq!(points.toggle_sent("/a", 9, true), None);

        // Les lignes ont bougé : la 3 affichée est la 2 du disque.
        points.moved("/a", vec![2, 3]);
        assert_eq!(points.toggle_sent("/a", 2, true), None);
        assert_eq!(points.commit("/a"), Some(vec![3]));
        assert_eq!(points.toggle_sent("/a", 3, true), Some(vec![]));
    }

    #[test]
    fn a_modified_buffer_is_renamed_with_the_lines_of_the_disk() {
        let mut points = Breakpoints::new([("/a".to_string(), vec![2])].into());
        points.moved("/a", vec![3]);
        let sent = points.renamed("/a", "/b", true);
        assert_eq!(sent, [Some(vec![]), Some(vec![2])]);
        assert_eq!(points.lines("/b"), [3]);
        assert_eq!(points.toggle_sent("/b", 3, true), None);
        assert_eq!(points.commit("/b"), Some(vec![]));
    }

    #[test]
    fn moves_wait_for_the_file_to_be_saved() {
        let mut points = Breakpoints::new([("/a".to_string(), vec![2, 5])].into());
        assert_eq!(points.commit("/a"), None);
        points.toggle("/a", 3);
        assert_eq!(points.commit("/a"), Some(vec![2, 3, 5]));

        points.moved("/a", vec![6, 3, 3]);
        assert_eq!(points.lines("/a"), [3, 6]);
        assert!(points.revert("/a"));
        assert_eq!(points.lines("/a"), [2, 3, 5]);
        assert!(!points.revert("/a"));
        points.moved("/a", vec![4]);
        assert_eq!(points.commit("/a"), Some(vec![4]));

        let sent = points.renamed("/a", "/b", false);
        assert_eq!(sent, [Some(vec![]), Some(vec![4])]);
        points.toggle("/b", 4);
        assert_eq!(points.files().count(), 0);
        assert_eq!(points.sent(), ["/b"]);
        assert_eq!(points.commit("/b"), Some(vec![]));
    }
}

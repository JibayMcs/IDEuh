//! Occurrences écartées du remplacement. Elles le restent d'une recherche à l'autre, et suivent leur
//! ligne quand un remplacement ou une autre modification du fichier les déplace.

use std::collections::{HashMap, HashSet};

use ideuh_core::search::{FileMatches, SearchMatch, SearchResult};

/// Ligne et colonne (en unités UTF-16), à partir de 1.
type Place = (u32, u32);

/// Occurrence sur le point d'être remplacée.
pub struct Replaced {
    line: u32,
    column: u32,
    end_column: u32,
    with: String,
}

impl Replaced {
    pub fn new(found: &SearchMatch) -> Self {
        Self {
            line: found.line,
            column: found.column,
            end_column: found.end_column,
            with: found.replacement.clone().unwrap_or_default(),
        }
    }
}

/// Par fichier, la place de chaque occurrence écartée et l'extrait de sa ligne : il la reconnaît si
/// le fichier a changé. `None` : un remplacement vient de changer cette ligne.
#[derive(Default)]
pub struct Excluded(HashMap<String, HashMap<Place, Option<String>>>);

impl Excluded {
    pub fn contains(&self, file: &FileMatches, found: &SearchMatch) -> bool {
        let places = self.0.get(&file.path);
        places.is_some_and(|places| places.contains_key(&(found.line, found.column)))
    }

    /// Écarte une occurrence, ou la remet.
    pub fn toggle(&mut self, file: &FileMatches, found: &SearchMatch) {
        let places = self.0.entry(file.path.clone()).or_default();
        let place = (found.line, found.column);
        if places.remove(&place).is_none() {
            places.insert(place, Some(found.preview.clone()));
        }
    }

    /// De nouveaux résultats : une occurrence écartée dont la ligne a bougé est retrouvée au plus
    /// près. Celles qui n'y sont pas restent écartées, une autre recherche peut les rendre.
    pub fn follow(&mut self, result: &SearchResult) {
        for file in &result.files {
            let Some(places) = self.0.get_mut(&file.path) else {
                continue;
            };
            let shown: HashMap<Place, &str> = file
                .matches
                .iter()
                .map(|found| ((found.line, found.column), found.preview.as_str()))
                .collect();
            let mut lines: HashMap<(&str, u32), Vec<u32>> = HashMap::new();
            for found in &file.matches {
                let key = (found.preview.as_str(), found.column);
                lines.entry(key).or_default().push(found.line);
            }
            let (stay, moved): (Vec<_>, Vec<_>) =
                places.drain().partition(|(place, text)| match text {
                    Some(text) => shown.get(place).is_some_and(|shown| shown == text),
                    None => true,
                });
            let mut taken: HashSet<Place> = stay.iter().map(|(place, _)| *place).collect();
            for (place, text) in stay {
                let text = shown.get(&place).map(|shown| shown.to_string()).or(text);
                places.insert(place, text);
            }
            for ((line, column), text) in moved {
                let same = text.as_deref().and_then(|text| lines.get(&(text, column)));
                let free = same.into_iter().flatten().copied();
                let nearest = free
                    .filter(|line| !taken.contains(&(*line, column)))
                    .min_by_key(|other| other.abs_diff(line));
                let place = (nearest.unwrap_or(line), column);
                taken.insert(place);
                places.insert(place, text);
            }
        }
    }

    /// Ces occurrences de `path` viennent d'être remplacées : les autres se décalent.
    pub fn replaced(&mut self, path: &str, done: &mut [Replaced]) {
        let Some(places) = self.0.get_mut(path) else {
            return;
        };
        done.sort_by_key(|r| (r.line, r.column));
        let gone = |place: &Place| {
            done.binary_search_by_key(place, |r| (r.line, r.column))
                .is_ok()
        };
        *places = places
            .drain()
            .filter(|(place, _)| !gone(place))
            .map(|(place, text)| {
                let touched = done.iter().any(|r| r.line == place.0);
                (moved(place, done), text.filter(|_| !touched))
            })
            .collect();
    }
}

/// Où se retrouve `(line, column)` après des remplacements triés.
fn moved((line, column): Place, done: &[Replaced]) -> Place {
    let before = done.partition_point(|r| (r.line, r.column) < (line, column));
    let done = &done[..before];
    let added: usize = done.iter().map(|r| r.with.matches('\n').count()).sum();
    // Fin du dernier remplacement de la ligne, avant et après.
    let (mut from, mut to) = (1, 1);
    for r in done.iter().filter(|r| r.line == line) {
        let units = |text: &str| text.encode_utf16().count() as u32;
        to = match r.with.rsplit_once('\n') {
            Some((_, last)) => 1 + units(last),
            None => to + (r.column - from) + units(&r.with),
        };
        from = r.end_column;
    }
    (line + added as u32, to + (column - from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(line: u32, column: u32, preview: &str) -> SearchMatch {
        SearchMatch {
            line,
            column,
            end_column: column + 2,
            preview: preview.into(),
            preview_start: 0,
            preview_end: 0,
            replacement: Some("é🦀".into()),
        }
    }

    fn result(matches: Vec<SearchMatch>) -> SearchResult {
        SearchResult {
            files: vec![FileMatches {
                path: "/a".into(),
                rel_path: "a".into(),
                matches,
            }],
            ..SearchResult::default()
        }
    }

    fn places(excluded: &Excluded) -> Vec<Place> {
        let mut places: Vec<Place> = excluded.0["/a"].keys().copied().collect();
        places.sort();
        places
    }

    #[test]
    fn places_move_with_the_replacements_before_them() {
        // « ab ab ab » : le remplacement prend trois unités UTF-16 au lieu de deux.
        let line = [1, 4, 7].map(|column| found(3, column, "ab ab ab"));
        let result = result(line.into());
        let file = &result.files[0];
        let mut excluded = Excluded::default();
        excluded.toggle(file, &file.matches[2]);
        let mut done = [1, 0].map(|i| Replaced::new(&file.matches[i]));
        excluded.replaced("/a", &mut done);
        assert_eq!(places(&excluded), [(3, 9)]);
        // Remplacée malgré tout, seule : elle n'est plus écartée.
        let mut done = [Replaced::new(&found(3, 9, ""))];
        excluded.replaced("/a", &mut done);
        assert!(places(&excluded).is_empty());
    }

    #[test]
    fn a_replacement_can_add_lines() {
        let split = |line, column| Replaced {
            line,
            column,
            end_column: column + 2,
            with: "x\nyz".into(),
        };
        let done = [split(1, 1), split(2, 1), split(2, 4)];
        assert_eq!(moved((1, 1), &done), (1, 1));
        assert_eq!(moved((2, 3), &done), (4, 3));
        assert_eq!(moved((2, 7), &done), (5, 4));
        assert_eq!(moved((9, 7), &done), (12, 7));
    }

    #[test]
    fn a_moved_line_is_found_again() {
        let mut excluded = Excluded::default();
        let first = result(vec![
            found(1, 1, "ab"),
            found(5, 3, "x ab"),
            found(9, 1, "ab"),
        ]);
        for i in [0, 1, 2] {
            excluded.toggle(&first.files[0], &first.files[0].matches[i]);
        }
        // Deux lignes de plus au-dessus de la deuxième ; la troisième n'est pas trouvée.
        excluded.follow(&result(vec![
            found(1, 1, "ab"),
            found(3, 3, "y ab"),
            found(7, 3, "x ab"),
        ]));
        assert_eq!(places(&excluded), [(1, 1), (7, 3), (9, 1)]);
        // Une autre recherche ne remet rien.
        excluded.follow(&result(vec![found(2, 2, "z")]));
        excluded.follow(&SearchResult::default());
        assert_eq!(places(&excluded), [(1, 1), (7, 3), (9, 1)]);
    }
}

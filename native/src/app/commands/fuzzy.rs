//! Recherche approximative de fichiers (Ctrl+P), portée de `src/lib/fuzzy.ts` : les lettres de la
//! requête doivent apparaître dans l'ordre ; on favorise le nom de fichier, les débuts de mots et
//! les suites.

#[derive(Debug, Clone, PartialEq)]
pub struct FuzzyMatch<'a> {
    pub path: &'a str,
    pub score: f64,
    /// Positions en octets des caractères trouvés dans `path` (pour le surlignage).
    pub positions: Vec<usize>,
}

struct Letter {
    at: usize,
    original: char,
    lower: char,
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_boundary(text: &[Letter], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let (prev, cur) = (text[i - 1].original, text[i].original);
    "/._- ".contains(prev) || (lower(prev) == prev && lower(cur) != cur)
}

/// Score d'une correspondance de `query` (déjà en minuscules) dans `text` à partir de `offset`.
fn match_from(text: &[Letter], query: &str, offset: usize) -> Option<(i64, Vec<usize>)> {
    let mut positions = Vec::new();
    let mut score = 0;
    let mut from = offset;
    let mut prev: Option<usize> = None;
    for ch in query.chars().filter(|&c| c != ' ') {
        let next = |from: usize| (from..text.len()).find(|&i| text[i].lower == ch);
        let follows = |i: usize| prev.is_some_and(|p| p + 1 == i);
        let mut i = next(from)?;
        // Préférence pour une occurrence en début de mot si elle existe plus loin.
        if !is_boundary(text, i) && !follows(i) {
            let boundary =
                (i + 1..text.len()).find(|&j| text[j].lower == ch && is_boundary(text, j));
            i = boundary.unwrap_or(i);
        }
        score += 1;
        if follows(i) {
            score += 5; // suite de caractères
        }
        if is_boundary(text, i) {
            score += 8; // début de mot
        }
        positions.push(text[i].at);
        prev = Some(i);
        from = i + 1;
    }
    Some((score, positions))
}

pub fn fuzzy_match<'a>(path: &'a str, query: &str) -> Option<FuzzyMatch<'a>> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(FuzzyMatch {
            path,
            score: 0.,
            positions: Vec::new(),
        });
    }
    let text: Vec<Letter> = path
        .char_indices()
        .map(|(at, original)| Letter {
            at,
            original,
            lower: lower(original),
        })
        .collect();
    let name_start = text
        .iter()
        .rposition(|l| l.original == '/')
        .map_or(0, |i| i + 1);

    // D'abord dans le nom de fichier seul (beaucoup plus pertinent), sinon dans tout le chemin.
    let in_name = (!query.contains('/'))
        .then(|| match_from(&text, &query, name_start))
        .flatten()
        .map(|(score, positions)| (score + 100, positions));
    let (score, positions) = in_name.or_else(|| match_from(&text, &query, 0))?;
    // À score égal, les chemins courts d'abord.
    Some(FuzzyMatch {
        path,
        score: (score * 10) as f64 - text.len() as f64 / 10.,
        positions,
    })
}

pub fn fuzzy_search<'a>(paths: &'a [String], query: &str, limit: usize) -> Vec<FuzzyMatch<'a>> {
    let mut found: Vec<FuzzyMatch> = paths
        .iter()
        .filter_map(|path| fuzzy_match(path, query))
        .collect();
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    found.truncate(limit);
    found
}

/// Cas de `src/lib/fuzzy.test.ts`.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_letters_in_order() {
        assert!(fuzzy_match("src/lib/store.ts", "store").is_some());
        assert!(fuzzy_match("src/lib/store.ts", "erots").is_none());
    }

    #[test]
    fn favors_file_names_and_word_starts() {
        let paths = [
            "src/components/Terminal.tsx",
            "src/lib/settings.ts",
            "src/lib/store.ts",
        ]
        .map(String::from);
        assert_eq!(fuzzy_search(&paths, "store", 50)[0].path, paths[2]);
        assert_eq!(fuzzy_search(&paths, "term", 50)[0].path, paths[0]);
    }

    #[test]
    fn gives_positions_to_highlight() {
        assert_eq!(fuzzy_match("a/store.ts", "st").unwrap().positions, [2, 3]);
        // En octets : un accent avant les lettres trouvées les décale.
        assert_eq!(fuzzy_match("é/store.ts", "st").unwrap().positions, [3, 4]);
    }
}

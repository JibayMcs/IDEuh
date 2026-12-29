//! Liens du terminal : hyperliens déclarés par le programme (OSC 8), adresses et positions dans
//! un fichier (`chemin:ligne:colonne`) écrites en clair, y compris coupées par le retour à la
//! ligne automatique.
//!
//! Une position n'est qu'un candidat : c'est la vue qui vérifie que le fichier existe
//! ([`FileRef::resolve`]), ce qui écarte les heures, les ports et le reste.

use std::path::{Path, PathBuf};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;

/// Un lien et les cellules qu'il occupe (bornes comprises).
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub target: Target,
    pub start: Point,
    pub end: Point,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Url(String),
    File(FileRef),
}

/// Position dans un fichier, telle qu'un programme l'a écrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub path: String,
    /// À partir de 1.
    pub line: u32,
    pub column: Option<u32>,
}

impl FileRef {
    /// Fichier désigné : un chemin relatif se cherche dans `dirs`, dans l'ordre.
    pub fn resolve(&self, dirs: &[PathBuf]) -> Option<PathBuf> {
        let path = match self.path.strip_prefix("~/") {
            Some(rest) => std::env::home_dir()?.join(rest),
            None => PathBuf::from(&self.path),
        };
        if path.is_absolute() {
            return path.is_file().then_some(path);
        }
        let mut candidates = dirs.iter().map(|dir| dir.join(&path));
        candidates
            .find(|path| path.is_file())
            .map(|path| tidy(&path))
    }
}

/// Retire les `.` d'un chemin (`/p/./a.rs`), que l'éditeur prendrait pour un autre fichier.
fn tidy(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Seuls ces schémas sont ouverts : la sortie d'un programme ne doit pas pouvoir lancer
/// n'importe quel gestionnaire du système.
const SCHEMES: [&str; 3] = ["https://", "http://", "mailto:"];

/// Nombre de lignes repliées suivies de part et d'autre du point.
const MAX_WRAPPED: i32 = 50;

fn allowed(url: &str) -> bool {
    SCHEMES.iter().any(|scheme| url.starts_with(scheme))
}

pub fn link_at<T>(term: &Term<T>, point: Point) -> Option<Link> {
    let grid = term.grid();
    let last = Column(grid.columns() - 1);
    if let Some(link) = grid[point].hyperlink() {
        let url = link.uri().to_owned();
        let same = |column: usize| {
            grid[point.line][Column(column)]
                .hyperlink()
                .is_some_and(|other| other == link)
        };
        let mut start = point.column.0;
        while start > 0 && same(start - 1) {
            start -= 1;
        }
        let mut end = point.column.0;
        while end < last.0 && same(end + 1) {
            end += 1;
        }
        return allowed(&url).then(|| Link {
            target: Target::Url(url),
            start: Point::new(point.line, Column(start)),
            end: Point::new(point.line, Column(end)),
        });
    }

    let wraps = |line: Line| grid[line][last].flags.contains(Flags::WRAPLINE);
    let mut first = point.line;
    while first > grid.topmost_line() && point.line.0 - first.0 < MAX_WRAPPED && wraps(first - 1) {
        first -= 1;
    }
    let mut bottom = point.line;
    while bottom < grid.bottommost_line() && bottom.0 - point.line.0 < MAX_WRAPPED && wraps(bottom)
    {
        bottom += 1;
    }

    let mut text = Vec::new();
    let mut points = Vec::new();
    for line in first.0..=bottom.0 {
        for column in 0..grid.columns() {
            let cell = &grid[Line(line)][Column(column)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(cell.c);
            points.push(Point::new(Line(line), Column(column)));
        }
    }

    let index = points.iter().rposition(|p| *p <= point)?;
    let (target, start, end) = match find_url(&text, index) {
        Some((start, end)) => (Target::Url(text[start..=end].iter().collect()), start, end),
        None => {
            let (file, start, end) = find_file(&text, index)?;
            (Target::File(file), start, end)
        }
    };
    Some(Link {
        target,
        start: points[start],
        end: points[end],
    })
}

/// Position dans un fichier qui contient le caractère `index`, et ses bornes (comprises) :
/// `chemin:ligne`, `chemin:ligne:colonne` ou `chemin(ligne,colonne)`, comme l'écrivent les
/// compilateurs, `grep -n` et les traces d'appels.
fn find_file(text: &[char], index: usize) -> Option<(FileRef, usize, usize)> {
    let stop =
        |c: char| c.is_whitespace() || c.is_control() || "\"'<>`|*?\u{ab}\u{bb}│┃".contains(c);
    if stop(*text.get(index)?) {
        return None;
    }
    let mut start = index;
    while start > 0 && !stop(text[start - 1]) {
        start -= 1;
    }
    let mut limit = index + 1;
    while limit < text.len() && !stop(text[limit]) {
        limit += 1;
    }
    // Ce qui ouvre une parenthèse ou une liste n'appartient pas au chemin.
    while start < limit && "([{=,;:".contains(text[start]) {
        start += 1;
    }
    let scheme = ['f', 'i', 'l', 'e', ':', '/', '/'];
    if text[start..limit].starts_with(&scheme) {
        start += scheme.len();
    }
    for mark in start + 1..limit {
        let close = match text[mark] {
            ':' => None,
            '(' => Some(')'),
            _ => continue,
        };
        let Some((line, mut end)) = number(text, mark + 1, limit) else {
            continue;
        };
        let mut column = None;
        let separator = if close.is_some() { ',' } else { ':' };
        if end < limit
            && text[end] == separator
            && let Some((value, after)) = number(text, end + 1, limit)
        {
            (column, end) = (Some(value), after);
        }
        if let Some(close) = close {
            if end >= limit || text[end] != close {
                continue;
            }
            end += 1;
        }
        let path: String = text[start..mark].iter().collect();
        if path.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let file = FileRef { path, line, column };
        return (start <= index && index < end).then_some((file, start, end - 1));
    }
    None
}

/// Nombre non nul écrit à partir de `from`, et la position qui le suit. `12abc` n'en est pas un.
fn number(text: &[char], from: usize, limit: usize) -> Option<(u32, usize)> {
    let digits = text.get(from..limit)?;
    let count = digits.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits.get(count).is_some_and(|c| c.is_alphanumeric()) {
        return None;
    }
    let value: u32 = digits[..count].iter().collect::<String>().parse().ok()?;
    (value > 0).then_some((value, from + count))
}

/// Bornes (comprises) de l'adresse qui contient le caractère `index`.
fn find_url(text: &[char], index: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c.is_control() || "\"'<>`{}|\\^│┃".contains(c);
    if stop(*text.get(index)?) {
        return None;
    }
    let mut begin = index;
    while begin > 0 && !stop(text[begin - 1]) {
        begin -= 1;
    }
    let mut end = index;
    while end + 1 < text.len() && !stop(text[end + 1]) {
        end += 1;
    }
    let start = (begin..=index).find(|&i| {
        SCHEMES
            .iter()
            .any(|s| text[i..=end].iter().take(s.len()).copied().eq(s.chars()))
    })?;
    // La ponctuation finale appartient à la phrase, pas à l'adresse.
    while end > start {
        let c = text[end];
        let unbalanced = |open: char, close: char| {
            let count = |x| text[start..=end].iter().filter(|&&c| c == x).count();
            c == close && count(close) > count(open)
        };
        if ".,;:!?".contains(c) || unbalanced('(', ')') || unbalanced('[', ']') {
            end -= 1;
        } else {
            break;
        }
    }
    (index <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::{FileRef, find_file, find_url};

    fn url(line: &str, index: usize) -> Option<String> {
        let text: Vec<char> = line.chars().collect();
        find_url(&text, index).map(|(s, e)| text[s..=e].iter().collect())
    }

    #[test]
    fn trims_punctuation_and_parentheses() {
        let line = "voir (https://exemple.fr/a_(b)). Fin";
        assert_eq!(url(line, 10).as_deref(), Some("https://exemple.fr/a_(b)"));
        assert_eq!(url(line, 0), None);
        assert_eq!(url("file:///etc/passwd", 3), None);
    }

    /// Position trouvée sous le premier caractère de `under`, et le texte souligné.
    fn file(line: &str, under: &str) -> Option<(String, u32, Option<u32>, String)> {
        let text: Vec<char> = line.chars().collect();
        let index = line[..line.find(under).unwrap()].chars().count();
        let (FileRef { path, line, column }, start, end) = find_file(&text, index)?;
        Some((path, line, column, text[start..=end].iter().collect()))
    }

    #[test]
    fn positions_written_by_compilers_and_tools() {
        for (line, path, at, column, shown) in [
            (
                "  --> src/main.rs:12:5",
                "src/main.rs",
                12,
                Some(5),
                "src/main.rs:12:5",
            ),
            (
                "src/a.rs:12:let x = 1;",
                "src/a.rs",
                12,
                None,
                "src/a.rs:12",
            ),
            (
                "src/a.ts(3,14): error TS1",
                "src/a.ts",
                3,
                Some(14),
                "src/a.ts(3,14)",
            ),
            (
                "at f (/p/b.js:10:5)",
                "/p/b.js",
                10,
                Some(5),
                "/p/b.js:10:5",
            ),
            (
                "at file:///p/b.mjs:7:1",
                "/p/b.mjs",
                7,
                Some(1),
                "/p/b.mjs:7:1",
            ),
            ("voir ./été.rs:4.", "./été.rs", 4, None, "./été.rs:4"),
            (
                "C:\\p\\a.rs:3:4",
                "C:\\p\\a.rs",
                3,
                Some(4),
                "C:\\p\\a.rs:3:4",
            ),
            ("Makefile:8: erreur", "Makefile", 8, None, "Makefile:8"),
            (
                "app/[id]/p.tsx:2:3",
                "app/[id]/p.tsx",
                2,
                Some(3),
                "app/[id]/p.tsx:2:3",
            ),
        ] {
            let expected = (path.to_string(), at, column, shown.to_string());
            assert_eq!(
                file(line, &path[path.len() - 2..]),
                Some(expected),
                "{line}"
            );
        }
    }

    #[test]
    fn what_is_not_a_position() {
        for (line, under) in [
            ("src/main.rs", "main"),
            ("12:30:45", "30"),
            ("a.rs:0", "a.rs"),
            ("a.rs:12abc", "a.rs"),
            ("a.rs:99999999999", "a.rs"),
            // Le reste de la ligne n'est pas cliquable.
            ("a.rs:3:let", "let"),
            ("a.rs:3 suite", "suite"),
        ] {
            assert_eq!(file(line, under), None, "{line}");
        }
    }

    #[test]
    fn only_existing_files_are_resolved_first_directory_first() {
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(b.join("x.rs"), "").unwrap();
        let at = |path: &str| FileRef {
            path: path.into(),
            line: 1,
            column: None,
        };
        let dirs = [a.clone(), b.clone()];
        assert_eq!(at("./x.rs").resolve(&dirs), Some(b.join("x.rs")));
        assert_eq!(at("y.rs").resolve(&dirs), None);
        assert_eq!(at("../b").resolve(&dirs), None, "un dossier ne s'ouvre pas");
        std::fs::write(a.join("x.rs"), "").unwrap();
        assert_eq!(at("x.rs").resolve(&dirs), Some(a.join("x.rs")));
        let absolute = b.join("x.rs");
        assert_eq!(at(&absolute.to_string_lossy()).resolve(&[]), Some(absolute));
    }
}

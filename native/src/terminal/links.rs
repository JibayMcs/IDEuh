//! Liens du terminal : hyperliens déclarés par le programme (OSC 8) et adresses écrites en
//! clair, y compris coupées par le retour à la ligne automatique.

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;

/// Un lien et les cellules qu'il occupe (bornes comprises).
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub url: String,
    pub start: Point,
    pub end: Point,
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
            url,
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
    let (start, end) = find_url(&text, index)?;
    Some(Link {
        url: text[start..=end].iter().collect(),
        start: points[start],
        end: points[end],
    })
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
    use super::find_url;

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
}

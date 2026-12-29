//! Recherche dans un terminal, historique compris. L'occurrence courante est la sélection : elle
//! suit le texte quand la sortie défile, et se copie comme une autre.

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};

pub struct Search {
    regex: RegexSearch,
}

impl Search {
    /// Texte à chercher tel quel ; sans majuscule, la casse est ignorée. `None` s'il est vide.
    pub fn new(text: &str) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let mut pattern = String::with_capacity(text.len());
        for c in text.chars() {
            if c.is_ascii_punctuation() {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        // Échoue si le texte est démesuré : il n'est alors pas cherché.
        let regex = RegexSearch::new(&pattern).ok()?;
        Some(Self { regex })
    }

    /// Sélectionne et montre l'occurrence suivante (`Direction::Right`) ou précédente, en
    /// reprenant à l'autre bout ; faux s'il n'y en a aucune. `again` : à partir de l'occurrence
    /// courante, sinon à partir du bas de ce qui est affiché.
    pub fn go<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        direction: Direction,
        again: bool,
    ) -> bool {
        let current = again
            .then(|| term.selection.as_ref()?.to_range(term))
            .flatten();
        let origin = match (current, direction) {
            (Some(range), Direction::Right) => range.end.add(term, Boundary::None, 1),
            (Some(range), Direction::Left) => range.start.sub(term, Boundary::None, 1),
            (None, _) => {
                let bottom = term.screen_lines() as i32 - 1 - term.grid().display_offset() as i32;
                Point::new(Line(bottom), term.last_column())
            }
        };
        let side = match direction {
            Direction::Right => Side::Left,
            Direction::Left => Side::Right,
        };
        let Some(found) = term.search_next(&mut self.regex, origin, direction, side, None) else {
            term.selection = None;
            return false;
        };
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        term.scroll_to_point(*found.start());
        term.selection = Some(selection);
        true
    }

    /// Occurrences visibles.
    pub fn visible<T>(&mut self, term: &Term<T>) -> Vec<Match> {
        let top = Line(-(term.grid().display_offset() as i32));
        let bottom = top + (term.screen_lines() - 1);
        let (start, end) = (
            Point::new(top, Column(0)),
            Point::new(bottom, term.last_column()),
        );
        RegexIter::new(start, end, Direction::Right, term, &mut self.regex).collect()
    }
}

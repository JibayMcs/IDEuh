//! Positions d'un texte entre le client LSP du cœur (colonnes en octets) et l'éditeur de
//! gpui-component (octets du texte entier, ou colonnes en caractères).

use std::ops::Range as Span;

use gpui_component::input::{Rope, RopeExt};
use ideuh_core::lsp_client::position::{Position, Range};

/// Octet du texte d'une position du cœur, ramenée dans sa ligne.
pub(super) fn offset(text: &Rope, position: Position) -> usize {
    let row = position.line as usize;
    if row >= text.lines_len() {
        return text.len();
    }
    let line = text.slice_line(row).to_string();
    let line = line.trim_end_matches(['\n', '\r']);
    text.line_start_offset(row) + line.floor_char_boundary(position.column as usize)
}

pub(super) fn span(text: &Rope, range: Range) -> Span<usize> {
    let start = offset(text, range.start);
    start..offset(text, range.end).max(start)
}

/// Position du cœur d'un octet du texte.
pub fn position(text: &Rope, offset: usize) -> Position {
    let point = text.offset_to_point(offset);
    Position::new(point.row as u32, point.column as u32)
}

/// Plage du cœur dans l'unité de l'éditeur.
pub(super) fn to_editor(text: &Rope, range: Range) -> lsp_types::Range {
    let at = |position| text.offset_to_position(offset(text, position));
    lsp_types::Range::new(at(range.start), at(range.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_change_unit() {
        let text = Rope::from("a\nété 🦀 b\n");
        // « b » : octet 11 de la ligne, 6e caractère.
        let b = Position::new(1, 11);
        assert_eq!(offset(&text, b), 13);
        assert_eq!(position(&text, 13), b);
        let shown = to_editor(&text, Range::new(b, Position::new(1, 99)));
        assert_eq!((shown.start.line, shown.start.character), (1, 6));
        assert_eq!(shown.end.character, 7);
        // Au-delà du texte.
        assert_eq!(offset(&text, Position::new(9, 0)), text.len());
        assert_eq!(span(&text, Range::new(b, Position::new(0, 0))), 13..13);
    }
}

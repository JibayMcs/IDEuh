//! Positions dans un texte. L'éditeur natif compte les colonnes en **octets UTF-8** ; un serveur
//! LSP les compte en unités UTF-16, sauf s'il accepte l'UTF-8 (`positionEncoding`, LSP 3.17).
//!
//! `é` vaut 2 octets et 1 unité UTF-16, `🦀` 4 octets et 2 unités : sans conversion, tout ce qui suit
//! un accent ou un emoji sur la ligne est décalé.

use serde_json::{Value, json};

/// Unité dans laquelle un serveur compte les colonnes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    /// Caractères Unicode : aussi l'unité d'un éditeur qui compterait en `char`.
    Utf32,
}

impl Encoding {
    /// Unité annoncée par le serveur (`capabilities.positionEncoding`) ; UTF-16 par défaut.
    pub fn negotiated(capability: Option<&str>) -> Self {
        match capability {
            Some("utf-8") => Self::Utf8,
            Some("utf-32") => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    /// Longueur de `text` dans cette unité.
    pub fn len(self, text: &str) -> usize {
        match self {
            Self::Utf8 => text.len(),
            Self::Utf16 => text.chars().map(char::len_utf16).sum(),
            Self::Utf32 => text.chars().count(),
        }
    }

    /// Octet de `text` à la colonne `column` : ramené au début du caractère si elle tombe au
    /// milieu, et à la fin du texte si elle le dépasse.
    pub fn byte(self, text: &str, column: usize) -> usize {
        if self == Self::Utf8 {
            return text.floor_char_boundary(column);
        }
        let mut units = 0;
        for (byte, c) in text.char_indices() {
            units += if self == Self::Utf16 { c.len_utf16() } else { 1 };
            if units > column {
                return byte;
            }
        }
        text.len()
    }
}

/// Position de l'éditeur : ligne à partir de 0, colonne en octets depuis le début de la ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

impl Position {
    pub const fn new(line: u32, column: u32) -> Self {
        Self { line, column }
    }
}

/// Plage de l'éditeur, fin exclue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    pub const fn new(start: Position, end: Position) -> Self {
        Self { start, end }
    }
}

/// Position telle qu'elle circule dans le protocole, dans l'unité du serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WirePosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WireRange {
    pub start: WirePosition,
    pub end: WirePosition,
}

/// Entier positif ; certains serveurs envoient un très grand nombre pour « la fin de la ligne ».
fn number(v: &Value) -> Option<u32> {
    let n = v.as_u64().or_else(|| v.as_f64().map(|f| f as u64))?;
    Some(n.min(u32::MAX as u64) as u32)
}

impl WirePosition {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            line: number(v.get("line")?)?,
            character: number(v.get("character")?)?,
        })
    }

    pub fn json(self) -> Value {
        json!({ "line": self.line, "character": self.character })
    }
}

impl WireRange {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            start: WirePosition::parse(v.get("start")?)?,
            end: WirePosition::parse(v.get("end")?)?,
        })
    }

    pub fn json(self) -> Value {
        json!({ "start": self.start.json(), "end": self.end.json() })
    }
}

/// Texte et début de chacune de ses lignes. Comme dans le protocole, une ligne finit par `\n`,
/// `\r\n` ou `\r`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    text: String,
    /// Octet du début de chaque ligne ; la première est toujours là.
    lines: Vec<usize>,
}

/// Ajoute les débuts de ligne qui suivent l'octet `from`.
fn scan_lines(text: &str, from: usize, lines: &mut Vec<usize>) {
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate().skip(from) {
        if *b == b'\n' || (*b == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
            lines.push(i + 1);
        }
    }
}

impl Text {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let mut lines = vec![0];
        scan_lines(&text, 0, &mut lines);
        Self { text, lines }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Ligne sans sa fin de ligne ; vide au-delà de la dernière.
    pub fn line(&self, line: u32) -> &str {
        let line = line as usize;
        let Some(&start) = self.lines.get(line) else {
            return "";
        };
        let end = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches(['\r', '\n'])
    }

    /// Position ramenée dans le texte : fin de la ligne, ou fin du texte.
    fn clamp(&self, line: u32, byte: impl FnOnce(&str) -> usize) -> Position {
        let last = (self.lines.len() - 1) as u32;
        if line > last {
            return Position::new(last, self.line(last).len() as u32);
        }
        Position::new(line, byte(self.line(line)) as u32)
    }

    /// Octet d'une position (ramenée dans le texte).
    pub fn offset(&self, position: Position) -> usize {
        let p = self.clamp(position.line, |l| l.floor_char_boundary(position.column as usize));
        self.lines[p.line as usize] + p.column as usize
    }

    /// Position d'un octet du texte.
    pub fn position(&self, offset: usize) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        Position::new(line as u32, (offset - self.lines[line]) as u32)
    }

    /// Texte d'une plage.
    pub fn slice(&self, range: Range) -> &str {
        let (start, end) = (self.offset(range.start), self.offset(range.end));
        &self.text[start.min(end)..end.max(start)]
    }

    /// Colonne d'une position dans une autre unité (`Utf32` : en caractères).
    pub fn column_in(&self, position: Position, encoding: Encoding) -> u32 {
        self.to_wire(position, encoding).character
    }

    /// Position dont la colonne est donnée dans une autre unité.
    pub fn position_from(&self, line: u32, column: u32, encoding: Encoding) -> Position {
        self.clamp(line, |l| encoding.byte(l, column as usize))
    }

    pub(crate) fn to_wire(&self, position: Position, encoding: Encoding) -> WirePosition {
        let p = self.clamp(position.line, |l| l.floor_char_boundary(position.column as usize));
        WirePosition {
            line: p.line,
            character: encoding.len(&self.line(p.line)[..p.column as usize]) as u32,
        }
    }

    pub(crate) fn range_to_wire(&self, range: Range, encoding: Encoding) -> WireRange {
        WireRange {
            start: self.to_wire(range.start, encoding),
            end: self.to_wire(range.end, encoding),
        }
    }

    pub(crate) fn range_from_wire(&self, range: WireRange, encoding: Encoding) -> Range {
        let position = |p: WirePosition| self.position_from(p.line, p.character, encoding);
        Range::new(position(range.start), position(range.end))
    }

    /// Remplace une plage, en ne recalculant que les lignes qui la suivent.
    pub fn replace(&mut self, range: Range, new_text: &str) {
        let (a, b) = (self.offset(range.start), self.offset(range.end));
        let (start, end) = (a.min(b), a.max(b));
        self.text.replace_range(start..end, new_text);
        // Une ligne de plus en arrière : `\n` inséré juste après un `\r` prolonge la fin de ligne.
        let first = self.lines.partition_point(|&l| l <= start).saturating_sub(2);
        self.lines.truncate(first + 1);
        let from = self.lines[first];
        scan_lines(&self.text, from, &mut self.lines);
    }
}

/// Remplacement d'une plage par un texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

/// Applique des éditions exprimées sur le texte de départ, comme le protocole les définit :
/// l'ordre ne compte qu'entre insertions au même endroit. `None` si deux éditions se recouvrent.
pub fn apply_edits(text: &Text, edits: &[TextEdit]) -> Option<String> {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            (
                text.offset(e.range.start),
                text.offset(e.range.end),
                e.new_text.as_str(),
            )
        })
        .collect();
    spans.sort_by_key(|&(start, end, _)| (start, end));
    let mut out = String::with_capacity(text.as_str().len());
    let mut at = 0;
    for (start, end, new_text) in spans {
        if start < at || end < start {
            return None;
        }
        out.push_str(&text.as_str()[at..start]);
        out.push_str(new_text);
        at = end;
    }
    out.push_str(&text.as_str()[at..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "é = \"🦀\"; x";

    #[test]
    fn columns_convert_in_each_encoding() {
        let text = Text::new(format!("début\n{LINE}\n"));
        let x = Position::new(1, LINE.find('x').unwrap() as u32);
        assert_eq!(x.column, 13);
        for (encoding, column) in [(Encoding::Utf8, 13), (Encoding::Utf16, 10), (Encoding::Utf32, 9)] {
            assert_eq!(text.column_in(x, encoding), column, "{encoding:?}");
            assert_eq!(text.position_from(1, column, encoding), x, "{encoding:?}");
        }
        // Chaque frontière de caractère fait l'aller-retour.
        for (byte, _) in LINE.char_indices() {
            let p = Position::new(1, byte as u32);
            for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
                assert_eq!(text.position_from(1, text.column_in(p, encoding), encoding), p);
            }
        }
    }

    #[test]
    fn composed_characters_convert() {
        // Accent combinant (e + U+0301), famille jointe par ZWJ, drapeau.
        let line = "e\u{301} 👨\u{200d}👩 🇫🇷|";
        let text = Text::new(line);
        let end = Position::new(0, line.find('|').unwrap() as u32);
        assert_eq!(text.column_in(end, Encoding::Utf16), 2 + 1 + 5 + 1 + 4);
        assert_eq!(text.position_from(0, 13, Encoding::Utf16), end);
    }

    #[test]
    fn out_of_range_positions_are_clamped() {
        let text = Text::new("é🦀\r\nfin");
        // Au milieu de la paire UTF-16 du crabe : son début.
        assert_eq!(text.position_from(0, 2, Encoding::Utf16), Position::new(0, 2));
        // Au milieu du é en UTF-8 : son début.
        assert_eq!(text.position_from(0, 1, Encoding::Utf8), Position::new(0, 0));
        // Au-delà de la ligne : avant sa fin de ligne.
        assert_eq!(text.position_from(0, 99, Encoding::Utf16), Position::new(0, 6));
        assert_eq!(text.position_from(7, 0, Encoding::Utf16), Position::new(1, 3));
        assert_eq!(text.offset(Position::new(9, 9)), text.as_str().len());
    }

    #[test]
    fn huge_columns_are_read() {
        let v = json!({ "line": 0, "character": 1.7976931348623157e308 });
        assert_eq!(WirePosition::parse(&v).unwrap().character, u32::MAX);
        assert_eq!(WirePosition::parse(&json!({ "line": 0 })), None);
    }

    #[test]
    fn lines_follow_every_line_ending() {
        let text = Text::new("a\nb\r\nc\rd");
        assert_eq!(text.line_count(), 4);
        assert_eq!(
            (0..5).map(|l| text.line(l)).collect::<Vec<_>>(),
            ["a", "b", "c", "d", ""]
        );
        assert_eq!(text.position(5), Position::new(2, 0));
        assert_eq!(text.position(99), Position::new(3, 1));
    }

    #[test]
    fn replace_keeps_the_line_index_exact() {
        let cases = [
            ("a\nb\nc", (0, 1), (2, 0), "é\n🦀"),
            ("a\nb\nc", (1, 0), (1, 1), ""),
            ("a\rb", (1, 0), (1, 0), "\n"),
            ("a\r\nb", (0, 1), (1, 0), ""),
            ("", (0, 0), (0, 0), "x\ny\n"),
            ("un\ndeux\ntrois", (2, 5), (2, 5), "\nquatre"),
        ];
        for (before, start, end, new_text) in cases {
            let mut text = Text::new(before);
            let range = Range::new(Position::new(start.0, start.1), Position::new(end.0, end.1));
            let (a, b) = (text.offset(range.start), text.offset(range.end));
            let expected = format!("{}{new_text}{}", &before[..a], &before[b..]);
            text.replace(range, new_text);
            assert_eq!(text, Text::new(expected), "{before:?}");
        }
    }

    #[test]
    fn edits_apply_on_the_initial_text() {
        let text = Text::new("let été = 1;\nété");
        let edit = |l, a, b, t: &str| TextEdit {
            range: Range::new(Position::new(l, a), Position::new(l, b)),
            new_text: t.into(),
        };
        let edits = [edit(1, 0, 5, "hiver"), edit(0, 4, 9, "hiver"), edit(0, 0, 0, "// 🦀\n")];
        assert_eq!(apply_edits(&text, &edits).unwrap(), "// 🦀\nlet hiver = 1;\nhiver");
        // Insertions au même endroit : dans l'ordre donné.
        let inserts = [edit(0, 0, 0, "a"), edit(0, 0, 0, "b")];
        assert!(apply_edits(&text, &inserts).unwrap().starts_with("ablet"));
        assert_eq!(apply_edits(&text, &[edit(0, 0, 6, ""), edit(0, 4, 9, "")]), None);
    }
}

//! Calculs sur le texte d'un fichier : positions, différence minimale, indentation.

use std::ops::Range;

use gpui_component::input::{Rope, RopeExt, TabSize};

/// Position en octets d'une ligne et d'une colonne à partir de 1 ; la colonne est en unités
/// UTF-16, comme les donnent la recherche, l'index et les serveurs de langage. Au-delà de la fin,
/// la dernière position possible.
pub fn offset(text: &Rope, line: u32, column: u32) -> usize {
    let row = (line.saturating_sub(1) as usize).min(text.lines_len().saturating_sub(1));
    let mut units = 0;
    let before: usize = text
        .slice_line(row)
        .chars()
        .take_while(|c| {
            units += c.len_utf16() as u32;
            units < column && !matches!(c, '\n' | '\r')
        })
        .map(char::len_utf8)
        .sum();
    text.line_start_offset(row) + before
}

/// Ce qui change de `old` à `new` : la plage à remplacer, et par quoi. Le reste du texte n'est
/// pas touché, donc ni le curseur ni le défilement ne sautent.
pub fn difference<'a>(old: &str, new: &'a str) -> (Range<usize>, &'a str) {
    let same = |(a, b): &(char, char)| a == b;
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let (old_rest, new_rest) = (&old[prefix..], &new[prefix..]);
    let suffix: usize = old_rest
        .chars()
        .rev()
        .zip(new_rest.chars().rev())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (
        prefix..old.len() - suffix,
        &new_rest[..new_rest.len() - suffix],
    )
}

/// Où se retrouve la position `at` quand `range` est remplacée par `len` octets.
pub fn moved(at: usize, range: &Range<usize>, len: usize) -> usize {
    match at {
        at if at <= range.start => at,
        at if at >= range.end => at - range.end + range.start + len,
        // Dans ce qui a été remplacé.
        _ => range.start,
    }
}

/// Saisie de « aller à la ligne » : `ligne` ou `ligne:colonne`, à partir de 1.
pub fn parse_position(input: &str) -> Option<(u32, u32)> {
    let (line, column) = match input.split_once([':', ',']) {
        Some((line, column)) => (line, column.trim()),
        None => (input, ""),
    };
    let line = line.trim().parse().ok().filter(|line| *line > 0)?;
    let column = match column {
        "" => 1,
        column => column.parse().ok().filter(|column| *column > 0)?,
    };
    Some((line, column))
}

/// Lignes lues pour deviner l'indentation.
const SAMPLED_LINES: usize = 2_000;

/// Indentation du fichier, ou `default` espaces s'il n'en impose pas.
pub fn indentation(text: &str, default: usize) -> TabSize {
    let (mut tabs, mut spaces) = (0, 0);
    // Écarts entre deux lignes voisines, de 2 à 8 espaces.
    let mut steps = [0usize; 9];
    let mut previous = 0;
    for line in text.lines().take(SAMPLED_LINES) {
        let content = line.trim_start_matches([' ', '\t']);
        // Ni les lignes vides, ni la suite d'un commentaire (` * …`).
        if content.is_empty() || content.starts_with('*') {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let indent = line.len() - content.len();
        spaces += usize::from(indent > 0);
        let step = indent.abs_diff(previous);
        if (2..steps.len()).contains(&step) {
            steps[step] += 1;
        }
        previous = indent;
    }
    let hard_tabs = tabs > spaces;
    let step = (2..steps.len()).rev().max_by_key(|step| steps[*step]);
    let tab_size = match step {
        Some(step) if !hard_tabs && steps[step] > 0 => step,
        _ => default,
    };
    TabSize {
        tab_size,
        hard_tabs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units() {
        let text = Rope::from("un\ndé😀x\nfin");
        assert_eq!(offset(&text, 1, 1), 0);
        assert_eq!(offset(&text, 2, 3), 3 + 3);
        // L'émoji compte pour deux unités, et quatre octets.
        assert_eq!(offset(&text, 2, 5), 3 + 7);
        assert_eq!(offset(&text, 1, 99), 2);
        assert_eq!(offset(&text, 99, 99), text.len());
        assert_eq!(offset(&Rope::from(""), 4, 2), 0);
    }

    #[test]
    fn only_what_changed_is_replaced() {
        let apply = |old: &str, new: &str| {
            let (range, with) = difference(old, new);
            let mut text = old.to_string();
            text.replace_range(range.clone(), with);
            assert_eq!(text, new);
            (range, with.to_string())
        };
        assert_eq!(apply("un deux trois", "un 2 trois"), (3..7, "2".into()));
        assert_eq!(apply("aa", "aaa"), (2..2, "a".into()));
        assert_eq!(apply("é", "è"), (0..2, "è".into()));
        assert_eq!(apply("a", "a"), (1..1, String::new()));
        assert_eq!(apply("", "x"), (0..0, "x".into()));
        let after = |at| moved(at, &(3..7), 1);
        assert_eq!([2, 3, 5, 7, 9].map(after), [2, 3, 3, 4, 6]);
    }

    #[test]
    fn a_position_is_a_line_and_maybe_a_column() {
        assert_eq!(parse_position(" 12 "), Some((12, 1)));
        assert_eq!(parse_position("12:"), Some((12, 1)));
        assert_eq!(parse_position("12:5"), Some((12, 5)));
        assert_eq!(parse_position("3, 4"), Some((3, 4)));
        for wrong in ["", "0", "a", "1:b", "1:0", "-2"] {
            assert_eq!(parse_position(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn indentation_is_read_from_the_file() {
        let read = |text: &str| {
            let tab = indentation(text, 4);
            (tab.tab_size, tab.hard_tabs)
        };
        assert_eq!(read("a\nb\n"), (4, false));
        assert_eq!(read("a {\n  b {\n    c\n  }\n}\n"), (2, false));
        assert_eq!(read("a:\n    b\n    c\nd:\n    e\n"), (4, false));
        assert_eq!(read("func a():\n\tpass\n"), (4, true));
        assert_eq!(read("/**\n * a\n */\nb {\n   c\n}\n"), (3, false));
    }
}

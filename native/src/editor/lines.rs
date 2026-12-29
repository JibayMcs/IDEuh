//! Coloration ligne par ligne des fichiers dont aucune grammaire tree-sitter n'est fournie : les
//! fichiers d'environnement (`.env`), portés de `src/lib/languages/dotenv.ts`, et les fichiers
//! `clé = valeur` à sections (INI, scènes et ressources Godot).

use std::ops::Range;
use std::rc::Rc;

use gpui::{Context, HighlightStyle, SharedString, Window};
use gpui_component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope, RopeExt,
};

pub const DOTENV: &str = "dotenv";
pub const INI: &str = "ini";

/// Le langage est colorié ici, et non par tree-sitter.
pub fn handles(language: &str) -> bool {
    matches!(language, DOTENV | INI)
}

pub fn factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        handles(language).then(|| {
            Box::new(LineHighlighter {
                ini: language == INI,
                text: Rope::from(""),
            }) as Box<dyn InputHighlighter>
        })
    })
}

struct LineHighlighter {
    ini: bool,
    text: Rope,
}

impl InputHighlighter for LineHighlighter {
    fn language(&self) -> SharedString {
        if self.ini { INI } else { DOTENV }.into()
    }

    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.text = text.clone();
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut styles = Vec::new();
        let mut done = range.start;
        let first = self.text.offset_to_point(range.start).row;
        for row in first..self.text.lines_len() {
            let start = self.text.line_start_offset(row);
            if start >= range.end {
                break;
            }
            let line = self.text.slice_line(row).to_string();
            for (token, name) in tokens(&line, self.ini) {
                let from = (start + token.start).max(done);
                let to = (start + token.end).min(range.end);
                if from >= to {
                    continue;
                }
                if from > done {
                    styles.push((done..from, HighlightStyle::default()));
                }
                styles.push((from..to, resolver.style(name).unwrap_or_default()));
                done = to;
            }
        }
        if done < range.end {
            styles.push((done..range.end, HighlightStyle::default()));
        }
        styles
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

type Token = (Range<usize>, &'static str);

/// Morceaux coloriés d'une ligne, dans l'ordre et sans recouvrement. Les noms sont ceux des
/// couleurs du thème.
fn tokens(line: &str, ini: bool) -> Vec<Token> {
    let mut found = Vec::new();
    let line = line.trim_end();
    let mut at = line.len() - line.trim_start().len();
    let rest = &line[at..];
    if rest.starts_with('#') || (ini && rest.starts_with(';')) {
        found.push((at..line.len(), "comment"));
        return found;
    }
    if ini && rest.starts_with('[') {
        found.push((at..line.len(), "type"));
        return found;
    }
    if !ini
        && let Some(after) = rest.strip_prefix("export")
        && after.starts_with([' ', '\t'])
    {
        found.push((at..at + "export".len(), "keyword"));
        at = line.len() - after.trim_start().len();
    }
    let Some(equals) = line[at..].find('=').map(|found| at + found) else {
        return found;
    };
    let key = line[at..equals].trim_end().len();
    if key > 0 {
        found.push((at..at + key, "property"));
    }
    found.push((equals..equals + 1, "operator"));
    value(line, equals + 1, &mut found);
    found
}

/// Une valeur. Un `#` n'y commence un commentaire qu'au début ou après un espace : `abc#def` est
/// une valeur.
fn value(line: &str, start: usize, found: &mut Vec<Token>) {
    let mut at = start;
    let mut spaced = true;
    while let Some(c) = line[at..].chars().next() {
        match c {
            '#' if spaced => {
                found.push((at..line.len(), "comment"));
                return;
            }
            c if c.is_whitespace() => {
                at += c.len_utf8();
                spaced = true;
                continue;
            }
            '"' => at = double_quoted(line, at, found),
            // Ni interpolation ni échappement entre apostrophes.
            '\'' => {
                let close = line[at + 1..].find('\'');
                let end = close.map_or(line.len(), |close| at + 1 + close + 1);
                found.push((at..end, "string"));
                at = end;
            }
            '$' => {
                let end = variable(line, at);
                let name = if end == at + 1 { "string" } else { "variable" };
                found.push((at..end, name));
                at = end;
            }
            _ => {
                let stop = |c: char| c.is_whitespace() || matches!(c, '$' | '"' | '\'');
                let end = line[at..].find(stop).map_or(line.len(), |stop| at + stop);
                found.push((at..end, word(&line[at..end])));
                at = end;
            }
        }
        spaced = false;
    }
}

fn double_quoted(line: &str, start: usize, found: &mut Vec<Token>) -> usize {
    let mut plain = start;
    let mut at = start + 1;
    let mut push = |range: Range<usize>, name| {
        if !range.is_empty() {
            found.push((range, name));
        }
    };
    while let Some(c) = line[at..].chars().next() {
        let (end, name) = match c {
            '"' => {
                push(plain..at + 1, "string");
                return at + 1;
            }
            '\\' => {
                let escaped = line[at + 1..].chars().next().map_or(0, char::len_utf8);
                (at + 1 + escaped, "string.escape")
            }
            '$' if variable(line, at) > at + 1 => (variable(line, at), "variable"),
            c => {
                at += c.len_utf8();
                continue;
            }
        };
        push(plain..at, "string");
        push(at..end, name);
        (at, plain) = (end, end);
    }
    push(plain..line.len(), "string");
    line.len()
}

/// Fin de la variable qui commence au `$` de `at` : `$NOM` ou `${…}`. `at + 1` : ce n'en est pas
/// une.
fn variable(line: &str, at: usize) -> usize {
    let rest = &line[at + 1..];
    if rest.starts_with('{') {
        return rest.find('}').map_or(line.len(), |close| at + close + 2);
    }
    if rest.starts_with(|c: char| c.is_ascii_digit()) {
        return at + 1;
    }
    let name = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    at + 1 + name.unwrap_or(rest.len())
}

fn word(word: &str) -> &'static str {
    let scheme = word.split_once("://").map(|(scheme, _)| scheme);
    if scheme.is_some_and(|s| s.starts_with(|c: char| c.is_ascii_alphabetic())) {
        return "link_uri";
    }
    match word.to_ascii_lowercase().as_str() {
        "true" | "false" | "yes" | "no" | "on" | "off" => "boolean",
        word if word.ends_with(|c: char| c.is_ascii_digit()) && word.parse::<f64>().is_ok() => {
            "number"
        }
        _ => "string",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Known;

    impl HighlightStyleResolver for Known {
        fn style(&self, _: &str) -> Option<HighlightStyle> {
            Some(HighlightStyle {
                fade_out: Some(0.5),
                ..Default::default()
            })
        }
    }

    /// `texte|couleur` de chaque morceau.
    fn read(line: &str, ini: bool) -> Vec<String> {
        let mut end = 0;
        tokens(line, ini)
            .into_iter()
            .map(|(range, name)| {
                assert!(range.start >= end, "{line}");
                end = range.end;
                format!("{}|{name}", &line[range])
            })
            .collect()
    }

    #[test]
    fn environment_files() {
        assert_eq!(read("  # é", false), ["# é|comment"]);
        assert_eq!(
            read("export APP_URL=https://a.fr/$X # fin", false),
            [
                "export|keyword",
                "APP_URL|property",
                "=|operator",
                "https://a.fr/|link_uri",
                "$X|variable",
                "# fin|comment"
            ]
        );
        assert_eq!(
            read(r#"A = "é\n${B:-x}$" "#, false),
            [
                "A|property",
                "=|operator",
                "\"é|string",
                "\\n|string.escape",
                "${B:-x}|variable",
                "$\"|string"
            ]
        );
        assert_eq!(read("A='$B", false)[2], "'$B|string");
        assert_eq!(read("A=abc#def", false)[2], "abc#def|string");
        assert_eq!(read("A=TRUE", false)[2], "TRUE|boolean");
        assert_eq!(read("A=-1.5", false)[2], "-1.5|number");
        assert_eq!(read("A=1.2.3", false)[2], "1.2.3|string");
        // Lignes incomplètes.
        for line in ["", "=", "A", "export", "A=${", "A=\"\\", "A=$", "A='"] {
            read(line, false);
        }
    }

    #[test]
    fn sections_and_keys() {
        assert_eq!(read("[node name=\"A\"]", true), ["[node name=\"A\"]|type"]);
        assert_eq!(read("; note", true), ["; note|comment"]);
        assert_eq!(read("config/name=\"Jeu\"", true)[0], "config/name|property");
    }

    #[test]
    fn styles_cover_the_whole_range() {
        let text = "A=1\n\n# é\nB";
        let highlighter = LineHighlighter {
            ini: false,
            text: Rope::from(text),
        };
        for range in [0..text.len(), 1..6, 4..4, 5..text.len()] {
            let mut end = range.start;
            for (part, _) in highlighter.styles(&range, &Known) {
                assert_eq!(part.start, end);
                end = part.end;
            }
            assert_eq!(end, range.end);
        }
    }
}

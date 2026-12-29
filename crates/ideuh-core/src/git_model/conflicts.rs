//! Blocs de conflit d'un fichier en cours de fusion (marqueurs `<<<<<<<`, `|||||||` en diff3,
//! `=======`, `>>>>>>>`) et leur résolution : version actuelle, entrante, ou les deux.

use std::ops::Range;

/// Lignes (numérotées à partir de 1) des marqueurs d'un bloc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictBlock {
    pub start: usize,
    /// Marqueur de la version commune (style diff3), s'il y en a un.
    pub base: Option<usize>,
    pub mid: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Ours,
    Theirs,
    Both,
}

impl Choice {
    pub const ALL: [Self; 3] = [Self::Ours, Self::Theirs, Self::Both];

    /// Clé de traduction de l'action proposée au-dessus d'un bloc.
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Ours => "conflicts.accept.ours",
            Self::Theirs => "conflicts.accept.theirs",
            Self::Both => "conflicts.accept.both",
        }
    }
}

/// Rôle d'un groupe de lignes d'un bloc, pour sa coloration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    OursMarker,
    Ours,
    BaseMarker,
    Base,
    Separator,
    Theirs,
    TheirsMarker,
}

/// Lignes `lines` (numérotées à partir de 1, fin exclue) de même rôle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub kind: RegionKind,
    pub lines: Range<usize>,
}

impl ConflictBlock {
    /// Lignes de la version actuelle.
    fn ours(&self) -> Range<usize> {
        self.start + 1..self.base.unwrap_or(self.mid)
    }

    /// Lignes de la version entrante.
    fn theirs(&self) -> Range<usize> {
        self.mid + 1..self.end
    }

    /// Découpage du bloc pour la coloration ; un côté vide n'a pas de région.
    pub fn regions(&self) -> Vec<Region> {
        let marker = |kind, line| Region {
            kind,
            lines: line..line + 1,
        };
        let mut out = vec![
            marker(RegionKind::OursMarker, self.start),
            Region {
                kind: RegionKind::Ours,
                lines: self.ours(),
            },
        ];
        if let Some(base) = self.base {
            out.push(marker(RegionKind::BaseMarker, base));
            out.push(Region {
                kind: RegionKind::Base,
                lines: base + 1..self.mid,
            });
        }
        out.push(marker(RegionKind::Separator, self.mid));
        out.push(Region {
            kind: RegionKind::Theirs,
            lines: self.theirs(),
        });
        out.push(marker(RegionKind::TheirsMarker, self.end));
        out.retain(|region| !region.lines.is_empty());
        out
    }
}

/// Remplacement des octets `range` du texte par `text` : une seule modification, à annuler d'un
/// coup dans l'éditeur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub text: String,
}

fn is_marker(line: &str, marker: &str) -> bool {
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// Blocs de conflit complets du texte (un bloc mal formé est ignoré). Le fichier peut être marqué
/// résolu quand il n'en reste aucun.
pub fn parse_conflicts(text: &str) -> Vec<ConflictBlock> {
    struct Open {
        start: usize,
        base: Option<usize>,
        mid: Option<usize>,
    }
    let mut blocks = Vec::new();
    let mut open: Option<Open> = None;
    for (i, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let n = i + 1;
        if is_marker(line, "<<<<<<<") {
            open = Some(Open {
                start: n,
                base: None,
                mid: None,
            });
            continue;
        }
        let Some(block) = &mut open else { continue };
        match block.mid {
            None if is_marker(line, "|||||||") => block.base = Some(n),
            None if line == "=======" => block.mid = Some(n),
            Some(mid) if is_marker(line, ">>>>>>>") => {
                blocks.push(ConflictBlock {
                    start: block.start,
                    base: block.base,
                    mid,
                    end: n,
                });
                open = None;
            }
            _ => {}
        }
    }
    blocks
}

/// Modification qui remplace le bloc `index` (marqueurs compris) par la version choisie ; `None`
/// si ce bloc n'existe plus. Les fins de ligne gardées sont celles du fichier.
pub fn resolution(text: &str, index: usize, choice: Choice) -> Option<TextEdit> {
    let block = *parse_conflicts(text).get(index)?;
    let mut end = 0;
    let lines: Vec<Range<usize>> = text
        .split_inclusive('\n')
        .map(|line| {
            let start = end;
            end += line.len();
            start..end
        })
        .collect();
    // Octets d'une suite de lignes numérotées à partir de 1.
    let kept = |numbers: Range<usize>| match numbers.is_empty() {
        true => "",
        false => &text[lines[numbers.start - 1].start..lines[numbers.end - 2].end],
    };
    let mut replacement = match choice {
        Choice::Ours => kept(block.ours()).to_string(),
        Choice::Theirs => kept(block.theirs()).to_string(),
        Choice::Both => [kept(block.ours()), kept(block.theirs())].concat(),
    };
    let range = lines[block.start - 1].start..lines[block.end - 1].end;
    // Bloc en toute fin de fichier, sans saut de ligne final : on n'en ajoute pas.
    if !text[range.clone()].ends_with('\n') && replacement.ends_with('\n') {
        replacement.pop();
        if replacement.ends_with('\r') {
            replacement.pop();
        }
    }
    Some(TextEdit {
        range,
        text: replacement,
    })
}

/// Texte entier avec le bloc `index` résolu (inchangé si ce bloc n'existe pas).
pub fn resolve_in(text: &str, index: usize, choice: Choice) -> String {
    let mut out = text.to_string();
    if let Some(edit) = resolution(text, index, choice) {
        out.replace_range(edit.range, &edit.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "avant\n<<<<<<< HEAD\nnous\n=======\neux\neux 2\n>>>>>>> feature\nmilieu\n<<<<<<< HEAD\na\n\
                        ||||||| base\ncommun\n=======\nb\n>>>>>>> feature\naprès";

    #[test]
    fn finds_the_blocks_diff3_included() {
        let block = |start, base, mid, end| ConflictBlock { start, base, mid, end };
        assert_eq!(
            parse_conflicts(TEXT),
            [block(2, None, 4, 7), block(9, Some(11), 13, 15)]
        );
        assert_eq!(parse_conflicts("<<<<<<< x\na\nfin"), []);
        // Un marqueur collé à du texte n'en est pas un ; un bloc rouvert repart du dernier début.
        assert_eq!(parse_conflicts("<<<<<<<x\n=======\n>>>>>>> y"), []);
        assert_eq!(
            parse_conflicts("<<<<<<< x\n<<<<<<< x\n=======\n>>>>>>>"),
            [block(2, None, 3, 4)]
        );
    }

    #[test]
    fn resolves_one_block_at_a_time() {
        let theirs = resolve_in(TEXT, 0, Choice::Theirs);
        assert!(theirs.starts_with("avant\neux\neux 2\nmilieu\n"), "{theirs}");
        let both = resolve_in(TEXT, 1, Choice::Both);
        assert!(both.ends_with("\nmilieu\na\nb\naprès"), "{both}");
        let ours = resolve_in(&resolve_in(TEXT, 1, Choice::Ours), 0, Choice::Ours);
        assert_eq!(ours, "avant\nnous\nmilieu\na\naprès");
        assert_eq!(resolve_in(TEXT, 2, Choice::Ours), TEXT);
        let crlf = "a\r\n<<<<<<< x\r\nn\r\n=======\r\ne\r\n>>>>>>> y\r\nb";
        assert_eq!(resolve_in(crlf, 0, Choice::Ours), "a\r\nn\r\nb");
    }

    #[test]
    fn an_empty_side_or_a_block_at_the_end_of_the_file() {
        let empty = "a\n<<<<<<< x\n=======\ne\n>>>>>>> y\nb\n";
        assert_eq!(resolve_in(empty, 0, Choice::Ours), "a\nb\n");
        assert_eq!(resolve_in(empty, 0, Choice::Both), "a\ne\nb\n");
        let last = "<<<<<<< x\r\nn\r\n=======\r\ne\r\n>>>>>>> y";
        assert_eq!(resolve_in(last, 0, Choice::Theirs), "e");
        assert_eq!(resolve_in(&format!("{last}\r\n"), 0, Choice::Theirs), "e\r\n");
    }

    #[test]
    fn regions_cover_the_block_without_empty_sides() {
        use RegionKind::*;
        let kinds = |text: &str| -> Vec<_> {
            let regions = parse_conflicts(text)[0].regions();
            regions.into_iter().map(|r| (r.kind, r.lines)).collect()
        };
        assert_eq!(
            kinds("<<<<<<<\na\n|||||||\nc\n=======\nb\nb\n>>>>>>>"),
            [
                (OursMarker, 1..2),
                (Ours, 2..3),
                (BaseMarker, 3..4),
                (Base, 4..5),
                (Separator, 5..6),
                (Theirs, 6..8),
                (TheirsMarker, 8..9)
            ]
        );
        assert_eq!(
            kinds("<<<<<<<\n=======\n>>>>>>>"),
            [(OursMarker, 1..2), (Separator, 2..3), (TheirsMarker, 3..4)]
        );
    }
}

//! Découpage d'un texte Markdown en blocs de premier niveau. Chacun connaît sa ligne dans la
//! source (défilement synchronisé) et se dessine seul : seuls ceux à l'écran le sont.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use gpui::SharedString;
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

/// Une liste plus longue est coupée : dessinée d'un seul tenant, elle ralentirait chaque image.
const LIST_ITEMS: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// Niveau (1 à 6) et ancre (`#mon-titre`).
    Heading(u8, String),
    Paragraph,
    /// Langage annoncé, vide sans annonce.
    Code(String),
    List,
    Table,
    Quote,
    Rule,
    /// HTML brut : montré comme du texte.
    Html,
    /// En-tête YAML, montré comme du code.
    Metadata,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub kind: Kind,
    /// Première ligne dans la source, à partir de 0.
    pub line: usize,
    /// Markdown à dessiner, avec les définitions des liens par référence qu'il emploie.
    pub source: SharedString,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// Nombre de lignes de la source.
    pub lines: usize,
}

/// Bloc en cours de lecture.
struct Open {
    kind: Kind,
    range: Range<usize>,
    /// Texte d'un titre.
    title: String,
    /// Références employées.
    refs: BTreeSet<String>,
    /// Débuts des éléments d'une liste, et son premier numéro.
    items: Vec<usize>,
    first: Option<u64>,
}

fn kind_of(tag: &Tag) -> Kind {
    match tag {
        Tag::Heading { level, .. } => Kind::Heading(*level as u8, String::new()),
        Tag::CodeBlock(CodeBlockKind::Fenced(info)) => {
            Kind::Code(info.split_whitespace().next().unwrap_or("").to_string())
        }
        Tag::CodeBlock(CodeBlockKind::Indented) => Kind::Code(String::new()),
        Tag::List(_) => Kind::List,
        Tag::Table(_) => Kind::Table,
        Tag::BlockQuote(_) => Kind::Quote,
        Tag::HtmlBlock => Kind::Html,
        Tag::MetadataBlock(_) => Kind::Metadata,
        _ => Kind::Paragraph,
    }
}

/// Blocs d'un texte. À appeler hors du fil principal pour un fichier.
pub fn parse(text: &str) -> Document {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut events = Parser::new_ext(text, options).into_offset_iter();
    let mut found: Vec<Open> = Vec::new();
    let mut depth = 0usize;
    for (event, range) in events.by_ref() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    found.push(Open {
                        kind: kind_of(&tag),
                        range: range.clone(),
                        title: String::new(),
                        refs: BTreeSet::new(),
                        items: Vec::new(),
                        first: match tag {
                            Tag::List(first) => first,
                            _ => None,
                        },
                    });
                }
                depth += 1;
                let Some(open) = found.last_mut() else {
                    continue;
                };
                match tag {
                    Tag::Item if depth == 2 => open.items.push(range.start),
                    Tag::Link { link_type, id, .. } | Tag::Image { link_type, id, .. }
                        if matches!(
                            link_type,
                            LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut
                        ) =>
                    {
                        open.refs.insert(id.to_string());
                    }
                    _ => {}
                }
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if let (TagEnd::Heading(_), 0, Some(open)) = (end, depth, found.last_mut()) {
                    open.kind = match open.kind {
                        Kind::Heading(level, _) => Kind::Heading(level, slug(&open.title)),
                        _ => continue,
                    };
                }
            }
            Event::Rule if depth == 0 => found.push(Open {
                kind: Kind::Rule,
                range,
                title: String::new(),
                refs: BTreeSet::new(),
                items: Vec::new(),
                first: None,
            }),
            Event::Text(part) | Event::Code(part) => {
                if let Some(open) = found.last_mut()
                    && matches!(open.kind, Kind::Heading(..))
                {
                    open.title.push_str(&part);
                }
            }
            _ => {}
        }
    }
    let definitions = events.reference_definitions();
    let definition = |id: &String| {
        let span = definitions.get(id)?.span.clone();
        Some(text.get(span)?.trim().to_string())
    };

    let mut blocks = Vec::new();
    let mut anchors: HashMap<String, usize> = HashMap::new();
    let (mut line, mut counted) = (0, 0);
    for mut open in found {
        if let Kind::Heading(_, anchor) = &mut open.kind {
            // Titres de même nom : `titre`, `titre-1`, `titre-2`.
            let seen = anchors.entry(anchor.clone()).or_default();
            *seen += 1;
            if *seen > 1 {
                *anchor = format!("{anchor}-{}", *seen - 1);
            }
        }
        // Un commentaire ne s'affiche pas.
        let raw = text[open.range.clone()].trim();
        if open.kind == Kind::Html && raw.starts_with("<!--") && raw.ends_with("-->") {
            continue;
        }
        let refs: Vec<String> = open.refs.iter().filter_map(definition).collect();
        for (range, number) in pieces(text, &open) {
            line += text[counted..range.start].matches('\n').count();
            counted = range.start;
            let raw = text[range].trim_end();
            let mut source = match (&open.kind, number) {
                (Kind::Metadata, _) => as_code(raw),
                (_, Some(number)) => renumber(raw, number),
                _ => raw.to_string(),
            };
            if !refs.is_empty() {
                source = format!("{source}\n\n{}", refs.join("\n"));
            }
            blocks.push(Block {
                kind: open.kind.clone(),
                line,
                source: source.into(),
            });
        }
    }
    Document {
        blocks,
        lines: text.matches('\n').count() + 1,
    }
}

/// Un bloc, ou les morceaux d'une longue liste avec le numéro de leur premier élément. Chacun
/// commence au début de sa ligne : son retrait compte.
fn pieces(text: &str, open: &Open) -> Vec<(Range<usize>, Option<u64>)> {
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |end| end + 1);
    let start = line_start(open.range.start);
    if open.items.len() <= LIST_ITEMS {
        return vec![(start..open.range.end, None)];
    }
    let starts: Vec<usize> = open.items.iter().step_by(LIST_ITEMS).copied().collect();
    let piece = |(index, at): (usize, &usize)| {
        let end = starts.get(index + 1).map(|next| line_start(*next));
        let number = open.first.map(|first| first + (index * LIST_ITEMS) as u64);
        (line_start(*at)..end.unwrap_or(open.range.end), number)
    };
    starts.iter().enumerate().map(piece).collect()
}

/// Remplace le numéro du premier élément : `1.` partout est permis dans la source.
fn renumber(list: &str, number: u64) -> String {
    let digits = list.trim_start();
    let indent = &list[..list.len() - digits.len()];
    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{indent}{number}{rest}")
}

/// En-tête YAML, sans ses délimiteurs, en bloc de code.
fn as_code(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let inner = lines.get(1..lines.len().saturating_sub(1)).unwrap_or(&[]);
    format!("````yaml\n{}\n````", inner.join("\n"))
}

/// Ancre d'un titre, comme GitHub : minuscules, tirets à la place des espaces, sans ponctuation.
fn slug(title: &str) -> String {
    let kept = |c: &char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
    let title = title.trim().to_lowercase();
    title
        .chars()
        .filter(kept)
        .collect::<String>()
        .replace(' ', "-")
}

impl Document {
    /// Bloc d'une ligne (à partir de 0) et part déjà passée de ce bloc, de 0 à 1.
    pub fn at_line(&self, line: f32) -> Option<(usize, f32)> {
        let after = self.blocks.partition_point(|b| b.line as f32 <= line);
        let index = after.saturating_sub(1);
        let range = self.rows(index)?;
        let height = (range.end - range.start).max(1) as f32;
        Some((index, ((line - range.start as f32) / height).clamp(0., 1.)))
    }

    /// Ligne (fractionnaire, à partir de 0) d'un point d'un bloc ; inverse de [`Self::at_line`].
    pub fn line_at(&self, index: usize, part: f32) -> Option<f32> {
        let range = self.rows(index)?;
        Some(range.start as f32 + part.clamp(0., 1.) * (range.end - range.start) as f32)
    }

    /// Lignes d'un bloc, avec celles qui le séparent du suivant.
    fn rows(&self, index: usize) -> Option<Range<usize>> {
        let start = self.blocks.get(index)?.line;
        let next = self.blocks.get(index + 1);
        Some(start..next.map_or(self.lines, |next| next.line).max(start))
    }

    pub fn anchor(&self, wanted: &str) -> Option<usize> {
        self.blocks
            .iter()
            .position(|b| matches!(&b.kind, Kind::Heading(_, anchor) if anchor == wanted))
    }

    /// Blocs qui diffèrent d'un autre document : leur place dans l'ancien, puis dans celui-ci.
    pub fn changed_from(&self, old: &Self) -> (Range<usize>, Range<usize>) {
        let same = |(a, b): &(&Block, &Block)| a.source == b.source && a.kind == b.kind;
        let (before, now) = (&old.blocks, &self.blocks);
        let head = before.iter().zip(now).take_while(same).count();
        let tail = before[head..].iter().rev().zip(now[head..].iter().rev());
        let tail = tail.take_while(same).count();
        (head..before.len() - tail, head..now.len() - tail)
    }
}

/// Garde les retours à la ligne d'un message : Markdown les fondrait en un paragraphe. Les blocs
/// de code ne changent pas.
pub fn hard_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut fence: Option<char> = None;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let start = line.trim_start();
        let mark = ['`', '~']
            .into_iter()
            .find(|c| start.starts_with(&c.to_string().repeat(3)));
        let delimiter = mark.is_some() && (fence.is_none() || fence == mark);
        if delimiter {
            fence = if fence.is_some() { None } else { mark };
        }
        out.push_str(line);
        let followed = lines.peek().is_some_and(|next| !next.trim().is_empty());
        if fence.is_none() && !delimiter && followed && !start.is_empty() {
            out.push_str("  ");
        }
        if lines.peek().is_some() {
            out.push('\n');
        }
    }
    out
}

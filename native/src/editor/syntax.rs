//! Coloration, plis et contexte (chaîne, commentaire) tirés de l'arbre syntaxique.
//!
//! gpui-component sait colorier un texte, mais il cherche les plis par une fonction récursive : un
//! appel par niveau de l'arbre, sur le fil principal à chaque frappe. Une instruction incomplète
//! suffit à tree-sitter pour imbriquer tout le reste du fichier, et la pile déborde. Ici les
//! parcours sont des boucles sur un curseur : leur pile ne dépend pas du fichier.

use std::cell::{Cell, RefCell};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, HighlightStyle, SharedString, Task, Window};
use gpui_component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use gpui_component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope, RopeExt as _, SyntaxContext,
};
use tree_sitter::{Node, Point, Tree, TreeCursor};

use super::lines;

/// Temps laissé à la première analyse sur le fil principal : finie à temps, le fichier est colorié
/// dès sa première image.
const FIRST_BUDGET: Duration = Duration::from_millis(16);
/// Temps laissé à l'analyse d'une frappe.
const EDIT_BUDGET: Duration = Duration::from_millis(2);
/// Au-delà, l'analyse se fait toujours en arrière-plan.
const MAX_BUDGETED_BYTES: usize = 256 * 1024;
/// Pause dans la frappe avant une analyse en arrière-plan.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Au-delà de ce nombre d'éditions faites ensemble, une seule les couvre toutes.
const MAX_EDITS: usize = 32;

/// Coloration de tous les langages de l'éditeur. À poser à la création de l'`EditorState` : sinon
/// gpui-component installe la sienne.
pub fn factory() -> InputHighlighterFactory {
    let by_line = lines::factory();
    Rc::new(move |language| {
        by_line(language).or_else(|| {
            let known = LanguageRegistry::singleton().language(language)?;
            let highlighter = known
                .has_grammar()
                .then(|| TreeHighlighter::new(language))?;
            Some(Box::new(highlighter) as Box<dyn InputHighlighter>)
        })
    })
}

/// Ce que l'analyse en arrière-plan partage avec le fil principal.
struct Shared {
    inner: RefCell<SyntaxHighlighter>,
    /// Une analyse est allée au bout : avant, l'arbre est vide.
    parsed: Cell<bool>,
    /// Le texte a changé depuis la dernière analyse complète.
    behind: Cell<bool>,
    /// Change à chaque modification du texte : le résultat d'une analyse dépassée est ignoré.
    version: Cell<u64>,
    folding: Cell<bool>,
}

struct TreeHighlighter {
    shared: Rc<Shared>,
    /// Une seule à la fois : dépassée, elle recommence sur le nouveau texte.
    parsing: Option<Task<()>>,
    /// Le texte a déjà été donné une fois.
    attempted: bool,
}

impl TreeHighlighter {
    fn new(language: &str) -> Self {
        Self {
            shared: Rc::new(Shared {
                inner: RefCell::new(SyntaxHighlighter::new(language)),
                parsed: Cell::new(false),
                behind: Cell::new(false),
                version: Cell::new(0),
                folding: Cell::new(false),
            }),
            parsing: None,
            attempted: false,
        }
    }

    /// Reporte des éditions, chacune avec le texte qui la suit, et refait l'analyse si elle tient
    /// dans le temps laissé. `false` : elle reste à faire.
    fn apply(&mut self, edits: &[(Option<InputEdit>, Rope)]) -> bool {
        let Some(((last, text), before)) = edits.split_last() else {
            return true;
        };
        let mut inner = self.shared.inner.borrow_mut();
        for (edit, text) in before {
            inner.edit_tree(edit.map(tree_edit), text);
        }
        let first = !std::mem::replace(&mut self.attempted, true);
        if text.len() > MAX_BUDGETED_BYTES {
            inner.edit_tree(last.map(tree_edit), text);
            return false;
        }
        let budget = if first { FIRST_BUDGET } else { EDIT_BUDGET };
        inner.update(last.map(tree_edit), text, Some(budget))
    }

    fn settle(&mut self, done: bool, window: &mut Window, cx: &mut Context<EditorState>) {
        let shared = &self.shared;
        shared.version.set(shared.version.get() + 1);
        if done {
            shared.parsed.set(true);
            shared.behind.set(false);
            self.parsing = None;
        } else if !shared.behind.replace(true) {
            self.parsing = Some(parse(shared.clone(), window, cx));
        }
    }
}

/// Analyse le texte en arrière-plan, jusqu'à ce que le résultat soit celui du texte courant.
fn parse(shared: Rc<Shared>, window: &mut Window, cx: &mut Context<EditorState>) -> Task<()> {
    cx.spawn_in(window, async move |state, cx| {
        loop {
            // Un texte jamais analysé n'attend pas.
            if shared.parsed.get() {
                cx.background_executor().timer(DEBOUNCE).await;
            }
            let version = shared.version.get();
            let folding = shared.folding.get();
            let (language, text) = {
                let inner = shared.inner.borrow();
                (inner.language().clone(), inner.text().clone())
            };
            let (parsed, folds) = cx
                .background_executor()
                .spawn(async move { analyze(&language, &text, folding) })
                .await;
            if shared.version.get() != version {
                continue;
            }
            let old = shared.inner.replace(parsed);
            shared.parsed.set(true);
            shared.behind.set(false);
            // Libérer un grand arbre prend du temps.
            cx.background_executor()
                .spawn(async move { drop(old) })
                .detach();
            // Même sans plis : l'éditeur redemande alors les contextes et se redessine.
            let _ = state.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(folds, cx);
            });
            return;
        }
    })
}

fn analyze(language: &str, text: &Rope, folding: bool) -> (SyntaxHighlighter, Vec<FoldRange>) {
    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, text, None);
    let tree = highlighter.tree().filter(|_| folding);
    let folds = tree.map_or_else(Vec::new, |tree| folds(tree, text, 0..=usize::MAX));
    (highlighter, folds)
}

impl InputHighlighter for TreeHighlighter {
    fn language(&self) -> SharedString {
        self.shared.inner.borrow().language().clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.shared.folding.set(folding);
        // Rien de nouveau : l'analyse en cours suffit.
        if self.shared.behind.get() && self.shared.inner.borrow().text() == text {
            return;
        }
        let done = self.apply(&[(edit, text.clone())]);
        self.settle(done, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else {
            return;
        };
        self.shared.folding.set(folding);
        if edits.len() > MAX_EDITS {
            // Chaque édition peut visiter le reste de l'arbre : une seule couvre les autres. Dans
            // cette plage, l'arbre ne dit plus rien des plis ni des chaînes.
            let edit = covering(self.shared.inner.borrow().text(), text, edits);
            let edit = Some(tree_edit(edit));
            self.shared.inner.borrow_mut().edit_tree(edit, text);
            self.attempted = true;
            self.shared.parsed.set(false);
            self.settle(false, window, cx);
            return;
        }
        let edits: Vec<_> = edits
            .iter()
            .map(|(edit, text)| (Some(*edit), text.clone()))
            .collect();
        let done = self.apply(&edits);
        self.settle(done, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.shared.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        self.folds(text, 0..=usize::MAX)
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        let row = |offset: usize| text.offset_to_point(offset.min(text.len())).row;
        self.folds(text, row(range.start)..=row(range.end))
    }

    fn syntax_contexts(&self, range: &Range<usize>) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
        if !self.shared.parsed.get() {
            return None;
        }
        Some(contexts(self.shared.inner.borrow().tree()?, range))
    }
}

impl TreeHighlighter {
    fn folds(&self, text: &Rope, rows: RangeInclusive<usize>) -> Vec<FoldRange> {
        if !self.shared.parsed.get() {
            return Vec::new();
        }
        let inner = self.shared.inner.borrow();
        inner
            .tree()
            .map_or_else(Vec::new, |tree| folds(tree, text, rows))
    }
}

/// Une édition qui couvre toutes les autres. Chacune se rapporte à un texte différent : un octet du
/// début ou de la fin n'a pas bougé s'il est resté hors de toutes.
fn covering(old: &Rope, new: &Rope, edits: &[(InputEdit, Rope)]) -> InputEdit {
    let mut start = old.len().min(new.len());
    let mut suffix = start;
    for (edit, after) in edits {
        start = start.min(edit.start_byte);
        suffix = suffix.min(after.len() - edit.new_end_byte);
    }
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: old.offset_to_point(start),
        old_end_position: old.offset_to_point(old_end),
        new_end_position: new.offset_to_point(new_end),
    }
}

fn tree_edit(edit: InputEdit) -> tree_sitter::InputEdit {
    let point = |at: gpui_component::input::Point| Point::new(at.row, at.column);
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: point(edit.start_position),
        old_end_position: point(edit.old_end_position),
        new_end_position: point(edit.new_end_position),
    }
}

// ---------------------------------------------------------------------------
// Plis
// ---------------------------------------------------------------------------

/// Plis des nœuds qui touchent les lignes `rows`, un par ligne de départ. Le pli d'un nœud peut
/// finir sur la ligne qui le suit : elle compte comme une des siennes.
fn folds(tree: &Tree, text: &Rope, rows: RangeInclusive<usize>) -> Vec<FoldRange> {
    let mut found: Vec<FoldRange> = Vec::new();
    let mut rows_read = Rows { text, last: None };
    let mut cursor = tree.walk();
    // Le fichier entier ne se plie pas.
    if !first_child_at_row(&mut cursor, *rows.start()) {
        return found;
    }
    loop {
        let node = cursor.node();
        let (start, end) = (node.start_position().row, node.end_position().row);
        let past = start > *rows.end();
        // Un nœud sur une seule ligne n'a pas d'enfant qui en couvre deux.
        if !past && node.is_named() && end > start && end + 1 >= *rows.start() {
            // Les nœuds viennent dans l'ordre : le plus grand d'une ligne est le premier.
            if found.last().is_none_or(|last| last.start_line != start) {
                found.extend(fold(node, &mut rows_read));
            }
            if first_child_at_row(&mut cursor, *rows.start()) {
                continue;
            }
        }
        // Les frères d'un nœud placé après les lignes voulues le sont aussi.
        let mut sibling = !past && cursor.goto_next_sibling();
        while !sibling {
            if !cursor.goto_parent() {
                return found;
            }
            sibling = cursor.goto_next_sibling();
        }
    }
}

/// Va au premier enfant qui peut toucher la ligne `row` : un nœud peut en avoir des milliers. La
/// recherche saute un nœud qui finit à l'endroit donné, et un nœud qui finit au début de la ligne
/// d'avant compte encore : deux lignes plus haut.
fn first_child_at_row(cursor: &mut TreeCursor, row: usize) -> bool {
    let row = row.saturating_sub(2);
    let start = cursor.node().start_position().row;
    // Elle ne trouve rien non plus dans les lignes vides qui finissent un nœud caché : on la reprend
    // alors de plus en plus haut.
    let mut back = 0;
    while row.saturating_sub(back) > start {
        let point = Point::new(row - back, 0);
        if cursor.goto_first_child_for_point(point).is_some() {
            return true;
        }
        back = back * 2 + 1;
    }
    cursor.goto_first_child()
}

/// Lignes du texte ; la dernière lue est gardée, des milliers de nœuds imbriqués finissant souvent
/// sur la même.
struct Rows<'a> {
    text: &'a Rope,
    last: Option<(usize, String)>,
}

impl Rows<'_> {
    fn get(&mut self, row: usize) -> &str {
        if self.last.as_ref().is_none_or(|(known, _)| *known != row) {
            self.last = Some((row, self.text.slice_line(row).to_string()));
        }
        self.last.as_ref().map_or("", |(_, line)| line)
    }
}

/// Pli d'un nœud de plusieurs lignes. Sa dernière ligne se cache avec lui, sauf si elle referme le
/// crochet ouvert par la première ou si du code suit le nœud. Un nœud qui finit en colonne 0 n'a
/// rien sur cette ligne : elle reste visible.
fn fold(node: Node, rows: &mut Rows) -> Option<FoldRange> {
    let (start, end) = (node.start_position().row, node.end_position());
    let shown = end.column == 0 || {
        // La première ligne ne sert que par son dernier caractère.
        let first = rows.text.slice_line(start).to_string();
        let last = rows.get(end.row);
        closes(&first, last) || code_follows(last.get(end.column..).unwrap_or_default())
    };
    match shown {
        true => (end.row - start >= 2).then(|| FoldRange::new(start, end.row)),
        false => Some(FoldRange::new(start, end.row + 1)),
    }
}

/// La première ligne finit par un crochet que la dernière referme en premier.
fn closes(first: &str, last: &str) -> bool {
    let close = match first.trim_end().chars().last() {
        Some('(') => ')',
        Some('[') => ']',
        Some('{') => '}',
        _ => return false,
    };
    last.trim_start().starts_with(close)
}

/// Du code après un nœud, et pas seulement des séparateurs ou un commentaire.
fn code_follows(rest: &str) -> bool {
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == ',');
    !rest.is_empty() && !["--", "//", "#"].iter().any(|mark| rest.starts_with(mark))
}

// ---------------------------------------------------------------------------
// Chaînes et commentaires
// ---------------------------------------------------------------------------

/// Chaînes et commentaires de `range`, dans l'ordre et sans recouvrement. Le code dans une chaîne
/// (interpolation) n'en fait pas partie.
fn contexts(tree: &Tree, range: &Range<usize>) -> Vec<(Range<usize>, SyntaxContext)> {
    let mut found: Vec<(Range<usize>, SyntaxContext)> = Vec::new();
    // Nœuds en cours qui changent le contexte : profondeur, fin et contexte.
    let mut enclosing: Vec<(usize, usize, SyntaxContext)> = Vec::new();
    // Le nom de chaque sorte de nœud n'est lu qu'une fois.
    let mut kinds = vec![None; tree.language().node_kind_count()];
    let mut cursor = tree.walk();
    let mut depth = 0;
    'nodes: loop {
        let node = cursor.node();
        // Ni avant la plage, ni vidé par une suppression.
        if node.end_byte() > range.start.max(node.start_byte()) {
            if node.is_named()
                && let Some(kind) = kinds.get_mut(usize::from(node.kind_id()))
                && let Some(context) = *kind.get_or_insert_with(|| context_of(node.kind()))
                && enclosing.last().is_none_or(|(.., outer)| *outer != context)
            {
                if let Some((last, _)) = found.last_mut() {
                    last.end = last.end.min(node.start_byte());
                }
                found.push((node.byte_range(), context));
                enclosing.push((depth, node.end_byte(), context));
            }
            if first_child_at_byte(&mut cursor, range.start) {
                if cursor.node().start_byte() < range.end {
                    depth += 1;
                    continue;
                }
                cursor.goto_parent();
            }
        }
        loop {
            let end = cursor.node().end_byte();
            if enclosing.pop_if(|(at, ..)| *at == depth).is_some()
                && let Some(&(_, outer_end, context)) = enclosing.last()
            {
                found.push((end..outer_end, context));
            }
            if end < range.end
                && cursor.goto_next_sibling()
                && cursor.node().start_byte() < range.end
            {
                continue 'nodes;
            }
            if !cursor.goto_parent() {
                break 'nodes;
            }
            depth -= 1;
        }
    }
    found.retain_mut(|(part, context)| {
        *part = part.start.max(range.start)..part.end.min(range.end);
        part.start < part.end && *context != SyntaxContext::Code
    });
    found
}

/// Comme [`first_child_at_row`], pour un octet.
fn first_child_at_byte(cursor: &mut TreeCursor, offset: usize) -> bool {
    let start = cursor.node().start_byte();
    let mut back = 0;
    while offset.saturating_sub(back) > start {
        if cursor.goto_first_child_for_byte(offset - back).is_some() {
            return true;
        }
        back = back * 2 + 1;
    }
    cursor.goto_first_child()
}

/// Contexte ouvert par une sorte de nœud ; `None` : celui du nœud qui le contient.
fn context_of(kind: &str) -> Option<SyntaxContext> {
    let kind = kind.to_lowercase();
    match kind.as_str() {
        "char_literal" | "character_literal" | "rune_literal" | "character" | "charlist"
        | "regex" | "quoted_argument" | "bracket_argument" => Some(SyntaxContext::String),
        "interpolated_expression"
        | "string_interpolation"
        | "bitstring"
        | "interpolation"
        | "template_substitution" => Some(SyntaxContext::Code),
        kind if kind.contains("comment") => Some(SyntaxContext::Comment),
        kind if kind.contains("string") => Some(SyntaxContext::String),
        _ => None,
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

    fn read(language: &str, source: &str) -> (SyntaxHighlighter, Rope) {
        let text = Rope::from(source);
        let mut highlighter = SyntaxHighlighter::new(language);
        highlighter.update(None, &text, None);
        (highlighter, text)
    }

    fn spans(language: &str, source: &str, rows: RangeInclusive<usize>) -> Vec<(usize, usize)> {
        let (highlighter, text) = read(language, source);
        let found = folds(highlighter.tree().unwrap(), &text, rows);
        found.iter().map(|f| (f.start_line, f.end_line)).collect()
    }

    /// Mêmes plis que ceux de gpui-component.
    #[test]
    fn folds_hide_what_their_first_line_opens() {
        let all = |language, source| spans(language, source, 0..=usize::MAX);
        assert_eq!(
            all("sql", "SELECT id\nFROM users\nWHERE id = 1;\n"),
            [(0, 3), (1, 3)]
        );
        assert_eq!(all("sql", "SELECT id\nFROM users;\n"), [(0, 2)]);
        assert_eq!(
            all("sql", "SELECT 1\nFROM t\nWHERE a = 1; SELECT 3\n"),
            [(0, 2)]
        );
        assert_eq!(all("rust", "fn main() {\n    let x = 1;\n}\n"), [(0, 2)]);
        assert_eq!(all("rust", "fn a() {}\n"), []);
        assert_eq!(
            all("json", "{\n  \"a\": [\n    1\n  ]\n}"),
            [(0, 4), (1, 3)]
        );
    }

    #[test]
    fn folds_around_an_edit_are_those_of_the_whole_file() {
        let mut source = String::new();
        for _ in 0..200 {
            source.push_str("fn f(\n    a: u8,\n) {\n    if a {\n        b();\n    }\n}\n\n\n");
        }
        let all = spans("rust", &source, 0..=usize::MAX);
        assert_eq!(all.len(), 600);
        for row in [0, 1, 4, 5, 6, 7, 8, 900, 1_796, 1_799, 1_800] {
            let found = spans("rust", &source, row..=row);
            // Ceux qui touchent la ligne y sont tous, et aucun n'est inventé.
            let touching = all
                .iter()
                .filter(|(start, end)| (*start..=*end).contains(&row));
            for fold in touching {
                assert!(found.contains(fold), "{row} : {fold:?}");
            }
            assert!(found.iter().all(|fold| all.contains(fold)), "{row}");
            assert!(found.len() < 10, "{row}");
        }
    }

    #[test]
    fn strings_and_comments_are_told_from_code() {
        let source = "const a = `é${b(\"c\")}d`; // e\n";
        let (highlighter, _) = read("typescript", source);
        let parts = |range: Range<usize>| {
            let found = contexts(highlighter.tree().unwrap(), &range).into_iter();
            found
                .map(|(part, context)| (source[part].to_string(), context))
                .collect::<Vec<_>>()
        };
        let text = |text: &str| (text.to_string(), SyntaxContext::String);
        assert_eq!(
            parts(0..source.len()),
            [
                text("`é"),
                text("\"c\""),
                text("d`"),
                ("// e".to_string(), SyntaxContext::Comment)
            ]
        );
        let c = source
            .find('c')
            .map(|_| source.find("c\"").unwrap())
            .unwrap();
        assert_eq!(parts(c..c + 1), [text("c")]);
        assert_eq!(parts(0..5), []);
    }

    /// Fichiers dont l'arbre a un niveau par ligne, juste sous le seuil des gros fichiers.
    fn deep() -> Vec<(&'static str, String)> {
        let lines = super::super::large::MAX_LINES - 1;
        let deep = [
            ("json", "[\n".repeat(lines)),
            ("json", "[\n".repeat(lines / 2) + &"]\n".repeat(lines / 2)),
            ("rust", format!("fn a() {{\n{}", "f(\n".repeat(lines - 1))),
            ("rust", "let x =\n".repeat(lines)),
            ("typescript", "a(() => {\n".repeat(lines)),
            ("javascript", "x = [\n".repeat(lines)),
        ];
        for (_, source) in &deep {
            assert!(!super::super::large::is_large(source));
        }
        deep.into()
    }

    fn depth(tree: &Tree) -> usize {
        let mut cursor = tree.walk();
        let (mut depth, mut deepest) = (0_usize, 0);
        loop {
            if cursor.goto_first_child() {
                depth += 1;
                deepest = deepest.max(depth);
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return deepest;
                }
                depth -= 1;
            }
        }
    }

    /// Rien de ce que l'éditeur demande au fil principal ne dépend de la profondeur de l'arbre :
    /// 2 Mio de pile suffisent, quatre fois moins que lui.
    #[test]
    fn the_deepest_tree_fits_in_a_small_stack() {
        let run = || {
            let mut deepest = 0;
            for (language, source) in deep() {
                let (mut highlighter, text) = read(language, &source);
                let tree = highlighter.tree().unwrap().clone();
                deepest = deepest.max(depth(&tree));
                let everything = folds(&tree, &text, 0..=usize::MAX);
                assert!(
                    everything
                        .windows(2)
                        .all(|w| w[0].start_line < w[1].start_line)
                );
                let middle = everything.len() / 2;
                folds(&tree, &text, middle..=middle + 1);
                contexts(&tree, &(0..text.len()));
                highlighter.styles(&(0..4_000), &Known);
                highlighter.styles(&(text.len() - 4_000..text.len()), &Known);
                // Une frappe au début : tout l'arbre se décale.
                let point = |offset| Rope::from("(").offset_to_point(offset);
                let edit = InputEdit {
                    start_byte: 0,
                    old_end_byte: 0,
                    new_end_byte: 1,
                    start_position: point(0),
                    old_end_position: point(0),
                    new_end_position: point(1),
                };
                let text = Rope::from(format!("({source}"));
                highlighter.update(Some(tree_edit(edit)), &text, Some(EDIT_BUDGET));
                highlighter.update(None, &text, None);
                folds(highlighter.tree().unwrap(), &text, 0..=0);
            }
            assert!(deepest > 9_000, "{deepest}");
        };
        let small = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
        small.spawn(run).unwrap().join().unwrap();
    }
}

//! Mode « gros fichier » : au-delà d'un seuil, ni analyse syntaxique ni plis de code.
//!
//! Analyser un texte de plusieurs mégaoctets occupe un processeur pendant des secondes, à refaire
//! après chaque frappe, et l'arbre obtenu pèse bien plus que le texte. Monaco s'arrêtait de même dans
//! la version Tauri (avec des seuils plus larges, 20 Mo et 300 000 lignes). Le seuil ne protège pas
//! la pile : les parcours de l'arbre n'en dépendent pas ([`super::syntax`]).

use gpui::{Context, Window};
use gpui_component::input::{EditorState, Rope, RopeExt as _};

use super::lines;

/// Au-delà de ce poids, le fichier est « gros ».
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Au-delà de ce nombre de lignes aussi.
pub(super) const MAX_LINES: usize = 20_000;
/// Langage sans analyse.
pub(super) const PLAIN: &str = "plaintext";

fn too_large(bytes: usize, lines: usize) -> bool {
    bytes > MAX_BYTES || lines > MAX_LINES
}

/// Vrai si ce texte s'ouvre sans analyse.
pub fn is_large(text: &str) -> bool {
    // Les octets d'abord : inutile de compter les lignes d'un texte déjà trop lourd.
    text.len() > MAX_BYTES || too_large(text.len(), text.split('\n').count())
}

/// Même question pour le texte d'un éditeur, sans le parcourir.
pub fn is_large_rope(text: &Rope) -> bool {
    too_large(text.len(), text.lines_len())
}

/// Règle l'éditeur pour le texte `content`, à appeler avant de le lui donner : sinon l'analyse
/// partirait sur l'ancien réglage. `was_large` : réglage posé la fois précédente. Renvoie le
/// nouveau. Un langage coloré ligne par ligne (`lines.rs`) garde sa coloration, sans arbre ni plis.
pub fn adapt(
    state: &mut EditorState,
    content: &str,
    was_large: bool,
    language: &'static str,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) -> bool {
    let large = is_large(content);
    state.set_folding(!large, window, cx);
    // Changer de langage recrée la coloration : seulement quand le mode change.
    if large != was_large && !lines::handles(language) {
        state.set_highlighter(if large { PLAIN } else { language }, cx);
    }
    large
}

/// Le texte a grossi par la saisie (un collage) jusqu'à devenir gros : l'analyse et les plis
/// s'arrêtent. On ne revient en arrière qu'à la prochaine lecture du fichier.
pub fn stop_analysis(
    state: &mut EditorState,
    language: &str,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    state.set_folding(false, window, cx);
    if !lines::handles(language) {
        state.set_highlighter(PLAIN, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thresholds_are_on_size_and_lines() {
        assert!(!is_large("fn a() {}\n"));
        assert!(!is_large(&"x\n".repeat(MAX_LINES - 1)));
        assert!(is_large(&"x\n".repeat(MAX_LINES)));
        assert!(is_large(&"x".repeat(MAX_BYTES + 1)));
        assert!(is_large_rope(&Rope::from("x\n".repeat(MAX_LINES).as_str())));
        assert!(!is_large_rope(&Rope::from("x\n")));
    }
}

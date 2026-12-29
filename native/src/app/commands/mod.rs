//! Registre des commandes : identifiant, titre traduit, raccourcis par défaut et action.
//!
//! Les identifiants et les raccourcis sont ceux de la version Tauri (`src/lib/keymap.ts`), pour
//! que `[keys]` de `settings.toml` vaille pour les deux versions. Une commande dont l'action n'a
//! aucun écouteur (fonction pas encore portée, ou sans objet à cet endroit) n'est ni proposée par
//! la palette ni interceptée au clavier : il suffit d'écouter son action pour la rendre active.

pub mod fuzzy;
pub mod keymap;

use std::path::PathBuf;

use gpui::{Action, EventEmitter};

use crate::app::Workspace;
use crate::ui::commands as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    File,
    View,
    Claude,
    Terminal,
    Debug,
}

impl Category {
    /// Clé de traduction de la catégorie, telle que la palette l'affiche.
    pub fn key(self) -> &'static str {
        match self {
            Self::File => "palette.category.file",
            Self::View => "palette.category.view",
            Self::Claude => "native.dock.claude",
            Self::Terminal => "native.dock.terminal",
            Self::Debug => "common.views.debug",
        }
    }
}

pub struct Command {
    pub id: &'static str,
    /// Clé de traduction du titre.
    pub title: &'static str,
    pub category: Category,
    /// Combinaisons par défaut (« Ctrl+Shift+P »).
    pub defaults: &'static [&'static str],
    /// Active aussi dans un terminal (où Ctrl+S, Ctrl+W… ont leur propre sens).
    pub terminal: bool,
    action: fn() -> Box<dyn Action>,
}

impl Command {
    pub fn action(&self) -> Box<dyn Action> {
        (self.action)()
    }
}

macro_rules! commands {
    ($($id:literal, $title:literal, $category:ident, $action:ident, $terminal:literal, $defaults:expr;)*) => {
        &[$(Command {
            id: $id,
            title: $title,
            category: Category::$category,
            defaults: &$defaults,
            terminal: $terminal,
            action: || Box::new(ui::$action),
        }),*]
    };
}

#[rustfmt::skip]
pub static COMMANDS: &[Command] = commands![
    "view.files", "prefs.keys.cmd.view.files", View, ToggleFiles, true, ["Alt+1"];
    "view.claude", "prefs.keys.cmd.view.claude", View, ToggleClaude, true, ["Alt+2"];
    "view.terminal", "prefs.keys.cmd.view.terminal", View, ToggleTerminal, true, ["Alt+3", "Alt+F12"];
    "claude.new", "prefs.keys.cmd.claude.new", Claude, NewConversation, true, ["Ctrl+Shift+N"];
    "app.preferences", "prefs.keys.cmd.app.preferences", View, OpenSettings, true, ["Ctrl+,"];
    "file.quickOpen", "prefs.keys.cmd.file.quickOpen", File, QuickOpen, true, ["Ctrl+P"];
    "symbol.search", "prefs.keys.cmd.symbol.search", File, SearchSymbols, false, ["Ctrl+T"];
    "symbol.file", "prefs.keys.cmd.symbol.file", File, FileSymbols, false, ["Ctrl+F12"];
    "search.files", "prefs.keys.cmd.search.files", File, SearchFiles, true, ["Ctrl+Shift+F"];
    "palette", "prefs.keys.cmd.palette", View, ShowPalette, true, ["Ctrl+Shift+P"];
    "terminal.new", "prefs.keys.cmd.terminal.new", Terminal, NewTerminal, true, ["Ctrl+Shift+T"];
    // Sans raccourci au registre : F2 est lié au seul éditeur (`ui/refactor`), pour laisser à
    // l'explorateur le sien.
    "refactor.rename", "refactor.renameAction", File, RenameSymbol, false, [];
    "refactor.undo", "refactor.undoCommand", File, UndoRefactor, false, [];
    // Propre au natif : la version Tauri ne cherche pas dans ses terminaux.
    "terminal.search", "native.terminal.search", Terminal, SearchTerminal, true, ["Ctrl+Alt+F"];
    "file.save", "prefs.keys.cmd.file.save", File, SaveFile, false, ["Ctrl+S"];
    // Propres au natif : dans la version Tauri, ceux-là appartiennent à Monaco.
    "editor.goToLine", "native.editor.goToLine", File, GoToLine, false, ["Ctrl+G"];
    "editor.find", "native.editor.find", File, FindInFile, false, ["Ctrl+F"];
    "editor.replace", "native.editor.replace", File, ReplaceInFile, false, ["Ctrl+H"];
    "editor.format", "native.lsp.format", File, FormatDocument, false, ["Alt+Shift+F"];
    // Écoutées sur un fichier Markdown seulement.
    "markdown.source", "native.markdown.source", View, MarkdownSource, false, [];
    "markdown.split", "native.markdown.split", View, MarkdownSplit, false, [];
    "markdown.preview", "native.markdown.preview", View, MarkdownPreview, false, [];
    "tab.close", "prefs.keys.cmd.tab.close", File, CloseTab, false, ["Ctrl+W"];
    "project.open", "prefs.keys.cmd.project.open", File, OpenFolder, false, ["Ctrl+O"];
    "orchestrator.open", "prefs.keys.cmd.orchestrator.open", Claude, Orchestrate, false, ["Ctrl+Shift+O"];
    "web.open", "prefs.keys.cmd.web.open", View, OpenWebPage, false, [];
    "web.toggle", "prefs.keys.cmd.web.toggle", View, ToggleWebPage, false, ["Ctrl+Alt+B"];
    // Débogage, propre au natif : dans la version Tauri, seulement des boutons. F5 lance ou
    // continue ; les autres ne sont écoutées que lorsqu'elles ont un objet (`ui/debug`).
    "debug.show", "native.debug.show", Debug, ShowDebug, false, [];
    "debug.start", "native.debug.start", Debug, StartDebug, false, ["F5"];
    "debug.pause", "debug.actions.pause", Debug, PauseDebug, false, ["F6"];
    "debug.stop", "debug.actions.stop", Debug, StopDebug, false, ["Shift+F5"];
    "debug.restart", "native.debug.restart", Debug, RestartDebug, false, ["Ctrl+Shift+F5"];
    "debug.stepOver", "debug.actions.stepOver", Debug, StepOver, false, ["F10"];
    "debug.stepIn", "debug.actions.stepIn", Debug, StepIn, false, ["F11"];
    "debug.stepOut", "debug.actions.stepOut", Debug, StepOut, false, ["Shift+F11"];
    "debug.toggleBreakpoint", "native.debug.toggleBreakpoint", Debug, ToggleBreakpoint, false, ["F9"];
    // Propre au natif, sans raccourci par défaut : la version Tauri n'en a pas.
    "tab.new", "native.tab.new", File, NewTab, false, [];
    // Passe par la fermeture protégée. Ctrl+Q seul appartient aux programmes des terminaux.
    "app.quit", "native.close.quit", File, Quit, true,
        [if cfg!(target_os = "macos") { "Meta+Q" } else { "Ctrl+Shift+Q" }];
];

/// Fichier à montrer dans l'éditeur, demandé par Ctrl+P ou la recherche : émis par le
/// [`Workspace`] du projet, auquel la vue de l'éditeur s'abonne.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenFile {
    pub path: PathBuf,
    /// Ligne et colonne (UTF-16) à partir de 1.
    pub position: Option<(u32, u32)>,
}

impl EventEmitter<OpenFile> for Workspace {}

/// Minuscules sans les accents du français, pour filtrer la palette.
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// Commandes retenues par la saisie, comme la palette de la version Tauri. `entries` donne
/// (identifiant, catégorie, titre) ; le résultat, leurs positions dans l'ordre d'affichage. Sans
/// saisie, les dernières lancées (`recent`, la plus récente en tête) viennent d'abord.
pub fn filter(entries: &[(&str, &str, &str)], query: &str, recent: &[&str]) -> Vec<usize> {
    let words: Vec<String> = fold(query).split_whitespace().map(str::to_string).collect();
    let mut found: Vec<usize> = (0..entries.len())
        .filter(|&i| {
            let text = fold(&format!("{}: {}", entries[i].1, entries[i].2));
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    match words.first() {
        None => found.sort_by_key(|&i| {
            let rank = recent.iter().position(|id| *id == entries[i].0);
            rank.unwrap_or(usize::MAX)
        }),
        Some(first) => found.sort_by_key(|&i| !fold(entries[i].2).starts_with(first.as_str())),
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn identifiers_are_unique() {
        let ids: HashSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), COMMANDS.len());
    }

    #[test]
    fn titles_are_translated() {
        for command in COMMANDS {
            for key in [command.title, command.category.key()] {
                assert_ne!(crate::ui::i18n::t(key).as_ref(), key, "{key}");
            }
        }
    }

    #[test]
    fn palette_filter_ignores_accents_and_puts_prefixes_and_recents_first() {
        let entries = [
            ("a", "Fichier", "Ouvrir un dossier"),
            ("b", "Affichage", "Préférences"),
            ("c", "Fichier", "Fermer l'onglet"),
        ];
        assert_eq!(filter(&entries, "prefe", &[]), [1]);
        assert_eq!(filter(&entries, "fich ongl", &[]), [2]);
        assert_eq!(filter(&entries, "f", &[]), [2, 0, 1]);
        assert_eq!(filter(&entries, "", &["c", "b"]), [2, 1, 0]);
    }
}

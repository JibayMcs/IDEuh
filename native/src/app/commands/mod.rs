//! Registre des commandes : identifiant, titre traduit, raccourcis par défaut et action.
//!
//! Les identifiants et les raccourcis sont ceux de la version Tauri, pour que
//! `[keys]` de `settings.toml` d'une installation existante reste valable. Une commande dont l'action n'a
//! aucun écouteur (fonction pas encore portée, ou sans objet à cet endroit) n'est ni proposée par
//! la palette ni interceptée au clavier : il suffit d'écouter son action pour la rendre active.

pub mod fuzzy;
pub mod keymap;

use std::path::PathBuf;

use gpui::{Action, EventEmitter, SharedString};
use ideuh_core::settings::{AnalysisMode, Theme};

use crate::app::Workspace;
use crate::ui::commands::*;
use crate::ui::git::MESSAGE_CONTEXT;
use crate::ui::i18n::{t, t_with};
use crate::ui::workspace::View as Panel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    File,
    View,
    Claude,
    Terminal,
    Debug,
    Git,
    Analysis,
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
            Self::Git => "prefs.sections.git",
            Self::Analysis => "palette.category.analysis",
        }
    }
}

pub struct Command {
    pub id: &'static str,
    /// Clé de traduction du titre.
    pub title: &'static str,
    /// Valeur à insérer dans le titre : son nom, et la clé de sa traduction.
    pub value: Option<(&'static str, &'static str)>,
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

    /// Contexte hors duquel ses combinaisons par défaut ne sont pas écoutées ; celles que
    /// l'utilisateur choisit le sont partout.
    pub fn scope(&self) -> Option<&'static str> {
        (self.id == "git.commitAndPush").then_some(MESSAGE_CONTEXT)
    }

    /// Titre traduit. La palette en montre un plus précis pour les commandes qui dépendent de
    /// l'état (`ui/palette/offer.rs`).
    pub fn label(&self) -> SharedString {
        match self.value {
            Some((name, key)) => t_with(self.title, &[(name, &t(key))]),
            None => t(self.title),
        }
    }
}

macro_rules! commands {
    ($($id:literal, $title:literal $({$name:ident: $value:literal})?, $category:ident, $action:expr, $terminal:literal, $defaults:expr;)*) => {
        &[$(Command {
            id: $id,
            title: $title,
            value: [$((stringify!($name), $value),)?].first().copied(),
            category: Category::$category,
            defaults: &$defaults,
            terminal: $terminal,
            action: || Box::new($action),
        }),*]
    };
}

#[rustfmt::skip]
pub static COMMANDS: &[Command] = commands![
    "view.files", "prefs.keys.cmd.view.files", View, ToggleFiles, true, ["Alt+1"];
    "view.claude", "native.frame.viewConversations", View, ToggleClaude, true, ["Alt+2"];
    "view.terminal", "prefs.keys.cmd.view.terminal", View, ToggleTerminal, true, ["Alt+3", "Alt+F12"];
    "claude.new", "prefs.keys.cmd.claude.new", Claude, NewConversation, true, ["Ctrl+Shift+N"];
    // Écoutée par l'éditeur, sur un texte affiché. La version Tauri la laissait à Monaco.
    "editor.sendToClaude", "editor.sendToClaude", Claude, SendToClaude, false, ["Ctrl+Alt+K"];
    "claude.sendActiveFile", "palette.cmd.sendActiveFile", Claude, SendActiveFile, false, [];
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
    // Propre au natif : la version Tauri ne cherchait pas dans ses terminaux.
    "terminal.search", "native.terminal.search", Terminal, SearchTerminal, true, ["Ctrl+Alt+F"];
    "file.save", "prefs.keys.cmd.file.save", File, SaveFile, false, ["Ctrl+S"];
    // Propres au natif : dans la version Tauri, ceux-là appartenaient à Monaco.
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
    // La version Tauri ouvrait la page dans IDEuh ; ici, dans le navigateur du système.
    "web.open", "native.web.open", View, OpenUrl, false, [];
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
    // Configurations d'exécution : des boutons de la barre de titre dans la version Tauri.
    "run.start", "run.command.start", Debug, RunWithoutDebugging, false, [];
    "run.stop", "run.command.stop", Debug, StopRun, false, [];
    "run.edit", "run.edit", Debug, EditRunConfigs, false, [];
    // Propre au natif, sans raccourci par défaut : la version Tauri n'en avait pas.
    "tab.new", "native.tab.new", File, NewTab, false, [];
    // Écoutées quand il y a plus d'un onglet de projet. Dans un terminal, ces touches sont à son
    // programme (les onglets de Vim).
    "tab.next", "native.tab.next", File, NextProject, false, ["Ctrl+PageDown"];
    "tab.previous", "native.tab.previous", File, PreviousProject, false, ["Ctrl+PageUp"];
    // Passe par la fermeture protégée. Ctrl+Q seul appartient aux programmes des terminaux.
    "app.quit", "native.close.quit", File, Quit, true,
        [if cfg!(target_os = "macos") { "Meta+Q" } else { "Ctrl+Shift+Q" }];
    // Sans raccourci par défaut, comme dans la version Tauri : à trouver dans la palette, qui ne
    // propose que celles qui ont un objet.
    "tab.closeAll", "palette.cmd.closeAllTabs", File, CloseAllTabs, false, [];
    "task.new", "palette.cmd.newTask", Claude, NewTask, true, [];
    "run.review", "palette.cmd.reviewRun", Claude, ReviewRun, true, [];
    "claude.compact", "palette.cmd.compact", Claude, CompactConversation, true, [];
    "claude.handoff", "palette.cmd.handoff", Claude, HandoffConversation, true, [];
    "claude.recheckMcp", "palette.cmd.recheckMcp", Claude, RecheckMcp, true, [];
    "claude.bypass", "native.bypass.toggle", Claude, ToggleBypass, true, [];
    "git.commit", "palette.cmd.commit", Git, FocusCommit, true, [];
    "git.generateMessage", "palette.cmd.generateMessage", Git, GenerateCommitMessage, true, [];
    "git.commitAndPush", "palette.cmd.commitAndPush", Git, CommitAndPush, true,
        [if cfg!(target_os = "macos") { "Shift+Meta+Enter" } else { "Ctrl+Shift+Enter" }];
    "git.push", "git.branchMenu.push", Git, GitPush, true, [];
    "git.pull", "git.branchMenu.pull", Git, GitPull, true, [];
    "git.fetch", "git.branchMenu.fetch", Git, GitFetch, true, [];
    "git.branches", "palette.cmd.branches", Git, ShowBranches, true, [];
    "git.stash", "palette.cmd.stash", Git, StashChanges, true, [];
    "git.history", "palette.cmd.showHistory", Git, ShowHistory, true, [];
    "git.abort", "native.git.abort", Git, AbortGitOperation, true, [];
    "view.changes", "palette.cmd.showView" {view: "common.views.changes"}, View, ToggleView(Panel::Changes), true, [];
    "view.history", "palette.cmd.showView" {view: "common.views.history"}, View, ToggleView(Panel::History), true, [];
    "view.tasks", "palette.cmd.showView" {view: "common.views.tasks"}, View, ToggleView(Panel::Tasks), true, [];
    "view.problems", "palette.cmd.showView" {view: "common.views.problems"}, View, ToggleView(Panel::Problems), true, [];
    "view.debug", "palette.cmd.showView" {view: "common.views.debug"}, View, ToggleView(Panel::Debug), true, [];
    "view.files.hide", "palette.cmd.hideView" {view: "common.views.files"}, View, HideView(Panel::Files), true, [];
    "view.search.hide", "palette.cmd.hideView" {view: "common.views.search"}, View, HideView(Panel::Search), true, [];
    "view.changes.hide", "palette.cmd.hideView" {view: "common.views.changes"}, View, HideView(Panel::Changes), true, [];
    "view.history.hide", "palette.cmd.hideView" {view: "common.views.history"}, View, HideView(Panel::History), true, [];
    "view.tasks.hide", "palette.cmd.hideView" {view: "common.views.tasks"}, View, HideView(Panel::Tasks), true, [];
    "view.claude.hide", "palette.cmd.hideView" {view: "claude.conversations.title"}, View, HideView(Panel::Claude), true, [];
    "view.terminal.hide", "palette.cmd.hideView" {view: "common.views.terminal"}, View, HideView(Panel::Terminal), true, [];
    "view.problems.hide", "palette.cmd.hideView" {view: "common.views.problems"}, View, HideView(Panel::Problems), true, [];
    "view.debug.hide", "palette.cmd.hideView" {view: "common.views.debug"}, View, HideView(Panel::Debug), true, [];
    "layout.reset", "palette.cmd.resetLayout", View, ResetLayout, true, [];
    "layout.editor", "palette.cmd.toggleEditor", View, ToggleEditor, true, [];
    "layout.left", "palette.cmd.toggleLeft", View, ToggleLeft, true, [];
    "layout.bottom", "palette.cmd.toggleBottom", View, ToggleBottom, true, [];
    "layout.right", "palette.cmd.toggleRight", View, ToggleRight, true, [];
    // Propre au natif : le centre n'a pas de barre du dock, donc pas son bouton.
    "layout.zoomCenter", "native.frame.zoomCenter", View, ZoomCenter, true, [];
    "theme.dark", "palette.cmd.theme" {theme: "palette.theme.dark"}, View, SetTheme(Theme::Dark), true, [];
    "theme.light", "palette.cmd.theme" {theme: "palette.theme.light"}, View, SetTheme(Theme::Light), true, [];
    "theme.system", "palette.cmd.theme" {theme: "palette.theme.system"}, View, SetTheme(Theme::System), true, [];
    // Propres au natif, sans raccourci par défaut : la barre d'activité et la barre de titre.
    "theme.toggle", "native.frame.toggleTheme", View, ToggleTheme, true, [];
    "app.home", "native.frame.home", View, ShowHome, true, [];
    "app.help", "native.frame.help", View, ShowHelp, true, [];
    "view.skills", "native.skills.title", View, ShowSkills, true, [];
    "app.checkUpdate", "native.update.check", View, CheckUpdate, true, [];
    "analysis.start", "native.lsp.start", Analysis, StartAnalysis, false, [];
    "analysis.sleepAll", "palette.cmd.sleepAll", Analysis, SleepServers, true, [];
    "analysis.onDemand", "palette.cmd.analysisMode" {mode: "palette.analysisMode.on-demand"}, Analysis, SetAnalysisMode(AnalysisMode::OnDemand), true, [];
    "analysis.auto", "palette.cmd.analysisMode" {mode: "palette.analysisMode.auto"}, Analysis, SetAnalysisMode(AnalysisMode::Auto), true, [];
    "analysis.off", "palette.cmd.analysisMode" {mode: "palette.analysisMode.off"}, Analysis, SetAnalysisMode(AnalysisMode::Off), true, [];
];

/// La commande de cet identifiant.
pub fn find(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.id == id)
}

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
    fn project_tabs_leave_their_keys_to_the_terminal() {
        for id in ["tab.next", "tab.previous"] {
            assert!(!find(id).unwrap().terminal, "{id}");
        }
    }

    #[test]
    fn titles_are_translated() {
        for command in COMMANDS {
            let value = command.value.map(|(_, key)| key);
            let keys = [command.title, command.category.key()];
            for key in keys.into_iter().chain(value) {
                assert_ne!(t(key).as_ref(), key, "{key}");
            }
            // Chaque valeur attendue par le titre est donnée.
            let label = command.label();
            assert!(!label.contains('{'), "{} : {label}", command.id);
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

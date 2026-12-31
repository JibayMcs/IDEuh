//! Actions de l'application et routage des raccourcis. Une commande est une action gpui : la même
//! sert au clavier, aux boutons et à la palette. Identifiants, titres et raccourcis sont au
//! registre (`app::commands`), que `[keys]` de `settings.toml` permet de personnaliser.

use gpui::{Action, App, KeyBinding, KeystrokeEvent, SharedString, Window, actions};
use gpui_component::ActiveTheme;
use gpui_component::input::{GoToDefinition, ShowCompletions, ShowSignatureHelp};
use ideuh_core::settings::{AnalysisMode, Theme};

use super::i18n::t;
use super::settings;
use super::workspace::View;
use crate::app::commands;
use crate::app::commands::keymap::{Keymap, Layout, combo_of};
use crate::app::{self, CloseTarget};

actions!(
    ideuh,
    [
        OpenFolder,
        NewTab,
        NextProject,
        PreviousProject,
        CloseTab,
        ShowPalette,
        QuickOpen,
        SearchSymbols,
        SearchFiles,
        ToggleFiles,
        ToggleClaude,
        ToggleTerminal,
        NewTerminal,
        SearchTerminal,
        NewConversation,
        SendToClaude,
        SendActiveFile,
        OpenSettings,
        CloseSettings,
        Quit,
        FileSymbols,
        RenameSymbol,
        UndoRefactor,
        SaveFile,
        GoToLine,
        FindInFile,
        ReplaceInFile,
        ShowDebug,
        StartDebug,
        PauseDebug,
        StopDebug,
        RestartDebug,
        StepOver,
        StepIn,
        StepOut,
        ToggleBreakpoint,
        RunWithoutDebugging,
        StopRun,
        EditRunConfigs,
        FormatDocument,
        MarkdownSource,
        MarkdownSplit,
        MarkdownPreview,
        ShowSkills,
        ShowPluginSettings,
        OpenUrl,
        CloseAllTabs,
        NewTask,
        ReviewRun,
        CompactConversation,
        HandoffConversation,
        RecheckMcp,
        ToggleBypass,
        FocusCommit,
        GenerateCommitMessage,
        CommitAndPush,
        GitPush,
        GitPull,
        GitFetch,
        ShowBranches,
        StashChanges,
        ShowHistory,
        AbortGitOperation,
        ResetLayout,
        ToggleEditor,
        ToggleLeft,
        ToggleBottom,
        ToggleRight,
        ZoomCenter,
        StartAnalysis,
        SleepServers,
        Orchestrate,
        ToggleTheme,
        ShowHome,
        ShowHelp,
        CheckUpdate,
    ]
);

/// Appel direct, pas d'action renvoyée : la fenêtre qui en traite déjà une ne la recevrait pas.
fn set_theme(theme: Theme, cx: &mut App) {
    app::state(cx).update(cx, |state, _| {
        state.update_settings(move |settings| settings.appearance.theme = theme)
    });
}

/// Affiche un panneau, ou replie sa zone s'il est déjà à l'écran.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = ideuh, no_json)]
pub struct ToggleView(pub View);

/// Masque un panneau jusqu'à ce qu'on le redemande.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = ideuh, no_json)]
pub struct HideView(pub View);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = ideuh, no_json)]
pub struct SetTheme(pub Theme);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = ideuh, no_json)]
pub struct SetAnalysisMode(pub AnalysisMode);

/// Commandes globales, disponibles quel que soit le focus. Celles qui demandent la fenêtre sont
/// écoutées par elle (`ui/palette/tools.rs`) ; celles d'une vue se déclarent dans la vue
/// (`on_action`).
pub fn init(cx: &mut App) {
    // Avant tout élément, comme la phase de capture de la version Tauri : les champs de saisie et
    // l'éditeur ne prennent pas ces combinaisons.
    cx.intercept_keystrokes(intercept).detach();
    // Propre au panneau des réglages, hors registre : la version Tauri ne le personnalisait pas.
    cx.bind_keys([KeyBinding::new("escape", CloseSettings, Some("Settings"))]);
    // Actions du composant d'édition, qui ne leur donne pas de raccourci ; Ctrl+. (correctifs) en a
    // un. Dans la version Tauri, elles appartenaient à Monaco.
    let editor = Some("IdeuhFiles > Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-space", ShowCompletions, editor),
        KeyBinding::new("f12", GoToDefinition, editor),
        KeyBinding::new("ctrl-shift-space", ShowSignatureHelp, editor),
    ]);
    // Sortie de l'application : la même règle que la croix de la fenêtre.
    cx.on_action(|_: &Quit, cx| {
        app::state(cx).update(cx, |state, cx| {
            state.request_close(CloseTarget::Application, cx)
        })
    });
    cx.on_action(|_: &OpenSettings, cx| {
        app::state(cx).update(cx, |state, cx| state.show_settings(true, cx))
    });
    cx.on_action(|_: &CloseSettings, cx| {
        app::state(cx).update(cx, |state, cx| state.show_settings(false, cx))
    });
    cx.on_action(|SetTheme(theme): &SetTheme, cx| set_theme(*theme, cx));
    // Le contraire de ce qui est affiché, même quand le thème suit celui du bureau.
    cx.on_action(|_: &ToggleTheme, cx| {
        let theme = match cx.theme().is_dark() {
            true => Theme::Light,
            false => Theme::Dark,
        };
        set_theme(theme, cx);
    });
    cx.on_action(|_: &ShowHome, cx| app::state(cx).update(cx, |state, cx| state.show_home(cx)));
    cx.on_action(|SetAnalysisMode(mode): &SetAnalysisMode, cx| {
        let mode = *mode;
        app::state(cx).update(cx, |state, _| {
            state.update_settings(move |settings| settings.analysis.mode = mode)
        })
    });
    cx.on_action(|_: &OpenFolder, cx| app::state(cx).update(cx, |state, cx| state.pick_folder(cx)));
    cx.on_action(|_: &NewTab, cx| app::state(cx).update(cx, |state, cx| state.new_tab(cx)));
    cx.on_action(|_: &CloseTab, cx| {
        app::state(cx).update(cx, |state, cx| {
            // Réglages affichés : ce sont eux que l'on ferme, pas le projet caché dessous.
            if state.settings_open() {
                state.show_settings(false, cx);
                return;
            }
            let active = state.tabs().active.clone();
            state.close_tab(active, cx);
        })
    });
}

/// Les raccourcis en vigueur, relus à chaque fois : un réglage changé vaut aussitôt.
pub fn keymap(cx: &App) -> Keymap {
    let state = app::state(cx);
    Keymap::new(&state.read(cx).core().settings.get().keys)
}

/// Lance une commande du registre, comme son raccourci ou la palette.
pub fn run(id: &str, window: &mut Window, cx: &mut App) {
    if let Some(command) = commands::find(id) {
        window.dispatch_action(command.action(), cx);
    }
}

/// Combinaison du registre (« Ctrl+Shift+Enter »), ses touches nommées dans la langue de
/// l'interface.
pub fn shown_keys(combo: &str) -> String {
    combo
        .replace("Shift", &t("native.frame.shift"))
        .replace("Enter", &t("native.frame.enter"))
}

/// Raccourcis en vigueur, tels qu'on les montre dans une infobulle ou à côté d'un libellé.
pub struct Shortcuts(Keymap);

impl Shortcuts {
    pub fn now(cx: &App) -> Self {
        Self(keymap(cx))
    }

    /// Touches du premier raccourci d'une commande, dans la langue de l'interface.
    pub fn keys(&self, id: &str) -> Option<String> {
        self.0.combos(id).first().map(|combo| shown_keys(combo))
    }

    /// `label`, suivi du raccourci s'il y en a un.
    pub fn hint(&self, label: SharedString, id: &str) -> SharedString {
        match self.keys(id) {
            Some(keys) => format!("{label} ({keys})").into(),
            None => label,
        }
    }
}

fn intercept(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    let layout = Layout::from_name(cx.keyboard_layout().name());
    let Some(combo) = combo_of(&event.keystroke, layout) else {
        return;
    };
    // Raccourci en cours de saisie dans les réglages : la combinaison lui revient.
    if settings::keys::capture(&combo, cx) {
        cx.stop_propagation();
        return;
    }
    let inside = |context: &str| window.context_stack().iter().any(|c| c.contains(context));
    let Some(command) = keymap(cx).command_for(&combo, inside) else {
        return;
    };
    if !command.terminal && inside("Terminal") {
        return;
    }
    let action = command.action();
    // Sans écouteur ici, la frappe suit son cours (le Ctrl+S de l'éditeur, par exemple).
    if !window.is_action_available(action.as_ref(), cx) {
        return;
    }
    cx.stop_propagation();
    window.dispatch_action(action, cx);
}

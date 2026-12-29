//! Commandes de l'application et leurs raccourcis. Une commande est une action gpui : la même
//! sert au clavier, aux boutons et (plus tard) à la palette et aux menus.

use gpui::{App, KeyBinding, actions};

use crate::app::{self, CloseTarget};

actions!(
    ideuh,
    [
        OpenFolder,
        NewTab,
        CloseTab,
        OpenSettings,
        CloseSettings,
        Quit
    ]
);

/// Commandes globales, disponibles quel que soit le focus. Celles d'une vue se déclarent dans la
/// vue (`on_action`), avec un contexte de touches à elle.
pub fn init(cx: &mut App) {
    // Avec Maj, pour ne rien voler aux programmes des terminaux.
    #[cfg(target_os = "macos")]
    let [open, new, close, settings, quit] = [
        "cmd-shift-o",
        "cmd-shift-t",
        "cmd-shift-w",
        "cmd-,",
        "cmd-q",
    ];
    #[cfg(not(target_os = "macos"))]
    let [open, new, close, settings, quit] = [
        "ctrl-shift-o",
        "ctrl-shift-t",
        "ctrl-shift-w",
        "ctrl-,",
        "ctrl-shift-q",
    ];
    cx.bind_keys([
        KeyBinding::new(open, OpenFolder, None),
        KeyBinding::new(new, NewTab, None),
        KeyBinding::new(close, CloseTab, None),
        KeyBinding::new(settings, OpenSettings, None),
        KeyBinding::new(quit, Quit, None),
        KeyBinding::new("escape", CloseSettings, Some("Settings")),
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

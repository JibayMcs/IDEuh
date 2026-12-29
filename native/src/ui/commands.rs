//! Commandes de l'application et leurs raccourcis. Une commande est une action gpui : la même
//! sert au clavier, aux boutons et (plus tard) à la palette et aux menus.

use gpui::{App, KeyBinding, actions};

use crate::app;

actions!(ideuh, [OpenFolder, NewTab, CloseTab]);

/// Commandes globales, disponibles quel que soit le focus. Celles d'une vue se déclarent dans la
/// vue (`on_action`), avec un contexte de touches à elle.
pub fn init(cx: &mut App) {
    // Avec Maj, pour ne rien voler aux programmes des terminaux.
    #[cfg(target_os = "macos")]
    let [open, new, close] = ["cmd-shift-o", "cmd-shift-t", "cmd-shift-w"];
    #[cfg(not(target_os = "macos"))]
    let [open, new, close] = ["ctrl-shift-o", "ctrl-shift-t", "ctrl-shift-w"];
    cx.bind_keys([
        KeyBinding::new(open, OpenFolder, None),
        KeyBinding::new(new, NewTab, None),
        KeyBinding::new(close, CloseTab, None),
    ]);
    cx.on_action(|_: &OpenFolder, cx| app::state(cx).update(cx, |state, cx| state.pick_folder(cx)));
    cx.on_action(|_: &NewTab, cx| app::state(cx).update(cx, |state, cx| state.new_tab(cx)));
    cx.on_action(|_: &CloseTab, cx| {
        app::state(cx).update(cx, |state, cx| {
            let active = state.tabs().active.clone();
            state.close_tab(active, cx);
        })
    });
}

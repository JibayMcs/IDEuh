//! Réglages > Raccourcis : combinaisons de chaque commande, saisies au clavier, conflits signalés.
//! Les raccourcis étant relus à chaque frappe, un changement vaut aussitôt.

use gpui::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, SharedString, Styled, WeakEntity,
    div, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};

use super::SettingsView;
use crate::app::commands::keymap::Keymap;
use crate::app::commands::{COMMANDS, Command};
use crate::ui::commands::shown_keys;
use crate::ui::i18n::{t, t_with};

/// Saisie d'une combinaison en cours.
pub(super) struct Capture {
    command: &'static Command,
    /// Dernière combinaison refusée.
    refused: Option<String>,
}

/// Vue qui a demandé la dernière saisie d'une combinaison.
struct Capturing(WeakEntity<SettingsView>);

impl Global for Capturing {}

/// Donne une combinaison à la saisie en cours ; `false` s'il n'y en a pas. Appelé avant les
/// raccourcis globaux, qui se taisent alors.
pub(in crate::ui) fn capture(combo: &str, cx: &mut App) -> bool {
    let view = cx.try_global::<Capturing>().and_then(|c| c.0.upgrade());
    view.is_some_and(|view| view.update(cx, |view, cx| view.captured(combo, cx)))
}

/// Une touche seule ou avec Maj sert à la frappe : prise par un raccourci global, on ne pourrait
/// plus l'écrire nulle part.
fn bindable(combo: &str) -> bool {
    let held = ["Ctrl+", "Alt+", "Meta+"].iter().any(|m| combo.contains(m));
    let key = combo.rsplit('+').next().unwrap_or_default();
    let function = key
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok());
    held || function
}

/// Titres des autres commandes qui partagent une combinaison de `command`.
fn clashes(map: &Keymap, command: &Command) -> Vec<SharedString> {
    let conflicts = map.conflicts();
    let mut others: Vec<&str> = map
        .combos(command.id)
        .iter()
        .filter_map(|combo| conflicts.get(combo.as_str()))
        .flatten()
        .copied()
        .filter(|id| *id != command.id)
        .collect();
    others.sort_unstable();
    others.dedup();
    COMMANDS
        .iter()
        .filter(|c| others.contains(&c.id))
        .map(Command::label)
        .collect()
}

impl SettingsView {
    pub(super) fn start_capture(&mut self, command: &'static Command, cx: &mut Context<Self>) {
        self.capture = Some(Capture {
            command,
            refused: None,
        });
        let view = cx.weak_entity();
        cx.set_global(Capturing(view));
        cx.notify();
    }

    fn captured(&mut self, combo: &str, cx: &mut Context<Self>) -> bool {
        let Some(capture) = &mut self.capture else {
            return false;
        };
        cx.notify();
        if combo == "Escape" {
            self.capture = None;
        } else if !bindable(combo) {
            capture.refused = Some(combo.to_string());
        } else {
            let command = capture.command;
            self.capture = None;
            // Le raccourci par défaut n'a pas à être écrit.
            let custom = (command.defaults != [combo]).then(|| combo.to_string());
            self.set_key(command.id, custom, cx);
        }
        true
    }

    /// Combinaison d'une commande : vide pour la désactiver, `None` pour celle par défaut.
    pub(super) fn set_key(
        &mut self,
        id: &'static str,
        combo: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.change(
            move |s| match &combo {
                Some(combo) => {
                    s.keys.insert(id.into(), combo.clone());
                }
                None => {
                    s.keys.remove(id);
                }
            },
            cx,
        );
    }

    pub(super) fn keys_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let map = Keymap::new(&self.settings.keys);
        let intro = div()
            .py_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t("native.settings.keysIntro"));
        let rows = COMMANDS
            .iter()
            .map(|command| self.key_row(command, &map, cx));
        std::iter::once(intro.into_any_element())
            .chain(rows)
            .collect()
    }

    fn key_row(
        &self,
        command: &'static Command,
        map: &Keymap,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = command.id;
        let combos = map.combos(id);
        let others = clashes(map, command);
        let capture = self.capture.as_ref().filter(|c| c.command.id == id);
        let capturing = capture.is_some();
        let refused = capture.and_then(|c| c.refused.as_ref());
        let action = |name: &str, label: SharedString| {
            Button::new(SharedString::from(format!("raccourci-{name}-{id}")))
                .xsmall()
                .ghost()
                .label(label)
        };
        let change = match capturing {
            true => action("annuler", t("common.actions.cancel")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.capture = None;
                    cx.notify();
                },
            )),
            false => action("modifier", t("prefs.keys.change"))
                .on_click(cx.listener(move |this, _, _, cx| this.start_capture(command, cx))),
        };
        let reset = self.settings.keys.contains_key(id).then(|| {
            action("defaut", t("prefs.keys.reset"))
                .on_click(cx.listener(move |this, _, _, cx| this.set_key(id, None, cx)))
        });
        let disable = (!combos.is_empty()).then(|| {
            action("desactiver", t("prefs.keys.disable")).on_click(
                cx.listener(move |this, _, _, cx| this.set_key(id, Some(String::new()), cx)),
            )
        });
        let scoped = command.scope().is_some() && !self.settings.keys.contains_key(id);
        let theme = cx.theme();
        let shown = if capturing {
            vec![
                div()
                    .text_color(theme.primary)
                    .child(t("prefs.keys.press"))
                    .into_any_element(),
            ]
        } else if combos.is_empty() {
            vec![
                div()
                    .text_color(theme.muted_foreground)
                    .child(t("prefs.keys.disabled"))
                    .into_any_element(),
            ]
        } else {
            let keys = combos.iter().map(|combo| {
                div()
                    .px_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .child(shown_keys(combo))
                    .into_any_element()
            });
            keys.collect()
        };
        let problem = refused
            .map(|combo| {
                t_with(
                    "native.settings.keyRefused",
                    &[("combo", &shown_keys(combo))],
                )
            })
            .or_else(|| {
                (!others.is_empty())
                    .then(|| t_with("prefs.keys.conflict", &[("other", &others.join(", "))]))
            });
        h_flex()
            .flex_wrap()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(rems(14.))
                    .child(command.label())
                    .children(scoped.then(|| {
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t("native.settings.keyInMessage"))
                    }))
                    .children(
                        problem.map(|text| div().text_sm().text_color(theme.danger).child(text)),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .text_sm()
                    .children(shown),
            )
            .child(
                h_flex()
                    .w(rems(20.))
                    .flex_none()
                    .gap_1()
                    .child(change)
                    .children(reset)
                    .children(disable),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_keys_are_not_bindable() {
        for combo in ["A", "Shift+A", "Enter", "Shift+Tab", "+", "F", "Shift+F"] {
            assert!(!bindable(combo), "{combo}");
        }
        for combo in [
            "Ctrl+A",
            "Alt+1",
            "Shift+F5",
            "F12",
            "Shift+Meta+P",
            "Ctrl++",
        ] {
            assert!(bindable(combo), "{combo}");
        }
    }

    #[test]
    fn clashes_name_the_other_commands() {
        let overrides = [("tab.close".to_string(), "Ctrl+P".to_string())];
        let map = Keymap::new(&overrides.into_iter().collect());
        let command = |id: &str| COMMANDS.iter().find(|c| c.id == id).unwrap();
        assert_eq!(
            clashes(&map, command("file.quickOpen")),
            [t("prefs.keys.cmd.tab.close")]
        );
        assert!(clashes(&map, command("palette")).is_empty());
    }
}

//! Aide : les raccourcis en vigueur, réglages compris, rangés comme dans la palette.

use gpui::{
    App, FontWeight, InteractiveElement, KeyDownEvent, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, px,
};
use gpui_component::button::Button;
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};

use super::commands::{Shortcuts, run};
use super::i18n::t;
use crate::app::commands::{COMMANDS, Category};

/// Commandes qui ont un raccourci, par catégorie, dans l'ordre du registre.
fn shortcuts(cx: &App) -> Vec<(Category, Vec<(SharedString, String)>)> {
    let shortcuts = Shortcuts::now(cx);
    let mut groups: Vec<(Category, Vec<_>)> = Vec::new();
    for command in COMMANDS {
        let Some(keys) = shortcuts.keys(command.id) else {
            continue;
        };
        let line = (command.label(), keys);
        match groups.iter_mut().find(|(c, _)| *c == command.category) {
            Some((_, lines)) => lines.push(line),
            None => groups.push((command.category, vec![line])),
        }
    }
    groups
}

/// Ferme l'aide, puis lance une commande : la boîte rend d'abord le focus.
fn leave_for(id: &'static str, window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
    window.defer(cx, move |window, cx| run(id, window, cx));
}

/// Défilement d'une flèche.
const STEP: f32 = 40.;

/// Fait défiler la liste d'après une touche ; `false` : la touche ne la concerne pas.
fn scroll_by_key(scroll: &ScrollHandle, key: &str) -> bool {
    let (offset, max) = (scroll.offset(), scroll.max_offset());
    let page = scroll.bounds().size.height - px(STEP);
    // Le décalage est négatif : zéro en haut, `-max.y` en bas.
    let y = match key {
        "up" => offset.y + px(STEP),
        "down" => offset.y - px(STEP),
        "pageup" => offset.y + page,
        "pagedown" => offset.y - page,
        "home" => px(0.),
        "end" => -max.y,
        _ => return false,
    };
    scroll.set_offset(point(offset.x, y.max(-max.y).min(px(0.))));
    true
}

pub fn show(window: &mut Window, cx: &mut App) {
    open(window, cx);
}

/// Rend la position de la liste, ou rien si l'aide n'a pas été ouverte.
fn open(window: &mut Window, cx: &mut App) -> Option<ScrollHandle> {
    // Déjà affichée, ou une question attend.
    if window.has_active_dialog(cx) {
        return None;
    }
    let groups = shortcuts(cx);
    let (focus, scroll) = (cx.focus_handle().tab_stop(true), ScrollHandle::new());
    let (list, shown) = (focus.clone(), scroll.clone());
    window.open_dialog(cx, move |dialog, _, cx| {
        let muted = cx.theme().muted_foreground;
        let groups = groups.iter().map(|(category, lines)| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(t(category.key())),
                )
                .children(lines.iter().map(|(label, keys)| {
                    h_flex()
                        .justify_between()
                        .gap_3()
                        .child(div().min_w_0().truncate().child(label.clone()))
                        .child(Kbd::label(keys.clone()).outline())
                }))
        });
        let (scrolled, ring) = (scroll.clone(), cx.theme().ring);
        dialog.title(t("native.frame.help")).w(px(560.)).child(
            v_flex()
                .gap_3()
                .text_sm()
                .child(div().text_color(muted).child(t("native.frame.helpIntro")))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("aide-palette")
                                .label(t("native.frame.helpPalette"))
                                .on_click(|_, window, cx| leave_for("palette", window, cx)),
                        )
                        .child(
                            Button::new("aide-preferences")
                                .label(t("native.frame.helpKeys"))
                                .on_click(|_, window, cx| leave_for("app.preferences", window, cx)),
                        ),
                )
                .child(
                    v_flex()
                        .id("aide-raccourcis")
                        .track_focus(&focus)
                        .track_scroll(&scroll)
                        .on_key_down(move |event: &KeyDownEvent, window, cx| {
                            if scroll_by_key(&scrolled, &event.keystroke.key) {
                                cx.stop_propagation();
                                window.refresh();
                            }
                        })
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .focus_visible(move |list| list.border_color(ring))
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .pr_3()
                        .gap_3()
                        .children(groups),
                ),
        )
    });
    // Après la boîte, qui prend le focus en s'ouvrant : les flèches font défiler sans Tab.
    window.defer(cx, move |window, cx| list.focus(window, cx));
    Some(shown)
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext};
    use gpui_component::Root;
    use ideuh_core::core::AppPaths;
    use ideuh_core::settings::{Settings, SettingsState};

    use super::*;
    use crate::app::{self, AppState};

    /// La liste des raccourcis a le focus à l'ouverture et défile au clavier.
    #[gpui::test]
    fn the_list_scrolls_with_the_keyboard(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let settings = SettingsState::new(Settings::default());
        let (core, requests) = app::core(AppPaths::under(base.path()), settings);
        cx.update(|cx| {
            gpui_component::init(cx);
            let state = AppState::start(core, requests, cx);
            crate::ui::init(&state, cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            Root::new(view, window, cx)
        });
        let scroll = cx.update(open).expect("aide");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(0.));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(-STEP));
        cx.simulate_keystrokes("end");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        cx.simulate_keystrokes("home escape");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(0.));
        assert!(!cx.update(WindowExt::has_active_dialog));
    }
}

//! Aide : les raccourcis en vigueur, réglages compris, rangés comme dans la palette.

use gpui::{
    App, FontWeight, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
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

pub fn show(window: &mut Window, cx: &mut App) {
    // Déjà affichée, ou une question attend.
    if window.has_active_dialog(cx) {
        return;
    }
    let groups = shortcuts(cx);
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
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .pr_3()
                        .gap_3()
                        .children(groups),
                ),
        )
    });
}

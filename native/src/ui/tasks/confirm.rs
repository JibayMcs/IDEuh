//! Question posée avant une action qui ne se défait pas.

use std::rc::Rc;

use gpui::{App, Context, SharedString, WeakEntity, Window};
use gpui_component::WindowExt;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;

use crate::ui::i18n::t;

/// Demande `question` ; `done` est appelé si l'utilisateur choisit `accept`. Le bouton est rouge :
/// c'est le cas d'une action qui perd quelque chose.
pub fn confirm_then(
    question: SharedString,
    accept: SharedString,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&mut Window, &mut App) + 'static,
) {
    confirm_then_as(ButtonVariant::Danger, question, accept, window, cx, done);
}

/// Comme [`confirm_then`], avec le style du bouton de confirmation choisi (une action sans perte,
/// comme une fusion, n'a pas à être rouge).
pub fn confirm_then_as(
    variant: ButtonVariant,
    question: SharedString,
    accept: SharedString,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&mut Window, &mut App) + 'static,
) {
    let done = Rc::new(done);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let done = done.clone();
        alert
            .title(t("orchestrator.title"))
            .description(question.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(accept.clone())
                    .ok_variant(variant)
                    .cancel_text(t("common.actions.close")),
            )
            .confirm()
            .on_ok(move |_, window, cx| {
                done(window, cx);
                true
            })
    });
}

/// Comme [`confirm_then`], `done` étant appelé sur `view`.
pub fn confirm<T: 'static>(
    question: SharedString,
    accept: SharedString,
    view: WeakEntity<T>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    confirm_as(
        ButtonVariant::Danger,
        question,
        accept,
        view,
        window,
        cx,
        done,
    );
}

/// Comme [`confirm`], avec le style du bouton de confirmation (voir [`confirm_then_as`]).
pub fn confirm_as<T: 'static>(
    variant: ButtonVariant,
    question: SharedString,
    accept: SharedString,
    view: WeakEntity<T>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    confirm_then_as(variant, question, accept, window, cx, move |window, cx| {
        let _ = view.update(cx, |this, cx| done(this, window, cx));
    });
}

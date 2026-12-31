//! Ce qui bouge pour dire qu'un travail est en cours : une icône qui tourne, une autre qui respire.
//!
//! Tout avance par pas, sur la même horloge : douze dessins par seconde au plus, quel que soit le
//! nombre d'indicateurs à l'écran. Aucune fenêtre de l'application n'a le focus : plus rien ne
//! bouge, et plus rien n'est redessiné pour cela.

use std::collections::HashSet;
use std::f32::consts::TAU;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Div, Global, Hsla, ParentElement, Styled, Transformation,
    WindowId, div, percentage,
};
use gpui_base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_component::{Icon, Sizable, Size};

use super::icons::IconName;

/// Pas par seconde.
const RATE: u16 = 12;
/// Un tour d'icône, et une respiration, en secondes.
const TURN: u16 = 1;
pub const BREATH: u16 = 2;

/// Fenêtres qui ont le focus, et si les animations sont arrêtées faute d'une seule.
#[derive(Default)]
struct Focus {
    active: HashSet<WindowId>,
    quiet: bool,
}

impl Global for Focus {}

/// À appeler par chaque fenêtre, à son ouverture et à chaque changement de focus.
pub fn window_changed(window: WindowId, active: bool, cx: &mut App) {
    let open: HashSet<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
    let focus = cx.default_global::<Focus>();
    // Une fenêtre fermée avec le focus ne dit pas qu'elle l'a perdu.
    focus.active.retain(|id| open.contains(id));
    if active {
        focus.active.insert(window);
    } else {
        focus.active.remove(&window);
    }
    let quiet = focus.active.is_empty();
    if std::mem::replace(&mut focus.quiet, quiet) == quiet {
        return;
    }
    if quiet {
        set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
    } else {
        // D'abord permises, puis ce que demande le bureau : sans réponse de lui, elles le restent.
        set_reduce_motion_preference(ReduceMotionPreference::Allow, cx);
        set_reduce_motion_preference(ReduceMotionPreference::System, cx);
    }
}

/// Aucune fenêtre n'a le focus : rien n'est à redessiner pour avancer.
pub fn quiet(cx: &App) -> bool {
    cx.try_global::<Focus>().is_some_and(|focus| focus.quiet)
}

/// Animation sans fin de `seconds`, au pas commun.
pub fn steady(seconds: u16) -> Animation {
    Animation::new(Duration::from_secs(seconds.into()))
        .repeat_synced()
        .with_steps(usize::from(seconds * RATE))
}

/// Force d'une respiration à cet instant du cycle : pleine au début, donc aussi à l'arrêt.
pub fn breath(delta: f32) -> f32 {
    0.7 + 0.3 * (delta * TAU).cos()
}

/// Une icône qui tourne : un travail est en cours.
pub fn turning(icon: Icon) -> Div {
    div().flex_none().child(
        icon.with_animation("rotation", steady(TURN), |icon, delta| {
            icon.transform(Transformation::rotate(percentage(delta)))
        }),
    )
}

/// Une icône qui respire : un travail en cours qui a sa propre icône.
pub fn breathing(icon: Icon, color: Hsla) -> Div {
    div().flex_none().child(icon.with_animation(
        "respiration",
        steady(BREATH),
        move |icon, delta| icon.text_color(color.opacity(breath(delta))),
    ))
}

/// Une icône quelconque : celle du chargement tourne, les autres sont immobiles.
pub fn icon(name: IconName, color: Hsla, size: impl Into<Size>) -> Div {
    let icon = Icon::new(name).with_size(size).text_color(color);
    match name {
        IconName::LoaderCircle => turning(icon),
        _ => div().flex_none().child(icon),
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window, px, size};

    use super::*;

    struct Working;

    impl Render for Working {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            icon(IconName::LoaderCircle, gpui::black(), Size::Small)
        }
    }

    #[gpui::test]
    fn nothing_moves_without_the_focus(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let main = cx.open_window(size(px(100.), px(100.)), |_, _| Working);
        let side = cx.open_window(size(px(100.), px(100.)), |_, _| Working);
        let (main, side) = (main.window_id(), side.window_id());
        let change = |window, active| {
            cx.update(|cx| {
                window_changed(window, active, cx);
                !cx.reduce_motion()
            })
        };
        assert!(change(main, true));
        assert!(!change(main, false), "plus aucune fenêtre n'a le focus");
        // Le panneau d'un nœud dans sa fenêtre compte autant que la fenêtre principale.
        assert!(change(side, true));
        assert!(change(main, true));
        assert!(change(side, false), "la principale l'a encore");
        assert!(!change(main, false));
        assert!(change(main, true));
    }

    #[gpui::test]
    fn the_choice_of_the_desktop_comes_back_with_the_focus(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| Working);
        cx.update(|cx| {
            window_changed(window.window_id(), true, cx);
            assert!(!cx.reduce_motion());
            window_changed(window.window_id(), false, cx);
            window_changed(window.window_id(), true, cx);
            assert!(!cx.reduce_motion());
        });
    }

    #[test]
    fn a_breath_is_full_at_rest_and_never_vanishes() {
        assert!((breath(0.) - 1.).abs() < 1e-5);
        assert!((0..24).all(|step| breath(f32::from(step as u8) / 24.) >= 0.39));
    }
}

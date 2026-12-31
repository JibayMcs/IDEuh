//! Le canevas : un seul élément peint à la main (voir `paint`), et ses gestes.
//!
//! Glisser le fond pour défiler, molette pour zoomer autour du pointeur, clic pour sélectionner
//! (Ctrl ou Maj pour ajouter), Maj-glisser le fond pour un rectangle de sélection, glisser une
//! carte pour la déplacer avec sa sélection, double-clic pour la centrer. F cadre tout, L ramène à la
//! taille de lecture, + et - changent le zoom, Échap abandonne puis désélectionne. En édition : poignée pour tirer un lien, Suppr pour supprimer.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnimationExt, Bounds, Context, CursorStyle, DispatchPhase, Entity, Hitbox, HitboxBehavior,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Role, ScrollEvent, StatefulInteractiveElement,
    Styled, Window, canvas, div, px,
};
use gpui_component::ActiveTheme;

use super::GraphView;
use super::paint::{Drawn, paint};
use super::scene::works;
use super::state::{At, Gesture, Hit};
use crate::ui::i18n::t_with;
use crate::ui::motion;

/// Facteur de zoom par pixel de molette, comme la version Tauri.
const ZOOM_SPEED: f64 = 0.0009;
/// Durée après laquelle toutes les animations du canevas repartent ensemble, en secondes.
const CYCLE: u16 = 6;
/// Pixels d'un cran de molette.
const LINE: Pixels = px(100.);
/// Écart maximal, en pixels, entre deux clics d'un double clic.
const SAME_SPOT: f64 = 4.;

/// Dernier clic posé sur le canevas : ce qu'il visait, et où.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Press {
    hit: Hit,
    at: At,
}

/// Cible d'un double clic. Le clic précédent ne vaut que s'il a eu lieu au même endroit ; dans
/// tous les cas il est oublié, pour qu'un double clic ne vise jamais une ancienne cible.
fn double_target(pressed: &mut Option<Press>, at: At, hit: impl FnOnce(At) -> Hit) -> Hit {
    match pressed.take() {
        Some(press)
            if (press.at.0 - at.0).abs() <= SAME_SPOT && (press.at.1 - at.1).abs() <= SAME_SPOT =>
        {
            press.hit
        }
        _ => hit(at),
    }
}

fn local(position: Point<Pixels>, bounds: Bounds<Pixels>) -> At {
    let at = position - bounds.origin;
    (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)))
}

impl GraphView {
    pub(super) fn canvas(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let painted = view.clone();
        let title = self
            .board
            .as_ref()
            .map(|board| board.graph().title.as_str());
        let name = t_with(
            "native.graphView.canvas",
            &[("title", title.unwrap_or_default())],
        );
        // Rien ne travaille : le canevas ne se redessine que quand il change.
        let clock = self.motion.clone();
        let moves = self.board.as_ref().is_some_and(|board| {
            let mut nodes = board.graph().nodes.iter();
            nodes.any(|node| works(node.state))
        });
        if !moves {
            clock.set(None);
        }
        div()
            .id("canevas-graphe")
            .role(Role::Group)
            .aria_label(name)
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(Self::key_down))
            .map(|area| {
                let drawing = canvas(
                    move |bounds, window, cx| {
                        let size = bounds.size;
                        view.update(cx, |view, cx| {
                            // La barre se répartit d'après cette largeur, déjà dessinée.
                            if view.area.size.width != bounds.size.width {
                                let view = cx.weak_entity();
                                cx.defer(move |cx| {
                                    let _ = view.update(cx, |_, cx| cx.notify());
                                });
                            }
                            if view.area != bounds {
                                view.area = bounds;
                                // Le panneau flottant se place d'après le canevas.
                                if view.panel.is_some() {
                                    cx.defer(|cx| cx.refresh_windows());
                                }
                            }
                            if let Some(board) = &mut view.board {
                                let (w, h) = (f32::from(size.width), f32::from(size.height));
                                let before = board.camera();
                                board.set_text_size(f64::from(f32::from(cx.theme().font_size)));
                                board.resize((f64::from(w), f64::from(h)));
                                // La barre de zoom est déjà dessinée, avec l'ancienne valeur.
                                if board.camera() != before {
                                    let view = cx.weak_entity();
                                    cx.defer(move |cx| {
                                        let _ = view.update(cx, |_, cx| cx.notify());
                                    });
                                }
                            }
                        });
                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                    },
                    move |bounds, hitbox, window, cx| {
                        let cursor = painted.read(cx).cursor(bounds, &hitbox, window);
                        window.set_cursor_style(cursor, &hitbox);
                        listen(&painted, bounds, &hitbox, window);
                        painted.update(cx, |view, cx| view.paint(bounds, window, cx));
                    },
                )
                .size_full();
                if !moves {
                    return area.child(drawing);
                }
                area.child(drawing.with_animation(
                    "travail-en-cours",
                    motion::steady(CYCLE),
                    move |drawing, delta| {
                        clock.set(Some(f64::from(delta) * f64::from(CYCLE)));
                        drawing
                    },
                ))
            })
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        let drawn = Drawn {
            board,
            texts: &self.texts,
            activity: &self.activity,
            thumbs: &self.thumbs,
            wraps: &self.wraps,
            hovered: self.hovered_card.as_deref(),
            motion: self.motion.get().filter(|_| !cx.reduce_motion()),
        };
        let missing = paint(&drawn, bounds, window, cx);
        self.load_thumbs(missing, cx);
    }

    fn cursor(&self, bounds: Bounds<Pixels>, hitbox: &Hitbox, window: &Window) -> CursorStyle {
        let Some(board) = &self.board else {
            return CursorStyle::Arrow;
        };
        match board.gesture() {
            Some(Gesture::Pan { .. } | Gesture::Cards { .. }) => return CursorStyle::ClosedHand,
            Some(Gesture::Band { .. } | Gesture::Link { .. } | Gesture::Entry { .. }) => {
                return CursorStyle::Crosshair;
            }
            Some(Gesture::Size { .. }) => return CursorStyle::ResizeUpLeftDownRight,
            None => {}
        }
        if !hitbox.is_hovered(window) {
            return CursorStyle::Arrow;
        }
        match board.hit(local(window.mouse_position(), bounds)) {
            Hit::Handle(_) | Hit::Entry(_) => CursorStyle::Crosshair,
            Hit::Grip(_) => CursorStyle::ResizeUpLeftDownRight,
            Hit::Nothing => CursorStyle::OpenHand,
            _ => CursorStyle::PointingHand,
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &mut self.board else { return };
        self.pressed = None;
        let key = &event.keystroke;
        let plain = !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform;
        match key.key.as_str() {
            "f" if plain => board.fit(),
            "l" if plain => board.read(),
            "+" | "=" if plain => board.zoom_step(true),
            "-" if plain => board.zoom_step(false),
            "a" if key.modifiers.control && !key.modifiers.alt && !key.modifiers.shift => {
                board.select_all();
            }
            "escape" => {
                if board.abort() {
                    self.catch_up(cx);
                } else {
                    board.select(Vec::new());
                }
            }
            "delete" | "backspace" if plain => self.delete_selection(window, cx),
            "z" if (key.modifiers.control || key.modifiers.platform)
                && !key.modifiers.alt
                && !key.modifiers.shift =>
            {
                self.undo(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        at: At,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = &mut self.board else { return };
        if event.click_count == 2 {
            // Le premier clic a pu ouvrir le panneau du nœud, et donc déplacer le graphe.
            match double_target(&mut self.pressed, at, |at| board.hit(at)) {
                Hit::Thumb(node, rank) => {
                    let item = board.media(&node).get(rank).map(|item| item.id);
                    if let Some(item) = item {
                        self.show_media(node, item, window, cx);
                    }
                }
                Hit::Card(id) => board.center_on(&id),
                // Le second clic compte aussi : deux clics rapides ne changent rien.
                Hit::Fold(id) => board.toggle_fold(&id),
                _ => {}
            }
            cx.notify();
            return;
        }
        let keys = event.modifiers;
        let toggle = keys.control || keys.platform || keys.shift;
        self.pressed = Some(Press {
            hit: board.hit(at),
            at,
        });
        board.press(at, toggle, keys.shift);
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, at: At, cx: &mut Context<Self>) {
        // Bouton relâché hors de la fenêtre : le geste s'arrête où il en était.
        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_up(at, cx);
        } else if self.board.as_mut().is_some_and(|board| board.drag(at)) {
            self.pressed = None;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, at: At, cx: &mut Context<Self>) {
        self.change(|board| board.release(at), cx);
        self.catch_up(cx);
    }

    fn wheel(&mut self, event: &ScrollEvent, at: At, cx: &mut Context<Self>) {
        let delta = f64::from(f32::from(event.delta.pixel_delta(LINE).y));
        // La vue a bougé : le clic d'avant ne vise plus ce qu'il visait.
        self.pressed = None;
        if let Some(board) = &mut self.board {
            board.zoom((delta * ZOOM_SPEED).exp(), at);
            cx.notify();
        }
    }

    fn dragging(&self) -> bool {
        self.board.as_ref().is_some_and(|b| b.gesture().is_some())
    }
}

/// Branche la souris. Un geste en cours est suivi même hors du canevas.
fn listen(view: &Entity<GraphView>, bounds: Bounds<Pixels>, hitbox: &Hitbox, window: &mut Window) {
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && area.is_hovered(window)
        {
            entity.update(cx, |view, cx| {
                view.focus.clone().focus(window, cx);
                view.mouse_down(event, local(event.position, bounds), window, cx);
            });
        }
    });
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        if entity.read(cx).dragging() {
            let at = local(event.position, bounds);
            entity.update(cx, |view, cx| view.mouse_move(event, at, cx));
        } else {
            let inside = area.is_hovered(window);
            // Le pointeur change au-dessus d'une carte, d'une poignée ou d'un lien.
            let (cursor, hint, card) = if inside {
                let (view, at) = (entity.read(cx), local(event.position, bounds));
                let card = view.board.as_ref().and_then(|board| board.card_at(at));
                (
                    Some(view.cursor(bounds, &area, window)),
                    view.link_hint(at),
                    card,
                )
            } else {
                Default::default()
            };
            let view = entity.read(cx);
            if view.hovered != cursor || view.hint != hint || view.hovered_card != card {
                entity.update(cx, |view, cx| {
                    view.hovered = cursor;
                    view.hint = hint;
                    view.hovered_card = card;
                    cx.notify();
                });
            }
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && entity.read(cx).dragging()
        {
            let at = local(event.position, bounds);
            entity.update(cx, |view, cx| view.mouse_up(at, cx));
        }
    });
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && area.should_handle_scroll(window) {
            let at = local(event.position, bounds);
            entity.update(cx, |view, cx| view.wheel(event, at, cx));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str) -> Hit {
        Hit::Card(id.into())
    }

    #[test]
    fn a_double_click_aims_at_the_first_click_only_on_the_same_spot() {
        // Même endroit : la cible du premier clic, qui a pu ouvrir un panneau et bouger le graphe.
        let mut pressed = Some(Press {
            hit: card("a"),
            at: (10., 10.),
        });
        assert_eq!(
            double_target(&mut pressed, (11., 10.), |_| Hit::Nothing),
            card("a")
        );
        assert_eq!(pressed, None, "le clic est oublié");

        // Un autre endroit : ce qui est sous le pointeur, jamais l'ancien clic.
        let mut pressed = Some(Press {
            hit: card("a"),
            at: (10., 10.),
        });
        assert_eq!(
            double_target(&mut pressed, (300., 200.), |_| card("b")),
            card("b")
        );
        assert_eq!(pressed, None);
    }

    #[test]
    fn nothing_remembered_means_what_is_under_the_pointer() {
        let mut pressed = None;
        assert_eq!(
            double_target(&mut pressed, (5., 5.), |_| card("c")),
            card("c")
        );
        assert_eq!(pressed, None);
    }
}

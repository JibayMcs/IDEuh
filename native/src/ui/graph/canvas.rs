//! Le canevas : un seul élément peint à la main (voir `paint`), et ses gestes.
//!
//! Glisser le fond pour défiler, molette pour zoomer autour du pointeur, clic pour sélectionner
//! (Ctrl ou Maj pour ajouter), Maj-glisser le fond pour un rectangle de sélection, glisser une
//! carte pour la déplacer avec sa sélection, double-clic pour la centrer. F cadre tout, Échap
//! abandonne puis désélectionne. En édition : poignée pour tirer un lien, Suppr pour supprimer.

use gpui::{
    Bounds, Context, CursorStyle, DispatchPhase, Entity, Hitbox, HitboxBehavior,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, ScrollEvent, Styled, Window, canvas, div, px,
};

use super::GraphView;
use super::paint::{Drawn, paint};
use super::state::{At, Gesture, Hit};

/// Facteur de zoom par pixel de molette, comme la version Tauri.
const ZOOM_SPEED: f64 = 0.0009;
/// Pixels d'un cran de molette.
const LINE: Pixels = px(100.);

fn local(position: Point<Pixels>, bounds: Bounds<Pixels>) -> At {
    let at = position - bounds.origin;
    (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)))
}

impl GraphView {
    pub(super) fn canvas(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let painted = view.clone();
        div()
            .id("canevas-graphe")
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(Self::key_down))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let size = bounds.size;
                        view.update(cx, |view, cx| {
                            if view.area != bounds {
                                view.area = bounds;
                                // Le panneau flottant se place d'après le canevas.
                                if view.panel.is_some() {
                                    cx.defer(|cx| cx.refresh_windows());
                                }
                            }
                            if let Some(board) = &mut view.board {
                                let (w, h) = (f32::from(size.width), f32::from(size.height));
                                board.resize((f64::from(w), f64::from(h)));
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
                .size_full(),
            )
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        let drawn = Drawn {
            board,
            texts: &self.texts,
            activity: &self.activity,
            thumbs: &self.thumbs,
            wraps: &self.wraps,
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
            Some(Gesture::Band { .. } | Gesture::Link { .. }) => return CursorStyle::Crosshair,
            Some(Gesture::Size { .. }) => return CursorStyle::ResizeUpLeftDownRight,
            None => {}
        }
        if !hitbox.is_hovered(window) {
            return CursorStyle::Arrow;
        }
        match board.hit(local(window.mouse_position(), bounds)) {
            Hit::Handle(_) => CursorStyle::Crosshair,
            Hit::Grip(_) => CursorStyle::ResizeUpLeftDownRight,
            Hit::Nothing => CursorStyle::OpenHand,
            _ => CursorStyle::PointingHand,
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &mut self.board else { return };
        let key = &event.keystroke;
        let plain = !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform;
        match key.key.as_str() {
            "f" if plain => board.fit(),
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
            match board.hit(at) {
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
        board.press(at, toggle, keys.shift);
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, at: At, cx: &mut Context<Self>) {
        // Bouton relâché hors de la fenêtre : le geste s'arrête où il en était.
        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_up(at, cx);
        } else if self.board.as_mut().is_some_and(|board| board.drag(at)) {
            cx.notify();
        }
    }

    fn mouse_up(&mut self, at: At, cx: &mut Context<Self>) {
        self.change(|board| board.release(at), cx);
        self.catch_up(cx);
    }

    fn wheel(&mut self, event: &ScrollEvent, at: At, cx: &mut Context<Self>) {
        let delta = f64::from(f32::from(event.delta.pixel_delta(LINE).y));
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
        } else if area.is_hovered(window) {
            // Le pointeur change au-dessus d'une carte, d'une poignée ou d'un lien.
            let cursor = entity.read(cx).cursor(bounds, &area, window);
            let hint = entity.read(cx).link_hint(local(event.position, bounds));
            entity.update(cx, |view, cx| {
                if view.hovered != Some(cursor) || view.hint != hint {
                    view.hovered = Some(cursor);
                    view.hint = hint;
                    cx.notify();
                }
            });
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

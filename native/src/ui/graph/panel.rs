//! Où s'affiche le panneau du nœud sélectionné : ancré à droite du canevas, flottant à côté de son
//! nœud, ou dans sa propre fenêtre. Le choix et la taille du panneau flottant sont communs à tous
//! les graphes, et gardés.

use std::path::PathBuf;

use gpui::{
    App, AppContext, Bounds, Context, DragMoveEvent, Empty, Entity, EntityId, Global,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Size,
    StatefulInteractiveElement, Styled, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, px, size,
};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Root};

use super::GraphView;
use super::view::{self, PanelPrefs};
use crate::app::saver::Saver;
use crate::ui::i18n::t;
use crate::ui::node::{Draft, NodePanel, NodeWindow};

/// Écart entre le panneau flottant et son nœud, et avec les bords du canevas.
const GAP: Pixels = px(12.);
const MARGIN: Pixels = px(8.);
/// Taille de la fenêtre à part.
const WINDOW: (f32, f32) = (560., 780.);

/// Place du panneau, commune aux graphes ouverts.
#[derive(Default)]
pub struct PanelState {
    prefs: PanelPrefs,
    saver: Option<Saver<PanelPrefs>>,
}

impl Global for PanelState {}

impl PanelState {
    pub fn prefs(cx: &App) -> PanelPrefs {
        cx.try_global::<Self>()
            .map(|state| state.prefs)
            .unwrap_or_default()
    }

    /// Réglages relus par le premier graphe ouvert ; les suivants gardent ceux en cours.
    pub fn start(file: PathBuf, prefs: PanelPrefs, cx: &mut App) {
        let state = cx.default_global::<Self>();
        if state.saver.is_none() {
            // Bornés : le fichier a pu être modifié à la main.
            state.prefs = prefs.resized(prefs.w, prefs.h);
            state.saver = Some(Saver::new("panneau du nœud", move |prefs| {
                view::write(&file, &prefs)
            }));
        }
    }

    fn set(prefs: PanelPrefs, cx: &mut App) {
        let state = cx.default_global::<Self>();
        if state.prefs != prefs {
            state.prefs = prefs;
            if let Some(saver) = &state.saver {
                saver.save(prefs);
            }
        }
    }
}

/// Fenêtre à part du panneau.
pub struct Detached {
    /// `None` pendant son ouverture.
    pub window: Option<WindowHandle<Root>>,
    pub view: Option<WeakEntity<NodeWindow>>,
}

/// Coin du panneau flottant, tiré à la souris.
struct PanelGrip;

/// Place du panneau flottant dans un canevas de taille `area` : à droite du nœud, sinon à gauche,
/// sinon contre le bord droit. Toujours en entier dans le canevas.
fn placed(card: Bounds<Pixels>, wanted: Size<Pixels>, area: Size<Pixels>) -> Bounds<Pixels> {
    let fits = |wanted: Pixels, room: Pixels| wanted.min(room - MARGIN * 2.).max(px(0.));
    let (w, h) = (
        fits(wanted.width, area.width),
        fits(wanted.height, area.height),
    );
    let (last_x, last_y) = (area.width - w - MARGIN, area.height - h - MARGIN);
    let (right, left) = (card.right() + GAP, card.left() - GAP - w);
    let x = if right <= last_x {
        right.max(MARGIN)
    } else if left >= MARGIN {
        left.min(last_x)
    } else {
        last_x
    };
    let y = card.top().min(last_y).max(MARGIN);
    Bounds::new(point(x, y), size(w, h))
}

impl GraphView {
    /// Place du panneau flottant dans le canevas ; `None` quand rien n'est à montrer.
    fn floating_place(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let board = self.board.as_ref()?;
        let prefs = PanelState::prefs(cx);
        let node = self.panel.as_ref()?.read(cx).node_id();
        let card = board.cards().iter().find(|card| card.id == node)?;
        let camera = board.camera()?;
        #[allow(clippy::cast_possible_truncation)]
        let pixels = |v: f64| px(v as f32);
        let (x, y) = camera.to_screen((card.x, card.y));
        let card = Bounds::new(
            point(pixels(x), pixels(y)),
            size(pixels(card.w * camera.zoom), pixels(card.h * camera.zoom)),
        );
        let place = placed(card, size(px(prefs.w), px(prefs.h)), self.area.size);
        Some(match self.resizing {
            // Tiré par son coin : l'autre ne bouge pas.
            Some(start) => Bounds::new(start.origin, size(px(prefs.w), px(prefs.h))),
            None => place,
        })
    }

    /// Le panneau à côté de son nœud, par-dessus le canevas.
    pub(super) fn floating(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !cx.has_active_drag() {
            self.resizing = None;
        }
        if !PanelState::prefs(cx).floating {
            return None;
        }
        let panel = self.panel.clone()?;
        let place = self.floating_place(cx)?;
        let theme = cx.theme();
        let grip = div()
            .id("taille-panneau")
            .absolute()
            .right_0()
            .bottom_0()
            .size(px(14.))
            .cursor_nwse_resize()
            .tooltip(|window, cx| Tooltip::new(t("orchestrator.panel.resize")).build(window, cx))
            .on_drag(PanelGrip, |_, _, _, cx| cx.new(|_| Empty))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, event: &gpui::MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        let default = PanelPrefs::default();
                        let prefs = PanelState::prefs(cx).resized(default.w, default.h);
                        PanelState::set(prefs, cx);
                        cx.notify();
                    }
                }),
            );
        Some(
            div()
                .id("panneau-flottant")
                .absolute()
                .left(place.left())
                .top(place.top())
                .w(place.size.width)
                .h(place.size.height)
                .occlude()
                .overflow_hidden()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .shadow_lg()
                .on_drag_move(cx.listener(Self::resize_panel))
                .child(panel)
                .child(grip),
        )
    }

    fn resize_panel(
        &mut self,
        event: &DragMoveEvent<PanelGrip>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.resizing.or_else(|| self.floating_place(cx)) else {
            return;
        };
        self.resizing = Some(place);
        let corner = event.event.position - self.area.origin - place.origin;
        // Pas au-delà du canevas : le coin y serait hors d'atteinte.
        let room = self.area.size;
        let w = corner.x.min(room.width - place.left() - MARGIN);
        let h = corner.y.min(room.height - place.top() - MARGIN);
        let prefs = PanelState::prefs(cx).resized(f32::from(w), f32::from(h));
        PanelState::set(prefs, cx);
        cx.notify();
    }

    /// Fait flotter le panneau près du nœud, ou l'ancre à droite.
    pub(in crate::ui) fn set_floating(&mut self, floating: bool, cx: &mut Context<Self>) {
        let prefs = PanelState::prefs(cx);
        PanelState::set(PanelPrefs { floating, ..prefs }, cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Fenêtre à part
    // -----------------------------------------------------------------------

    /// Ouvre le panneau d'un nœud dans sa propre fenêtre.
    pub(in crate::ui) fn detach(&mut self, node: String, cx: &mut Context<Self>) {
        if let Some(detached) = &self.detached {
            if let Some(window) = detached.window {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
            return;
        }
        self.keep_draft(self.panel.clone(), cx);
        self.detached = Some(Detached {
            window: None,
            view: None,
        });
        cx.notify();
        let (w, h) = WINDOW;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(w), px(h)),
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(320.))),
            titlebar: Some(TitlebarOptions {
                title: Some("IDEuh".into()),
                ..Default::default()
            }),
            app_id: Some(format!("{}.native", ideuh_core::core::APP_ID)),
            ..Default::default()
        };
        let (view, workspace, main) = (cx.entity(), self.workspace.clone(), self.window);
        // Différée : la fenêtre se construit en lisant cette vue.
        cx.defer(move |cx| {
            let weak = view.downgrade();
            let opening = cx.open_window(options, move |window, cx| {
                let content =
                    cx.new(|cx| NodeWindow::new(workspace, &view, main, node, window, cx));
                view.update(cx, |view, _| {
                    if let Some(detached) = &mut view.detached {
                        detached.view = Some(content.downgrade());
                    }
                });
                cx.new(|cx| Root::new(content, window, cx))
            });
            cx.spawn(async move |cx| {
                let opened = opening.await;
                let _ = weak.update(cx, |view, cx| view.window_opened(opened, cx));
            })
            .detach();
        });
    }

    fn window_opened(&mut self, opened: gpui::Result<WindowHandle<Root>>, cx: &mut Context<Self>) {
        match (opened, &mut self.detached) {
            (Ok(window), Some(detached)) => detached.window = Some(window),
            // Graphe fermé pendant l'ouverture.
            (Ok(window), None) => remove(window, cx),
            (Err(error), _) => {
                self.detached = None;
                self.show(Notification::error(error.to_string()), cx);
            }
        }
        cx.notify();
    }

    /// Ferme la fenêtre à part ; le panneau revient dans le graphe.
    pub(in crate::ui) fn close_window(&mut self, cx: &mut Context<Self>) {
        self.keep_draft(self.detached_panel(cx), cx);
        if let Some(detached) = self.detached.take() {
            if let Some(window) = detached.window {
                remove(window, cx);
            }
            cx.notify();
        }
    }

    /// « Remettre dans le graphe » : le nœud y est sélectionné.
    pub(in crate::ui) fn attach(&mut self, node: String, cx: &mut Context<Self>) {
        self.select(vec![node], cx);
        self.close_window(cx);
        self.raise(cx);
    }

    /// La fenêtre à part `closed` a été fermée, avec cette saisie. Sans effet si le graphe l'a
    /// fermée lui-même : il a déjà repris la saisie, et une autre a pu s'ouvrir depuis.
    pub(in crate::ui) fn window_closed(
        &mut self,
        closed: EntityId,
        draft: Option<Draft>,
        cx: &mut Context<Self>,
    ) {
        let view = self.detached.as_ref().and_then(|d| d.view.as_ref());
        if view.is_some_and(|view| view.entity_id() == closed) {
            self.detached = None;
            self.moving = draft.or(self.moving.take());
            cx.notify();
        }
    }

    /// Panneau de la fenêtre à part.
    pub(super) fn detached_panel(&self, cx: &App) -> Option<Entity<NodePanel>> {
        let content = self.detached.as_ref()?.view.as_ref()?.upgrade()?;
        content.read(cx).panel().cloned()
    }

    /// Garde la saisie d'un panneau qui va être remplacé.
    fn keep_draft(&mut self, panel: Option<Entity<NodePanel>>, cx: &App) {
        if let Some(panel) = panel {
            self.moving = Some(panel.read(cx).draft(cx));
        }
    }

    /// Met la fenêtre du projet au premier plan.
    pub(in crate::ui) fn raise(&self, cx: &mut Context<Self>) {
        let window = self.window;
        cx.defer(move |cx| {
            // Fenêtre déjà fermée : rien à montrer.
            let _ = window.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// Contenu de la fenêtre à part, une fois ouverte.
    #[cfg(all(test, unix))]
    pub(super) fn node_window(&self) -> Option<(WindowHandle<Root>, gpui::Entity<NodeWindow>)> {
        let detached = self.detached.as_ref()?;
        Some((detached.window?, detached.view.as_ref()?.upgrade()?))
    }
}

/// Différé : la fenêtre peut être celle d'où vient l'appel.
fn remove(window: WindowHandle<Root>, cx: &mut App) {
    cx.defer(move |cx| {
        // Déjà fermée : c'est ce qu'on voulait.
        let _ = window.update(cx, |_, window, _| window.remove_window());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_floating_panel_stays_beside_its_node_and_inside_the_canvas() {
        let area = size(px(1000.), px(700.));
        let wanted = size(px(440.), px(480.));
        let card = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), size(px(236.), px(88.)));
        let at = |x, y| placed(card(x, y), wanted, area);
        assert_eq!(at(100., 50.).origin, point(px(348.), px(50.)));
        // Pas de place à droite : à gauche.
        assert_eq!(at(700., 50.).origin, point(px(248.), px(50.)));
        // Ni d'un côté ni de l'autre : contre le bord.
        assert_eq!(at(400., 50.).origin.x, px(552.));
        // Nœud sorti de l'écran, ou canevas trop petit.
        for place in [at(-900., -900.), at(5000., 5000.)] {
            assert!(place.left() >= MARGIN && place.top() >= MARGIN);
            assert!(place.right() <= area.width && place.bottom() <= area.height);
        }
        let small = placed(card(0., 0.), wanted, size(px(300.), px(200.)));
        assert_eq!(small.size, size(px(284.), px(184.)));
    }
}

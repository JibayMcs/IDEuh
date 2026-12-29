//! Calculs de la caméra du canevas, sans état ni affichage : cadrer l'ensemble, se placer à la
//! taille de lecture autour d'une carte, garder sa place quand le canevas change de taille.
//!
//! Le monde est mesuré à la taille de texte par défaut : à un zoom de 1, le titre d'une carte fait
//! 13 pixels.

use ideuh_core::graph_model::selection::Rect;
use serde::{Deserialize, Serialize};

pub type At = (f64, f64);

pub const ZOOM_MIN: f64 = 0.2;
/// Borne basse de « Tout voir » : un graphe large s'y réduit jusqu'à ses silhouettes, et ne sort
/// pas de l'écran. Le zoom d'ouverture, lui, reste à la taille de lecture.
pub const FIT_MIN: f64 = 0.05;
pub const ZOOM_MAX: f64 = 2.;
/// Corps du titre d'une carte, et taille par défaut du texte de l'interface.
pub const TITLE_SIZE: f64 = 13.;
/// Taille à l'écran sous laquelle un titre n'est pas jugé lisible à l'ouverture. Elle ne limite pas
/// le zoom choisi à la main.
const READABLE: f64 = 12.;
/// Marge laissée autour du graphe, et ce que la barre de zoom prend en plus en bas.
const MARGIN: f64 = 40.;
const BAR: f64 = 24.;
/// Marge autour d'une carte ramenée à l'écran.
const NEAR: f64 = 16.;

/// Position et zoom de la vue : écran = (x, y) + monde * zoom.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// Zoom de lecture pour cette taille de texte : 1 à 13 pixels.
pub fn read_zoom(text: f64) -> f64 {
    (text / TITLE_SIZE).clamp(READABLE / TITLE_SIZE, ZOOM_MAX)
}

/// Plus petit zoom où un titre se lit, pour cette taille de texte.
pub fn readable_zoom(text: f64) -> f64 {
    (text / TITLE_SIZE).clamp(1., ZOOM_MAX) * READABLE / TITLE_SIZE
}

/// Longueur utile d'un côté du canevas ; tout le côté quand les marges n'en laisseraient rien.
fn room(length: f64, start: f64, end: f64) -> At {
    if length - start - end < length / 2. {
        (0., length)
    } else {
        (start, length - end)
    }
}

/// Partie du canevas où placer le graphe.
fn frame(size: At, margin: f64) -> (At, At) {
    (
        room(size.0, margin, margin),
        room(size.1, margin, margin + BAR),
    )
}

/// Décalage, sur un axe, qui met `target` au milieu de `room` sans montrer de vide au-delà du
/// graphe `world` ; un graphe qui tient est centré.
fn placed(target: At, world: At, room: At, zoom: f64) -> f64 {
    let middle = |(a, b): At| (room.0 + room.1 - (a + b) * zoom) / 2.;
    let space = room.1 - room.0;
    if (world.1 - world.0) * zoom <= space {
        return middle(world);
    }
    let wanted = if (target.1 - target.0) * zoom > space {
        // Plus grande que la place : son début d'abord.
        room.0 - target.0 * zoom
    } else {
        middle(target)
    };
    let (first, last) = (room.0 - world.0 * zoom, room.1 - world.1 * zoom);
    wanted.clamp(last, first)
}

/// Plus petit déplacement, sur un axe, qui met `target` (à l'écran) dans `room`.
fn nudge(target: At, room: At) -> f64 {
    if target.0 < room.0 || target.1 - target.0 > room.1 - room.0 {
        room.0 - target.0
    } else {
        (room.1 - target.1).min(0.)
    }
}

impl Camera {
    pub fn to_screen(self, (x, y): At) -> At {
        (self.x + x * self.zoom, self.y + y * self.zoom)
    }

    pub fn to_world(self, (x, y): At) -> At {
        ((x - self.x) / self.zoom, (y - self.y) / self.zoom)
    }

    /// Tout le graphe `world`, sans dépasser le zoom `max`.
    pub fn overall(world: Rect, size: At, max: f64) -> Self {
        let (across, down) = frame(size, MARGIN);
        let width = (world.x2 - world.x1).max(1.);
        let height = (world.y2 - world.y1).max(1.);
        let zoom = ((across.1 - across.0) / width)
            .min((down.1 - down.0) / height)
            .clamp(FIT_MIN, max.max(FIT_MIN));
        // Au milieu même quand le plus petit zoom ne suffit pas à tout montrer.
        Self {
            x: (across.0 + across.1 - (world.x1 + world.x2) * zoom) / 2.,
            y: (down.0 + down.1 - (world.y1 + world.y2) * zoom) / 2.,
            zoom,
        }
    }

    /// La carte `target` au milieu, à ce zoom ; près du bord du graphe, c'est lui qui se cale.
    pub fn around(target: Rect, world: Rect, size: At, zoom: f64) -> Self {
        let (across, down) = frame(size, MARGIN);
        Self {
            x: placed((target.x1, target.x2), (world.x1, world.x2), across, zoom),
            y: placed((target.y1, target.y2), (world.y1, world.y2), down, zoom),
            zoom,
        }
    }

    /// Première vue d'un graphe : l'ensemble si ses titres se lisent, sinon `target` à la taille de
    /// lecture.
    pub fn opening(target: Rect, world: Rect, size: At, text: f64) -> Self {
        let read = read_zoom(text);
        let all = Self::overall(world, size, read);
        if all.zoom >= readable_zoom(text) {
            all
        } else {
            Self::around(target, world, size, read)
        }
    }

    /// Zoom qui laisse immobile le point `at` de l'écran. Un zoom déjà plus petit que `ZOOM_MIN`
    /// (après « Tout voir ») ne saute pas à `ZOOM_MIN` : il reste son plancher.
    pub fn zoomed(self, factor: f64, at: At) -> Self {
        let floor = ZOOM_MIN.min(self.zoom);
        let zoom = (self.zoom * factor).clamp(floor, ZOOM_MAX);
        let (x, y) = self.to_world(at);
        Self {
            x: at.0 - x * zoom,
            y: at.1 - y * zoom,
            zoom,
        }
    }

    /// Un cran de plus ou de moins, en dixièmes ronds, autour du milieu du canevas.
    pub fn stepped(self, more: bool, size: At) -> Self {
        let by = if more { 1. } else { -1. };
        let zoom = (self.zoom * 10. + by).round() / 10.;
        self.zoomed(zoom / self.zoom, (size.0 / 2., size.1 / 2.))
    }

    /// Le canevas passe de `before` à `after` : le même point du monde reste au milieu.
    pub fn resized(self, before: At, after: At) -> Self {
        Self {
            x: self.x + (after.0 - before.0) / 2.,
            y: self.y + (after.1 - before.1) / 2.,
            ..self
        }
    }

    /// Le plus petit déplacement qui montre `target` en entier ; aucun si elle l'est déjà.
    pub fn showing(self, target: Rect, size: At) -> Self {
        let (across, down) = frame(size, NEAR);
        let (from, to) = (
            self.to_screen((target.x1, target.y1)),
            self.to_screen((target.x2, target.y2)),
        );
        Self {
            x: self.x + nudge((from.0, to.0), across),
            y: self.y + nudge((from.1, to.1), down),
            ..self
        }
    }

    /// Partie du monde montrée par un canevas de cette taille.
    pub fn view(self, size: At) -> Rect {
        let ((x1, y1), (x2, y2)) = (self.to_world((0., 0.)), self.to_world(size));
        Rect { x1, y1, x2, y2 }
    }
}

pub fn touches(a: Rect, b: Rect) -> bool {
    a.x1 < b.x2 && a.x2 > b.x1 && a.y1 < b.y2 && a.y2 > b.y1
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: At = (1160., 658.);
    /// Vingt colonnes de dix cartes.
    const HUGE: Rect = Rect {
        x1: 0.,
        y1: 0.,
        x2: 6400.,
        y2: 1080.,
    };

    fn card(x: f64, y: f64) -> Rect {
        Rect {
            x1: x,
            y1: y,
            x2: x + 236.,
            y2: y + 88.,
        }
    }

    /// `card` est en entier à l'écran.
    fn whole(camera: Camera, card: Rect, size: At) -> bool {
        let view = camera.view(size);
        view.x1 <= card.x1 && view.x2 >= card.x2 && view.y1 <= card.y1 && view.y2 >= card.y2
    }

    fn near(a: At, b: At) -> bool {
        (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
    }

    #[test]
    fn a_small_graph_opens_whole_and_a_large_one_at_reading_size() {
        let small = Rect {
            x1: 0.,
            y1: 0.,
            x2: 900.,
            y2: 300.,
        };
        let camera = Camera::opening(card(0., 0.), small, SIZE, 13.);
        assert_eq!(camera.zoom, 1.);
        assert!(whole(camera, small, SIZE));

        let target = card(3000., 500.);
        let camera = Camera::opening(target, HUGE, SIZE, 13.);
        assert_eq!(camera.zoom, 1.);
        assert!(whole(camera, target, SIZE));
        // Au milieu de la largeur.
        assert_eq!(camera.to_screen((3118., 0.)).0, SIZE.0 / 2.);
    }

    #[test]
    fn the_whole_graph_is_kept_while_its_titles_are_readable() {
        // Le titre fait 12 pixels juste au seuil.
        for (width, whole_graph) in [(1169., true), (1171., false)] {
            let world = Rect {
                x1: 0.,
                y1: 0.,
                x2: width,
                y2: 200.,
            };
            let camera = Camera::opening(card(0., 0.), world, SIZE, 13.);
            assert_eq!(whole(camera, world, SIZE), whole_graph, "{width}");
            assert!(camera.zoom * TITLE_SIZE >= 12. - 1e-9);
        }
    }

    #[test]
    fn tout_voir_shows_a_200_node_graph_whole() {
        // Vingt colonnes de dix cartes : la largeur impose un zoom sous 0,2.
        let camera = Camera::overall(HUGE, SIZE, 1.);
        assert!(
            camera.zoom < ZOOM_MIN && camera.zoom >= FIT_MIN,
            "{camera:?}"
        );
        assert!(whole(camera, HUGE, SIZE));
        let view = camera.view(SIZE);
        let (left, right) = (view.x1 - HUGE.x1, HUGE.x2 - view.x2);
        assert!((left - right).abs() < 1e-6, "centré : {left} {right}");
        // Un graphe encore plus large : la borne tient, et le graphe déborde sans quitter le centre.
        let wider = Rect {
            x2: 200_000.,
            ..HUGE
        };
        let camera = Camera::overall(wider, SIZE, 1.);
        assert_eq!(camera.zoom, FIT_MIN);
        assert!(!whole(camera, wider, SIZE));
        // Le zoom d'ouverture ne change pas : un graphe qui n'a pas de titre lisible se cadre
        // autour de sa cible, à la taille de lecture.
        assert_eq!(Camera::opening(card(3000., 500.), HUGE, SIZE, 13.).zoom, 1.);
    }

    #[test]
    fn zooming_keeps_the_fit_floor_and_the_usual_minimum() {
        let fitted = Camera {
            x: 0.,
            y: 0.,
            zoom: 0.1,
        };
        assert_eq!(fitted.zoomed(0.5, (0., 0.)).zoom, 0.1);
        assert!((fitted.zoomed(2., (0., 0.)).zoom - 0.2).abs() < 1e-9);
        let usual = Camera {
            zoom: ZOOM_MIN,
            ..fitted
        };
        assert_eq!(usual.zoomed(0.1, (0., 0.)).zoom, ZOOM_MIN);
    }

    #[test]
    fn the_reading_size_follows_the_text_size() {
        assert_eq!(read_zoom(13.), 1.);
        assert!((read_zoom(20.) * TITLE_SIZE - 20.).abs() < 1e-9);
        // Petit texte : le titre reste lisible.
        assert!((read_zoom(10.) * TITLE_SIZE - 12.).abs() < 1e-9);
        assert_eq!(read_zoom(200.), ZOOM_MAX);
    }

    #[test]
    fn no_void_is_shown_beyond_the_graph() {
        for (target, screen) in [
            (card(0., 500.), (40., None)),
            (card(6164., 500.), (SIZE.0 - 40. - 236., None)),
            (card(3000., 0.), (SIZE.0 / 2. - 118., Some(40.))),
        ] {
            let camera = Camera::around(target, HUGE, SIZE, 1.);
            let at = camera.to_screen((target.x1, target.y1));
            assert_eq!(at.0, screen.0);
            assert!(screen.1.is_none_or(|y| y == at.1), "{at:?}");
            assert!(whole(camera, target, SIZE));
        }
    }

    #[test]
    fn a_card_larger_than_the_canvas_shows_its_start() {
        let size = (180., 120.);
        let target = card(3000., 500.);
        let camera = Camera::around(target, HUGE, size, 1.);
        assert_eq!(camera.to_screen((target.x1, 0.)).0, MARGIN);
        let shown = Camera {
            x: 0.,
            y: 0.,
            zoom: 1.,
        };
        assert_eq!(shown.showing(target, size).to_screen((3000., 0.)).0, NEAR);
    }

    #[test]
    fn a_point_or_a_tiny_canvas_never_breaks_the_camera() {
        let nothing = Rect {
            x1: 0.,
            y1: 0.,
            x2: 0.,
            y2: 0.,
        };
        for size in [(1., 1.), SIZE] {
            for world in [nothing, HUGE] {
                let camera = Camera::opening(nothing, world, size, 13.);
                let sane = |v: f64| v.is_finite();
                assert!(sane(camera.x) && sane(camera.y), "{camera:?}");
                assert!((ZOOM_MIN..=ZOOM_MAX).contains(&camera.zoom));
            }
        }
    }

    #[test]
    fn the_center_stays_when_the_canvas_changes_size() {
        let camera = Camera::around(card(3000., 500.), HUGE, SIZE, 0.8);
        let narrow = (720., 500.);
        let after = camera.resized(SIZE, narrow);
        let center = |camera: Camera, size: At| camera.to_world((size.0 / 2., size.1 / 2.));
        assert!(near(center(camera, SIZE), center(after, narrow)));
        assert_eq!(after.zoom, camera.zoom);
        // Le volet se referme : la vue revient.
        let back = after.resized(narrow, SIZE);
        assert!(near((back.x, back.y), (camera.x, camera.y)));
    }

    #[test]
    fn a_card_is_brought_back_by_the_smallest_move() {
        let camera = Camera {
            x: 0.,
            y: 0.,
            zoom: 1.,
        };
        assert_eq!(camera.showing(card(300., 200.), SIZE), camera);
        let right = camera.showing(card(1100., 200.), SIZE);
        assert_eq!((right.x, right.y), (SIZE.0 - 16. - 1336., 0.));
        let above = camera.showing(card(300., -50.), SIZE);
        assert_eq!((above.x, above.y), (0., 66.));
    }

    #[test]
    fn the_buttons_move_by_round_tenths_around_the_center() {
        let camera = Camera {
            x: 12.,
            y: -7.,
            zoom: 0.43,
        };
        let more = camera.stepped(true, SIZE);
        assert!((more.zoom - 0.5).abs() < 1e-9);
        assert!((camera.stepped(false, SIZE).zoom - 0.3).abs() < 1e-9);
        let center = (SIZE.0 / 2., SIZE.1 / 2.);
        assert!(near(camera.to_world(center), more.to_world(center)));
        let least = Camera {
            zoom: ZOOM_MIN,
            ..camera
        };
        let same = least.stepped(false, SIZE);
        assert!(near((same.x, same.y), (least.x, least.y)) && same.zoom == ZOOM_MIN);
    }
}

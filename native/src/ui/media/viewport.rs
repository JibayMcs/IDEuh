//! Cadrage d'une image dans sa zone, sans affichage : ajustement, zoom autour d'un point,
//! déplacement. Mêmes règles que `ImageViewer` de `src/components/MediaView.tsx`.

pub const MIN_ZOOM: f32 = 0.02;
pub const MAX_ZOOM: f32 = 32.;
/// Marge autour de l'image ajustée à la zone.
const FIT_MARGIN: f32 = 16.;
/// Zoom d'un clic sur « + » ; « - » en est l'inverse.
pub const STEP: f32 = 1.25;

/// Zoom, et place du coin de l'image dans la zone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub zoom: f32,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Default)]
pub struct Viewport {
    image: (f32, f32),
    room: (f32, f32),
    /// `None` : ajustée à la zone, recalculée quand la zone change.
    manual: Option<Placed>,
    /// Glissement en cours : pointeur et cadrage de départ.
    drag: Option<((f32, f32), Placed)>,
}

impl Viewport {
    /// Taille de l'image. Le zoom choisi est gardé : le fichier a pu changer sur le disque.
    pub fn set_image(&mut self, width: f32, height: f32) {
        self.image = (width, height);
        self.manual = self.manual.map(|placed| self.clamp(placed));
    }

    pub fn resize(&mut self, width: f32, height: f32) {
        if self.room != (width, height) {
            self.room = (width, height);
            self.manual = self.manual.map(|placed| self.clamp(placed));
        }
    }

    /// Ajustée à la zone, jamais agrandie au-delà de sa taille réelle.
    fn fitted(&self) -> Placed {
        let ((w, h), (room_w, room_h)) = (self.image, self.room);
        if w <= 0. || h <= 0. || room_w <= 0. || room_h <= 0. {
            return Placed {
                zoom: 1.,
                x: 0.,
                y: 0.,
            };
        }
        let zoom = ((room_w - 2. * FIT_MARGIN) / w).min((room_h - 2. * FIT_MARGIN) / h);
        let zoom = zoom.clamp(MIN_ZOOM, 1.);
        Placed {
            zoom,
            x: (room_w - w * zoom) / 2.,
            y: (room_h - h * zoom) / 2.,
        }
    }

    pub fn placed(&self) -> Placed {
        self.manual.unwrap_or_else(|| self.fitted())
    }

    pub fn is_fitted(&self) -> bool {
        self.manual.is_none()
    }

    /// Centrée sur un axe où elle tient dans la zone ; sinon, un tiers au moins reste visible.
    fn clamp(&self, placed: Placed) -> Placed {
        let axis = |at: f32, size: f32, room: f32| {
            if size <= room {
                return (room - size) / 2.;
            }
            let keep = size.min(room) / 3.;
            at.max(keep - size).min(room - keep)
        };
        Placed {
            zoom: placed.zoom,
            x: axis(placed.x, self.image.0 * placed.zoom, self.room.0),
            y: axis(placed.y, self.image.1 * placed.zoom, self.room.1),
        }
    }

    /// Zoom à `zoom` en gardant fixe un point de la zone (le centre par défaut).
    pub fn zoom_to(&mut self, zoom: f32, at: Option<(f32, f32)>) {
        let (x, y) = at.unwrap_or((self.room.0 / 2., self.room.1 / 2.));
        let now = self.placed();
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let ratio = zoom / now.zoom;
        self.manual = Some(self.clamp(Placed {
            zoom,
            x: x - (x - now.x) * ratio,
            y: y - (y - now.y) * ratio,
        }));
        self.drag = None;
    }

    pub fn zoom_by(&mut self, factor: f32, at: Option<(f32, f32)>) {
        self.zoom_to(self.placed().zoom * factor, at);
    }

    pub fn fit(&mut self) {
        self.manual = None;
        self.drag = None;
    }

    /// Double-clic : ajustée, ou à sa taille réelle si elle l'est déjà.
    pub fn toggle(&mut self, at: (f32, f32)) {
        if (self.placed().zoom - self.fitted().zoom).abs() < 0.001 {
            self.zoom_to(1., Some(at));
        } else {
            self.fit();
        }
    }

    pub fn press(&mut self, at: (f32, f32)) {
        self.drag = Some((at, self.placed()));
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn drag(&mut self, at: (f32, f32)) {
        if let Some((from, start)) = self.drag
            && from != at
        {
            self.manual = Some(self.clamp(Placed {
                zoom: start.zoom,
                x: start.x + at.0 - from.0,
                y: start.y + at.1 - from.1,
            }));
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport(image: (f32, f32)) -> Viewport {
        let mut viewport = Viewport::default();
        viewport.set_image(image.0, image.1);
        viewport.resize(832., 632.);
        viewport
    }

    #[test]
    fn fits_without_enlarging() {
        let large = viewport((1600., 600.)).placed();
        assert_eq!((large.zoom, large.x, large.y), (0.5, 16., 166.));
        let small = viewport((100., 100.)).placed();
        assert_eq!((small.zoom, small.x, small.y), (1., 366., 266.));
        // Zone pas encore mesurée.
        let mut unknown = Viewport::default();
        unknown.set_image(10., 10.);
        assert_eq!(unknown.placed().zoom, 1.);
    }

    #[test]
    fn zooms_around_the_pointer() {
        let mut v = viewport((1600., 1200.));
        let at = (300., 200.);
        let under = |v: &Viewport| {
            let p = v.placed();
            ((at.0 - p.x) / p.zoom, (at.1 - p.y) / p.zoom)
        };
        let before = under(&v);
        v.zoom_by(4., Some(at));
        let after = under(&v);
        assert!((before.0 - after.0).abs() < 0.1 && (before.1 - after.1).abs() < 0.1);
        assert!(!v.is_fitted());
        v.zoom_to(1000., None);
        assert_eq!(v.placed().zoom, MAX_ZOOM);
        v.zoom_to(0., None);
        assert_eq!(v.placed().zoom, MIN_ZOOM);
        v.fit();
        assert!(v.is_fitted());
    }

    #[test]
    fn a_double_click_switches_between_fitted_and_actual_size() {
        let mut v = viewport((1600., 1200.));
        v.toggle((10., 10.));
        assert_eq!(v.placed().zoom, 1.);
        v.toggle((10., 10.));
        assert!(v.is_fitted());
    }

    #[test]
    fn dragging_keeps_a_part_of_the_image_visible() {
        let mut v = viewport((1600., 1200.));
        v.zoom_to(1., None);
        let start = v.placed();
        v.press((100., 100.));
        v.drag((90., 120.));
        assert_eq!((v.placed().x, v.placed().y), (start.x - 10., start.y + 20.));
        v.drag((-9000., 100.));
        let kept = v.placed().x + 1600.;
        assert!((kept - 832. / 3.).abs() < 0.1, "{kept}");
        v.release();
        assert!(!v.dragging());
        // Un clic sans mouvement laisse l'image ajustée.
        v.fit();
        v.press((1., 1.));
        v.drag((1., 1.));
        assert!(v.is_fitted());
        // Plus petite que la zone : elle reste centrée.
        let mut small = viewport((100., 100.));
        small.press((0., 0.));
        small.drag((50., 50.));
        assert_eq!(small.placed().x, 366.);
    }
}

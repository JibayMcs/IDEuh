//! Rythme de l'interface : espacements, rayons et dimensions initiales du cadre.
//!
//! Des repères partagés par les vues, pas une grille : les volets restent redimensionnables, et la
//! disposition enregistrée, la taille du texte et la place disponible priment toujours.

use gpui::{Pixels, Size, px};

/// Espacements, du plus serré au plus large.
pub const SPACE_XS: Pixels = px(4.);
pub const SPACE_SM: Pixels = px(8.);
pub const SPACE_MD: Pixels = px(12.);
pub const SPACE_LG: Pixels = px(16.);
pub const SPACE_XL: Pixels = px(24.);

/// Rayon des contrôles (boutons, champs, lignes), et des cartes et boîtes. En pixels entiers : c'est
/// ce que le thème de gpui-component attend.
pub const RADIUS_CONTROL: u8 = 5;
pub const RADIUS_CARD: u8 = 8;

/// Dimensions initiales du cadre de la fenêtre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub title: Pixels,
    /// Barre d'activité, tout à gauche.
    pub activity: Pixels,
    pub left: Pixels,
    pub right: Pixels,
    pub tabs: Pixels,
    /// Zone du bas repliée : ses onglets seulement.
    pub bottom: Pixels,
    pub status: Pixels,
}

/// Cadre d'une fenêtre de 1440 x 900.
pub const COMFORTABLE: Frame = Frame {
    title: px(48.),
    activity: px(52.),
    left: px(228.),
    right: px(330.),
    tabs: px(40.),
    bottom: px(36.),
    status: px(28.),
};

/// Cadre d'une fenêtre de 1280 x 720.
pub const COMPACT: Frame = Frame {
    title: px(44.),
    activity: px(48.),
    left: px(205.),
    right: px(314.),
    tabs: px(36.),
    bottom: px(33.),
    status: px(26.),
};

/// Seuils à mi-chemin des deux tailles de référence : une fenêtre de 1440 x 900 un peu rognée par le
/// bureau garde le cadre large.
const COMFORTABLE_FROM: (Pixels, Pixels) = (px(1360.), px(810.));

impl Frame {
    /// Cadre à la première ouverture dans une fenêtre de cette taille.
    pub fn of(window: Size<Pixels>) -> Self {
        let (width, height) = COMFORTABLE_FROM;
        if window.width >= width && window.height >= height {
            COMFORTABLE
        } else {
            COMPACT
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn the_frame_follows_the_window() {
        for (width, height, frame) in [
            (1440., 900., COMFORTABLE),
            (1920., 1080., COMFORTABLE),
            (1440., 860., COMFORTABLE),
            (1280., 720., COMPACT),
            // Large mais basse, ou haute mais étroite.
            (1920., 720., COMPACT),
            (1000., 1200., COMPACT),
        ] {
            assert_eq!(Frame::of(size(px(width), px(height))), frame, "{width}");
        }
    }

    /// Le centre garde la plus grande part de la largeur, volets ouverts.
    #[test]
    fn the_center_stays_the_widest() {
        for (width, frame) in [(1440., COMFORTABLE), (1280., COMPACT)] {
            let sides = frame.activity + frame.left + frame.right;
            assert!(px(width) - sides > sides);
        }
    }
}

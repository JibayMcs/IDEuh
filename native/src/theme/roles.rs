//! Rôles de couleur des surfaces natives, repris de la maquette de la refonte (`tokens.json`).
//!
//! La palette partagée avec la version Tauri ([`super::Palette`]) nomme des usages précis (états
//! Git, Claude, avertissements) et reste telle quelle. Les rôles disent, eux, à quoi sert une
//! couleur dans l'interface native : sur quelle surface on est, ce qui sépare, ce qui est
//! sélectionné, et le ton d'un état. Une vue prend ses surfaces ici ou dans `cx.theme()`, que
//! [`super::apply`] remplit avec ces rôles.

use gpui::{App, Hsla, Rgba};
use gpui_component::Theme;

macro_rules! roles {
    ($($(#[$doc:meta])+ $name:ident),+ $(,)?) => {
        pub struct Roles {
            $($(#[$doc])+ pub $name: &'static str,)+
        }

        #[cfg(test)]
        impl Roles {
            pub(super) fn all(&self) -> Vec<(&'static str, &'static str)> {
                vec![$((stringify!($name), self.$name),)+]
            }
        }
    };
}

roles!(
    /// Fond du document : éditeur, page.
    base,
    /// Fond de la ligne courante de l'éditeur, à peine détaché du document.
    line,
    /// Fond du canevas du graphe.
    canvas,
    /// Points du canevas.
    canvas_dots,
    /// Volets et cartes au repos.
    panel,
    /// Barres : titre, onglets, état.
    bar,
    /// Surface en retrait : champ, bloc de code.
    sunken,
    /// Surface au-dessus d'un volet : bouton, menu, carte active.
    raised,
    /// Survol.
    hover,
    /// Séparateur entre deux surfaces.
    separator,
    /// Contour d'un contrôle ou d'une carte.
    outline,
    /// Texte courant.
    text,
    /// Texte secondaire.
    text_soft,
    /// Légende, précision.
    text_dim,
    /// Fond de l'action principale, sous un texte blanc.
    action,
    /// Fond de l'élément sélectionné.
    selection,
    /// Contour du focus, repère de l'onglet actif, lien.
    focus,
    /// Activité en cours.
    active,
    /// Contrôles : vérification, relecture.
    check,
    /// Fond sous ce ton.
    check_bg,
    /// Décision attendue.
    attention,
    /// Fond sous ce ton.
    attention_bg,
    /// Échec.
    failure,
    /// Fond sous ce ton.
    failure_bg,
    /// Intégré, réussi.
    success,
    /// Fond sous ce ton.
    success_bg,
);

pub const DARK: Roles = Roles {
    base: "#17191e",
    line: "#21242b",
    canvas: "#15181e",
    canvas_dots: "#303641",
    panel: "#1d2027",
    bar: "#21242b",
    sunken: "#191c22",
    raised: "#252932",
    hover: "#303540",
    separator: "#323742",
    outline: "#464e5c",
    text: "#e5e9f1",
    text_soft: "#b0b9c9",
    text_dim: "#99a5b7",
    action: "#3268d5",
    selection: "#263d63",
    focus: "#8eb7ff",
    active: "#8eb7ff",
    check: "#c4a4ff",
    check_bg: "#352c4e",
    attention: "#f6c477",
    attention_bg: "#433424",
    failure: "#ff8f91",
    failure_bg: "#46262e",
    success: "#73d8ac",
    success_bg: "#1a3b33",
};

pub const LIGHT: Roles = Roles {
    base: "#ffffff",
    line: "#f3f5f9",
    canvas: "#f4f6fa",
    canvas_dots: "#d4d9e2",
    panel: "#f8f9fc",
    bar: "#eff2f7",
    sunken: "#f3f5f9",
    raised: "#ffffff",
    hover: "#e3e8f0",
    separator: "#d7dde7",
    outline: "#bac5d6",
    text: "#1b2434",
    text_soft: "#46546b",
    text_dim: "#58667b",
    action: "#3268d5",
    selection: "#e0eafe",
    focus: "#265cbc",
    active: "#265cbc",
    check: "#7152b0",
    check_bg: "#eee9ff",
    attention: "#895200",
    attention_bg: "#fff0d6",
    failure: "#ad263b",
    failure_bg: "#fee7e9",
    success: "#127654",
    success_bg: "#dff5e9",
};

/// Rôles du thème affiché.
pub fn roles(cx: &App) -> &'static Roles {
    if Theme::global(cx).mode.is_dark() {
        &DARK
    } else {
        &LIGHT
    }
}

/// Couleur gpui d'une valeur de la palette ou d'un rôle.
pub fn color(hex: &str) -> Hsla {
    Rgba::try_from(hex).unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: &str) -> f32 {
        let rgb = Rgba::try_from(hex).unwrap();
        let linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
    }

    fn contrast(a: &str, b: &str) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_role_is_a_color() {
        for roles in [&DARK, &LIGHT] {
            for (name, hex) in roles.all() {
                assert!(Rgba::try_from(hex).is_ok(), "{name} : {hex}");
            }
        }
    }

    /// Contraste visé par les consignes : 4,5 pour 1 pour le texte.
    #[test]
    fn texts_and_states_are_readable_on_every_surface() {
        for (theme, r) in [("sombre", &DARK), ("clair", &LIGHT)] {
            let surfaces = [r.base, r.canvas, r.panel, r.bar, r.sunken, r.raised, r.line];
            let texts = [r.text, r.text_soft, r.text_dim, r.focus];
            let tones = [r.active, r.check, r.attention, r.failure, r.success];
            for text in texts.into_iter().chain(tones) {
                for surface in surfaces {
                    let found = contrast(text, surface);
                    assert!(found >= 4.5, "{theme} : {text} sur {surface} : {found}");
                }
            }
            for (text, surface) in [
                ("#ffffff", r.action),
                (r.text, r.selection),
                (r.text, r.hover),
                (r.check, r.check_bg),
                (r.attention, r.attention_bg),
                (r.failure, r.failure_bg),
                (r.success, r.success_bg),
            ] {
                let found = contrast(text, surface);
                assert!(found >= 4.5, "{theme} : {text} sur {surface} : {found}");
            }
        }
    }
}

//! Ce qui tient dans la barre d'état : à petite largeur, des éléments passent dans le menu de
//! débordement, les quotas perdent leur jauge, jamais leur pourcentage, et la position du curseur perd le
//! langage du fichier.

/// Ce que la barre peut céder, dans l'ordre où elle le cède.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    System,
    Cost,
    Mcp,
    /// Les jauges des quotas : elles ne vont pas dans le menu, le pourcentage reste.
    Gauges,
    /// Langage et fins de ligne du fichier : l'infobulle de la position les dit encore.
    File,
}

/// Largeurs estimées, en pixels.
#[derive(Debug, Default)]
pub struct Widths {
    pub room: f32,
    /// Ce qui reste toujours.
    pub fixed: f32,
    /// Bouton du menu de débordement, s'il en faut un.
    pub menu: f32,
}

/// Éléments cédés parmi `parts`, donnés dans l'ordre où ils le sont.
pub fn given_up(widths: &Widths, parts: &[(Part, f32)]) -> Vec<Part> {
    let mut needed = widths.fixed + parts.iter().map(|(_, width)| width).sum::<f32>();
    let mut out = Vec::new();
    let mut menu = 0.;
    for (part, width) in parts {
        if needed + menu <= widths.room {
            break;
        }
        needed -= width;
        out.push(*part);
        if !matches!(part, Part::Gauges | Part::File) {
            menu = widths.menu;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARTS: [(Part, f32); 4] = [
        (Part::System, 270.),
        (Part::Cost, 80.),
        (Part::Mcp, 80.),
        (Part::Gauges, 100.),
    ];

    fn at(room: f32) -> Vec<Part> {
        let widths = Widths {
            room,
            fixed: 500.,
            menu: 30.,
        };
        given_up(&widths, &PARTS)
    }

    #[test]
    fn the_narrower_the_fewer() {
        assert_eq!(at(1030.), []);
        assert_eq!(at(1029.), [Part::System]);
        // Le bouton du menu prend aussi sa place.
        assert_eq!(at(790.), [Part::System]);
        assert_eq!(at(789.), [Part::System, Part::Cost]);
        assert_eq!(at(650.), [Part::System, Part::Cost, Part::Mcp]);
        assert_eq!(at(100.).len(), 4);
    }
}

//! Sélection multiple de l'éditeur de graphe (coordonnées du monde).

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardBox {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Rect {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

/// Rectangle normalisé (coins dans n'importe quel ordre) entre deux points.
pub fn rect_between(a: (f64, f64), b: (f64, f64)) -> Rect {
    Rect {
        x1: a.0.min(b.0),
        y1: a.1.min(b.1),
        x2: a.0.max(b.0),
        y2: a.1.max(b.1),
    }
}

/// Identifiants des cartes que le rectangle touche (simple recouvrement, bords compris).
pub fn nodes_in_rect(rect: Rect, boxes: &[CardBox]) -> Vec<String> {
    let r = rect_between((rect.x1, rect.y1), (rect.x2, rect.y2));
    boxes
        .iter()
        .filter(|b| b.x <= r.x2 && b.x + b.w >= r.x1 && b.y <= r.y2 && b.y + b.h >= r.y1)
        .map(|b| b.id.clone())
        .collect()
}

/// Ajoute l'identifiant s'il manque, le retire sinon (Ctrl/Maj-clic) ; l'ordre de sélection
/// est conservé.
pub fn toggle_id(ids: &[String], id: &str) -> Vec<String> {
    let mut next: Vec<String> = ids.iter().filter(|i| *i != id).cloned().collect();
    if next.len() == ids.len() {
        next.push(id.into());
    }
    next
}

/// Valeur alignée sur la grille (arrondi de JavaScript : la moitié monte).
pub fn snap_to(v: f64, grid: f64) -> f64 {
    let steps = v / grid;
    let floor = steps.floor();
    (if steps - floor >= 0.5 { floor + 1.0 } else { floor }) * grid
}

/// Décalage d'un groupe : celui qui aimante le nœud saisi sur la grille. Les autres nœuds
/// reçoivent le même décalage et gardent donc leurs positions relatives.
pub fn snapped_offset(anchor: (f64, f64), dx: f64, dy: f64, grid: f64) -> (f64, f64) {
    (
        snap_to(anchor.0 + dx, grid) - anchor.0,
        snap_to(anchor.1 + dy, grid) - anchor.1,
    )
}

/// Nouvelles positions de tous les nœuds du groupe, au même décalage.
pub fn moved_group(starts: &[(String, f64, f64)], offset: (f64, f64)) -> Vec<(String, f64, f64)> {
    starts
        .iter()
        .map(|(id, x, y)| (id.clone(), x + offset.0, y + offset.1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes() -> Vec<CardBox> {
        [("a", 0.0, 0.0), ("b", 200.0, 0.0), ("c", 0.0, 200.0)]
            .map(|(id, x, y)| CardBox {
                id: id.into(),
                x,
                y,
                w: 100.0,
                h: 50.0,
            })
            .to_vec()
    }

    fn rect(x1: f64, y1: f64, x2: f64, y2: f64) -> Rect {
        Rect { x1, y1, x2, y2 }
    }

    #[test]
    fn takes_the_cards_touched_even_partly() {
        assert_eq!(nodes_in_rect(rect(90.0, 40.0, 210.0, 60.0), &boxes()), ["a", "b"]);
    }

    #[test]
    fn ignores_the_cards_outside_the_rectangle() {
        assert!(nodes_in_rect(rect(110.0, 10.0, 190.0, 100.0), &boxes()).is_empty());
    }

    #[test]
    fn accepts_corners_in_any_order() {
        assert_eq!(nodes_in_rect(rect(50.0, 220.0, 10.0, 100.0), &boxes()), ["c"]);
        assert_eq!(rect_between((5.0, 9.0), (1.0, 2.0)), rect(1.0, 2.0, 5.0, 9.0));
    }

    #[test]
    fn toggles_without_changing_the_original() {
        let base = vec!["a".to_string()];
        let added = toggle_id(&base, "b");
        assert_eq!(added, ["a", "b"]);
        assert_eq!(toggle_id(&added, "a"), ["b"]);
        assert_eq!(base, ["a"]);
    }

    #[test]
    fn snaps_the_grabbed_node_and_keeps_relative_positions() {
        let starts = [("a".to_string(), 100.0, 100.0), ("b".to_string(), 203.0, 150.0)];
        let offset = snapped_offset((100.0, 100.0), 13.0, 5.0, 8.0);
        assert_eq!(offset, (12.0, 4.0));
        let moved = moved_group(&starts, offset);
        assert_eq!(moved, [("a".into(), 112.0, 104.0), ("b".into(), 215.0, 154.0)]);
        assert_eq!(moved[1].1 - moved[0].1, starts[1].1 - starts[0].1);
    }

    #[test]
    fn null_offset_stays_null_on_an_aligned_position() {
        assert_eq!(snapped_offset((64.0, 32.0), 2.0, -3.0, 8.0), (0.0, 0.0));
        assert_eq!(snap_to(13.0, 8.0), 16.0);
        // La moitié monte, aussi en négatif.
        assert_eq!(snap_to(-12.0, 8.0), -8.0);
    }
}

//! Marges de l'éditeur : icônes à côté des numéros de ligne (diagnostics, points d'arrêt), bande
//! de couleur (modifications Git), fond des lignes, et colonne d'annotations (blame).
//!
//! Chaque fonction pose ses marques dans sa couche ([`Layer`]) sans connaître les autres. Les
//! marques sont gardées par fichier, onglet ouvert ou non, et suivent les lignes pendant la frappe.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{App, Hsla, SharedString};
use gpui_component::input::{
    GutterDecoration, LineDecoration, LineDecorationProvider, Point, Rope, RopeExt,
};

/// Couche de marques. Sur une même ligne, l'icône et le fond viennent de la dernière de ces
/// couches qui en a.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// Lignes ajoutées, modifiées ou supprimées depuis le dernier commit.
    Git,
    /// Blocs de conflit d'une fusion.
    Conflicts,
    Diagnostics,
    Breakpoints,
    /// Ligne où l'exécution est arrêtée.
    Debug,
}

/// Marque d'une ligne.
#[derive(Debug, Clone, PartialEq)]
pub struct LineMark {
    /// À partir de 1.
    pub line: u32,
    /// Icône à côté du numéro (`IconName::Circle.path()`), et sa couleur.
    pub icon: Option<(SharedString, Hsla)>,
    /// Fond de toute la ligne.
    pub background: Option<Hsla>,
    /// Bande de couleur le long du texte.
    pub strip: Option<Hsla>,
}

impl LineMark {
    /// Marque vide.
    pub fn new(line: u32) -> Self {
        Self {
            line,
            icon: None,
            background: None,
            strip: None,
        }
    }

    pub fn icon(mut self, path: impl Into<SharedString>, color: Hsla) -> Self {
        self.icon = Some((path.into(), color));
        self
    }

    pub fn background(mut self, color: Hsla) -> Self {
        self.background = Some(color);
        self
    }

    pub fn strip(mut self, color: Hsla) -> Self {
        self.strip = Some(color);
        self
    }
}

/// Texte affiché à gauche d'une ligne (auteur et date du blame).
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    /// À partir de 1.
    pub line: u32,
    pub text: SharedString,
    pub color: Hsla,
}

/// Endroit de la marge où l'on a cliqué.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterArea {
    /// Icônes et bande de couleur.
    Icons,
    /// Colonne des annotations.
    Annotations,
}

/// Marques d'un fichier, partagées avec ce qui les dessine.
#[derive(Default)]
pub(super) struct FileMarks {
    layers: BTreeMap<Layer, Vec<LineMark>>,
    pub annotations: Vec<Annotation>,
}

impl FileMarks {
    pub fn set(&mut self, layer: Layer, mut marks: Vec<LineMark>) {
        marks.sort_by_key(|mark| mark.line);
        if marks.is_empty() {
            self.layers.remove(&layer);
        } else {
            self.layers.insert(layer, marks);
        }
    }

    pub fn get(&self, layer: Layer) -> &[LineMark] {
        self.layers.get(&layer).map_or(&[], Vec::as_slice)
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty() && self.annotations.is_empty()
    }

    /// Suit une modification du texte ; rend les couches dont une ligne a bougé.
    pub fn edited(&mut self, edit: &Edit) -> Vec<Layer> {
        let mut moved = Vec::new();
        for (layer, marks) in &mut self.layers {
            if shift(marks, edit, |mark| &mut mark.line) {
                moved.push(*layer);
            }
        }
        shift(&mut self.annotations, edit, |note| &mut note.line);
        moved
    }

    /// Bandes de couleur, en plages du texte.
    pub fn strips(&self, text: &Rope) -> Vec<GutterDecoration> {
        let marks = self.layers.values().flatten();
        marks
            .filter_map(|mark| {
                let row = mark.line.checked_sub(1)? as usize;
                let color = mark.strip.filter(|_| row < text.lines_len())?;
                let start = text.line_start_offset(row);
                Some(GutterDecoration::new(start..start + text.line_len(row)).with_color(color))
            })
            .collect()
    }

    fn decorations(&self, rows: Range<usize>) -> Vec<LineDecoration> {
        let mut found = BTreeMap::<usize, LineDecoration>::new();
        for mark in self.layers.values().flatten() {
            let Some(row) = mark.line.checked_sub(1).map(|row| row as usize) else {
                continue;
            };
            if !rows.contains(&row) {
                continue;
            }
            let entry = found.entry(row).or_insert_with(|| LineDecoration::new(row));
            if let Some((icon, color)) = &mark.icon {
                *entry = entry.clone().with_gutter_icon(icon.clone(), *color);
            }
            if let Some(color) = mark.background {
                *entry = entry.clone().with_background(color);
            }
        }
        found.into_values().collect()
    }
}

/// Donne à l'éditeur les icônes et les fonds des lignes affichées.
pub(super) struct Provider(pub Rc<RefCell<FileMarks>>);

impl LineDecorationProvider for Provider {
    fn line_decorations(&self, rows: Range<usize>, _: &App) -> Vec<LineDecoration> {
        self.0.borrow().decorations(rows)
    }

    /// Toujours : la place des icônes est réservée, la marge ne change pas de largeur quand une
    /// première marque arrive.
    fn has_gutter_icons(&self) -> bool {
        true
    }
}

/// Texte remplacé, de `start` à `old_end` ; il finit maintenant en `new_end`.
pub(super) struct Edit {
    pub start: Point,
    pub old_end: Point,
    pub new_end: Point,
}

impl Edit {
    /// Nouvelle ligne (à partir de 0) de ce qui était marqué à la ligne `row`.
    fn moved(&self, row: usize) -> usize {
        let (start, old_end, new_end) = (self.start, self.old_end, self.new_end);
        if row > old_end.row {
            return row - old_end.row + new_end.row;
        }
        if row == old_end.row && (row > start.row || (start.column == 0 && old_end.column == 0)) {
            // La fin de cette ligne existe encore, à la fin du texte inséré. Inséré au tout début
            // de la ligne, il la pousse vers le bas.
            return new_end.row;
        }
        // Au-dessus, ou sur la première ligne touchée ; à l'intérieur, la ligne a été remplacée.
        row.min(new_end.row.max(start.row))
    }
}

/// Déplace les marques avec leurs lignes ; deux marques devenues identiques n'en font plus qu'une.
fn shift<M: PartialEq>(marks: &mut Vec<M>, edit: &Edit, line: impl Fn(&mut M) -> &mut u32) -> bool {
    let mut changed = false;
    for mark in marks.iter_mut() {
        let line = line(mark);
        let moved = edit.moved(line.saturating_sub(1) as usize) as u32 + 1;
        changed |= *line != moved;
        *line = moved;
    }
    if changed {
        marks.dedup();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(
        lines: &[u32],
        from: (usize, usize),
        to: (usize, usize),
        new: (usize, usize),
    ) -> Vec<u32> {
        let point = |(row, column)| Point { row, column };
        let edit = Edit {
            start: point(from),
            old_end: point(to),
            new_end: point(new),
        };
        let mut marks: Vec<_> = lines.iter().map(|line| LineMark::new(*line)).collect();
        shift(&mut marks, &edit, |mark| &mut mark.line);
        marks.into_iter().map(|mark| mark.line).collect()
    }

    #[test]
    fn marks_follow_their_lines() {
        // Frappe dans une ligne : rien ne bouge.
        assert_eq!(after(&[1, 2, 3], (1, 4), (1, 4), (1, 5)), [1, 2, 3]);
        // Entrée au milieu, puis au début de la ligne 2.
        assert_eq!(after(&[1, 2, 3], (1, 4), (1, 4), (2, 0)), [1, 2, 4]);
        assert_eq!(after(&[1, 2, 3], (1, 0), (1, 0), (2, 0)), [1, 3, 4]);
        // Ligne 2 supprimée : sa marque rejoint celle qui prend sa place.
        assert_eq!(after(&[1, 2, 3], (1, 0), (2, 0), (1, 0)), [1, 2]);
        // Retour arrière au début de la ligne 3.
        assert_eq!(after(&[2, 3, 4], (1, 5), (2, 0), (1, 5)), [2, 3]);
        // Lignes 2 à 4 remplacées par une seule.
        assert_eq!(after(&[1, 2, 3, 4, 5], (1, 0), (3, 2), (1, 6)), [1, 2, 3]);
        // Une ligne remplacée par trois.
        assert_eq!(after(&[2, 3], (1, 0), (1, 5), (3, 2)), [2, 5]);
    }

    #[test]
    fn the_last_layer_gives_the_icon_and_the_background() {
        let (red, blue) = (gpui::red(), gpui::blue());
        let mut marks = FileMarks::default();
        marks.set(
            Layer::Breakpoints,
            vec![LineMark::new(2).icon("arret", red)],
        );
        marks.set(
            Layer::Diagnostics,
            vec![
                LineMark::new(9).icon("loin", blue),
                LineMark::new(2).icon("erreur", blue).background(blue),
            ],
        );
        let found = marks.decorations(0..5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].row(), 1);
        assert_eq!(found[0].gutter_icon().unwrap().0.as_ref(), "arret");
        assert_eq!(found[0].background(), Some(blue));
        marks.set(
            Layer::Git,
            vec![LineMark::new(2).strip(red), LineMark::new(7).strip(red)],
        );
        // Hors du texte : rien à dessiner.
        let strips = marks.strips(&Rope::from("un\ndeux"));
        assert_eq!(strips.len(), 1);
        assert_eq!(strips[0].range(), &(3..7));
        marks.set(Layer::Git, Vec::new());
        assert!(marks.get(Layer::Git).is_empty() && !marks.is_empty());
    }
}

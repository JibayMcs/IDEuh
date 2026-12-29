//! Dessin du graphe des commits, une ligne à la fois ; les voies viennent du cœur
//! (`git_model::commit_graph`).

use gpui::{
    App, Bounds, ContentMask, Hsla, IntoElement, PathBuilder, Pixels, Styled, Window, canvas, fill,
    point, px, size,
};
use gpui_component::{ActiveTheme, Colorize};
use ideuh_core::git_model::commit_graph::GraphRow;

use super::render::ROW_HEIGHT;
use crate::theme;

/// Largeur d'une voie.
const LANE: f32 = 12.;
/// Voies dessinées au plus : au-delà, le graphe prendrait la place des messages.
const MAX_LANES: usize = 12;

/// Trait entre deux voies ; les hauteurs sont en moitiés de ligne (0 : haut, 1 : milieu, 2 : bas).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    from: (usize, u8),
    to: (usize, u8),
    /// Voie qui donne la couleur.
    color: usize,
}

/// Traits d'une ligne : voies qui passent, enfants qui convergent, départs vers les parents.
fn lines(row: &GraphRow) -> Vec<Line> {
    let passing = row.top.iter().enumerate().filter_map(|(lane, id)| {
        let id = id.as_ref().filter(|_| !row.incoming.contains(&lane))?;
        // Une voie peut changer de place sous le commit.
        let below = row.bottom.iter().position(|b| b.as_ref() == Some(id));
        Some(Line {
            from: (lane, 0),
            to: (below.unwrap_or(lane), 2),
            color: lane,
        })
    });
    let incoming = row.incoming.iter().map(|&lane| Line {
        from: (lane, 0),
        to: (row.col, 1),
        color: lane,
    });
    let parents = row.parents.iter().map(|&lane| Line {
        from: (row.col, 1),
        to: (lane, 2),
        color: lane,
    });
    passing.chain(incoming).chain(parents).collect()
}

/// Traits d'une ligne de détail sous un commit : ses voies du dessous continuent.
fn through(row: &GraphRow) -> Vec<Line> {
    let lanes = row.bottom.iter().enumerate();
    lanes
        .filter(|(_, id)| id.is_some())
        .map(|(lane, _)| Line {
            from: (lane, 0),
            to: (lane, 2),
            color: lane,
        })
        .collect()
}

fn lane_color(lane: usize, cx: &App) -> Hsla {
    let theme = cx.theme();
    let colors = [
        theme.blue,
        theme.green,
        theme.yellow,
        theme.magenta,
        theme.cyan,
        theme.red,
    ];
    colors[lane % colors.len()]
}

struct Dot {
    lane: usize,
    /// Un commit de fusion est creux.
    merge: bool,
    unpushed: bool,
}

/// Colonne du graphe pour un commit.
pub(super) fn commit(
    row: &GraphRow,
    lanes: usize,
    merge: bool,
    unpushed: bool,
) -> impl IntoElement {
    let dot = Dot {
        lane: row.col,
        merge,
        unpushed,
    };
    cell(lines(row), Some(dot), lanes)
}

/// Colonne du graphe pour une ligne du détail d'un commit.
pub(super) fn detail(row: &GraphRow, lanes: usize) -> impl IntoElement {
    cell(through(row), None, lanes)
}

fn cell(lines: Vec<Line>, dot: Option<Dot>, lanes: usize) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(&lines, dot.as_ref(), bounds, window, cx);
            });
        },
    )
    .flex_none()
    .w(px(LANE * lanes.clamp(1, MAX_LANES) as f32))
    .h(px(ROW_HEIGHT))
}

fn paint(lines: &[Line], dot: Option<&Dot>, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
    let at = |(lane, half): (usize, u8)| {
        let x = LANE * (lane as f32 + 0.5);
        let y = ROW_HEIGHT * f32::from(half) / 2.;
        bounds.origin + point(px(x), px(y))
    };
    for line in lines {
        let (from, to) = (at(line.from), at(line.to));
        let mut path = PathBuilder::stroke(px(1.5));
        path.move_to(from);
        if from.x == to.x {
            path.line_to(to);
        } else {
            let middle = (from.y + to.y) / 2.;
            path.cubic_bezier_to(to, point(from.x, middle), point(to.x, middle));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, lane_color(line.color, cx));
        }
    }
    let Some(dot) = dot else {
        return;
    };
    let color = if dot.unpushed {
        Hsla::parse_hex(theme::palette(cx).git_added).unwrap_or_default()
    } else {
        lane_color(dot.lane, cx)
    };
    let mut disc = |radius: f32, color: Hsla| {
        let corner = at((dot.lane, 1)) - point(px(radius), px(radius));
        let disc = Bounds::new(corner, size(px(radius * 2.), px(radius * 2.)));
        window.paint_quad(fill(disc, color).corner_radii(px(radius)));
    };
    disc(4., color);
    if dot.merge && !dot.unpushed {
        disc(2.5, cx.theme().background);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_draws_its_lanes() {
        let lane = |id: &str| Some(id.into());
        // Commit en voie 0, attendu aussi en voie 1 ; la voie 2 passe et se rapproche.
        let row = GraphRow {
            col: 0,
            top: vec![lane("m"), lane("m"), lane("x")],
            bottom: vec![lane("a"), lane("x"), lane("b")],
            incoming: vec![0, 1],
            parents: vec![0, 2],
        };
        let line = |from, to, color| Line { from, to, color };
        assert_eq!(
            lines(&row),
            [
                line((2, 0), (1, 2), 2),
                line((0, 0), (0, 1), 0),
                line((1, 0), (0, 1), 1),
                line((0, 1), (0, 2), 0),
                line((0, 1), (2, 2), 2),
            ]
        );
        // Détail ouvert : les trois voies continuent tout droit.
        let straight: Vec<_> = (0..3).map(|k| line((k, 0), (k, 2), k)).collect();
        assert_eq!(through(&row), straight);
    }
}

//! Contenu dessiné d'un graphe : une liste d'éléments en coordonnées du monde, peinte par le
//! canevas (`paint`) et par l'export en image (`export`). Les deux montrent donc la même chose.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{Hsla, SharedString};
use ideuh_core::graph_model::layout::{Dir, NODE_H, OBJECTIVE};
use ideuh_core::graph_model::selection::CardBox;
use ideuh_core::orchestrator::{GraphNode, NodeState};

use super::links::{Step, Writer, arrow};
use super::paint::{Colors, kind_icon};
use super::state::{
    At, Board, FOLD, GRIP, HANDLE_R, LABEL_H, Link, MIN_THUMB_ZOOM, THUMB_H, THUMB_W, is_end,
};
use crate::ui::icons::IconName;
use crate::ui::state_style;

/// Titre et texte des cartes : corps, et hauteur d'une ligne.
pub const TITLE: (f64, f64) = (13., 17.);
const DETAIL: (f64, f64) = (11., 15.);
/// Marges à gauche et à droite du texte d'une carte.
pub const TEXT_PAD: f64 = 22.;
/// Lignes de titre au plus.
pub const TITLE_LINES: usize = 4;
/// Place de l'état dans l'en-tête d'une carte.
const STATE_X: f64 = 30.;
const STATE_W: f64 = 94.;

/// Textes d'une carte, préparés quand le graphe change et non à chaque image.
#[derive(Default)]
pub struct CardText {
    /// État, ou nom de la carte de l'objectif et de celle de la fusion.
    pub state: SharedString,
    pub model: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
    /// Le même texte, plus long : pour une carte agrandie.
    pub long: SharedString,
    pub foot: SharedString,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Area {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    fn of(card: &CardBox) -> Self {
        Self::new(card.x, card.y, card.w, card.h)
    }

    pub fn grown(self, by: f64) -> Self {
        Self::new(self.x - by, self.y - by, self.w + 2. * by, self.h + 2. * by)
    }

    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.w).max(other.x + other.w);
        let bottom = (self.y + self.h).max(other.y + other.h);
        Self::new(x, y, right - x, bottom - y)
    }

    fn touches(self, other: Self) -> bool {
        self.x <= other.x + other.w
            && other.x <= self.x + self.w
            && self.y <= other.y + other.h
            && other.y <= self.y + self.h
    }

    /// Enveloppe d'un tracé.
    fn around(steps: &[Step]) -> Option<Self> {
        let points = steps.iter().flat_map(Step::points);
        points
            .map(|(x, y)| Self::new(x, y, 0., 0.))
            .reduce(Self::union)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f64,
    pub color: Hsla,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub content: SharedString,
    /// Coin haut gauche.
    pub at: At,
    /// Le texte est coupé au-delà.
    pub width: f64,
    pub size: f64,
    pub bold: bool,
    pub color: Hsla,
    pub right: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Rect {
        area: Area,
        radius: f64,
        fill: Hsla,
        /// Dessinée à l'intérieur.
        border: Option<Border>,
    },
    /// Liseré à gauche d'une carte aux coins arrondis.
    Edge {
        area: Area,
        radius: f64,
        width: f64,
        color: Hsla,
    },
    Stroke {
        steps: Vec<Step>,
        width: f64,
        color: Hsla,
        dash: Option<[f64; 2]>,
    },
    Fill {
        steps: Vec<Step>,
        color: Hsla,
    },
    Text(Text),
    Icon {
        icon: IconName,
        at: At,
        side: f64,
        color: Hsla,
    },
    /// Vignette d'un média ; sans image, une tuile et son icône.
    Thumb {
        path: Option<String>,
        area: Area,
        radius: f64,
        tile: Hsla,
        color: Hsla,
    },
}

/// Icône d'une tuile sans image : sa place et son côté.
pub fn tile_icon(area: Area) -> (At, f64) {
    const SIDE: f64 = 16.;
    let at = (area.x + (area.w - SIDE) / 2., area.y + (area.h - SIDE) / 2.);
    (at, SIDE)
}

/// Largeur d'un texte : son contenu, son corps, et s'il est en gras.
pub type Measure<'a> = dyn FnMut(&SharedString, f64, bool) -> f64 + 'a;

/// Coupe un texte entre ses mots en `max` lignes au plus ; la dernière garde tout le reste.
pub fn wrap(
    text: &SharedString,
    width: f64,
    max: usize,
    (size, bold): (f64, bool),
    measure: &mut Measure,
) -> Vec<SharedString> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut lines: Vec<SharedString> = Vec::new();
    let mut start = 0;
    let mut line = String::new();
    for (rank, word) in words.iter().enumerate() {
        if lines.len() + 1 >= max {
            break;
        }
        let longer = if line.is_empty() {
            (*word).to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && measure(&longer.clone().into(), size, bold) > width {
            lines.push(std::mem::take(&mut line).into());
            line.push_str(word);
            start = rank;
        } else {
            line = longer;
        }
    }
    let rest = words[start.min(words.len())..].join(" ");
    if !rest.is_empty() {
        lines.push(rest.into());
    }
    lines
}

/// Lignes d'une carte agrandie, gardées tant que ni sa taille ni ses textes ne changent.
struct Lines {
    size: At,
    title: SharedString,
    detail: SharedString,
    wrapped: (Vec<SharedString>, Vec<SharedString>),
}

#[derive(Default)]
pub struct Wraps(RefCell<HashMap<String, Lines>>);

impl Wraps {
    /// Oublie les cartes supprimées, ou toutes quand la police a pu changer.
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// Lignes du titre et du détail d'une carte haute de `body` sans ses vignettes.
    fn of(
        &self,
        id: &str,
        size: At,
        title: &SharedString,
        detail: &SharedString,
        measure: &mut Measure,
    ) -> (Vec<SharedString>, Vec<SharedString>) {
        let mut known = self.0.borrow_mut();
        if let Some(lines) = known.get(id)
            && lines.size == size
            && lines.title == *title
            && lines.detail == *detail
        {
            return lines.wrapped.clone();
        }
        let (width, extra) = (size.0 - TEXT_PAD, size.1 - NODE_H);
        let titles = whole(extra / TITLE.1).saturating_add(1).min(TITLE_LINES);
        let first = wrap(title, width, titles, (TITLE.0, true), measure);
        let used = f64::from(u32::try_from(first.len().saturating_sub(1)).unwrap_or(0));
        let room = 19. + extra - used * TITLE.1;
        let max = whole(room / DETAIL.1).max(1);
        let second = wrap(detail, width, max, (DETAIL.0, false), measure);
        let lines = Lines {
            size,
            title: title.clone(),
            detail: detail.clone(),
            wrapped: (first, second),
        };
        let wrapped = lines.wrapped.clone();
        known.insert(id.to_string(), lines);
        wrapped
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(value: f64) -> usize {
    value.max(0.) as usize
}

pub struct Scene<'a> {
    pub board: &'a Board,
    pub texts: &'a HashMap<String, CardText>,
    /// Ce que fait l'agent d'un nœud en ce moment.
    pub activity: &'a HashMap<String, SharedString>,
    pub wraps: &'a Wraps,
    pub colors: &'a Colors,
    /// Pixels par unité du monde : bordures et liens restent visibles de loin.
    pub zoom: f64,
    /// Partie du monde à dessiner ; `None` pour l'image de tout le graphe, sans sélection ni
    /// poignées.
    pub visible: Option<Area>,
}

impl Scene<'_> {
    fn still(&self) -> bool {
        self.visible.is_none()
    }

    fn shown(&self, area: Area) -> bool {
        self.visible.is_none_or(|visible| visible.touches(area))
    }

    /// Tout ce qu'il y a à dessiner, du fond vers le dessus.
    pub fn items(&self, measure: &mut Measure) -> Vec<Item> {
        let mut out = Vec::new();
        self.links(&mut out);
        self.arcs(&mut out);
        for card in self.board.cards() {
            // La poignée dépasse un peu de la carte.
            if self.shown(Area::of(card).grown(HANDLE_R)) {
                self.card(card, &mut out, measure);
            }
        }
        out
    }

    /// Étendue des cartes, des liens de fichiers et de leurs étiquettes.
    pub fn extent(&self) -> Option<Area> {
        let cards = self.board.cards().iter().map(Area::of);
        let arcs = self.board.arcs().iter().flat_map(|arc| {
            let label = Area::new(arc.at.0, arc.at.1, arc.w, LABEL_H);
            std::iter::once(label).chain(Area::around(&arc.steps))
        });
        let links = self.board.links().iter();
        let links = links.filter_map(|link| Area::around(&link.steps));
        cards.chain(arcs).chain(links).reduce(Area::union)
    }

    fn line_width(&self) -> f64 {
        1.5_f64.clamp(0.75 / self.zoom, 3. / self.zoom)
    }

    fn arrow_length(&self) -> f64 {
        7_f64.clamp(3. / self.zoom, 12. / self.zoom)
    }

    /// Liens et flèches, regroupés en un tracé par couleur : le GPU en reçoit quatre, pas des
    /// centaines.
    fn links(&self, out: &mut Vec<Item>) {
        let colors = self.colors;
        let mut faint = colors.dim;
        faint.a = 0.55;
        // Ordinaire, dépendance intégrée, lien d'une carte sélectionnée, lien sélectionné.
        let colors = [faint, colors.ok, colors.accent, colors.wait];
        let mut lines: [Vec<Step>; 4] = Default::default();
        let mut heads: [Vec<Step>; 4] = Default::default();
        let length = self.arrow_length();
        let (dx, dy) = match self.board.look().dir() {
            Dir::Lr => (length, 0.),
            Dir::Tb => (0., length),
        };
        for link in self.board.links() {
            let hull = Area::around(&link.steps);
            if !hull.is_some_and(|hull| self.shown(hull.grown(length))) {
                continue;
            }
            let kind = self.link_kind(link);
            let tip = (link.ends.x2, link.ends.y2);
            let base = (tip.0 - dx, tip.1 - dy);
            let line = &mut lines[kind];
            line.extend(&link.steps);
            // Le trait s'arrête à la base de la flèche.
            match line.last_mut() {
                Some(Step::Cubic(_, control, end)) => {
                    *control = (control.0 - dx, control.1 - dy);
                    *end = base;
                }
                Some(Step::Line(end)) => *end = base,
                _ => {}
            }
            heads[kind].extend(arrow(tip, base, length));
        }
        for ((line, head), color) in lines.into_iter().zip(heads).zip(colors) {
            if !line.is_empty() {
                out.push(Item::Stroke {
                    steps: line,
                    width: self.line_width(),
                    color,
                    dash: None,
                });
                out.push(Item::Fill { steps: head, color });
            }
        }
    }

    fn link_kind(&self, link: &Link) -> usize {
        let board = self.board;
        let chosen = |(from, to): &(String, String)| *from == link.from && *to == link.to;
        let ends = |id: &String| *id == link.from || *id == link.to;
        if !self.still() && board.selected_link().is_some_and(chosen) {
            3
        } else if !self.still() && board.selected().iter().any(ends) {
            2
        } else {
            let source = board.node(&link.from);
            usize::from(source.is_some_and(|n| n.state == NodeState::Merged))
        }
    }

    /// Fichiers partagés : arcs en pointillés, flèche de qui modifie vers qui lit.
    fn arcs(&self, out: &mut Vec<Item>) {
        let mut color = self.colors.wait;
        color.a *= 0.75;
        let (mut lines, mut heads) = (Vec::new(), Vec::new());
        let length = self.arrow_length();
        let mut labels = Vec::new();
        for arc in self.board.arcs() {
            let label = Area::new(arc.at.0, arc.at.1, arc.w, LABEL_H);
            let hull = Area::around(&arc.steps).map_or(label, |hull| hull.union(label));
            if !self.shown(hull.grown(length)) {
                continue;
            }
            lines.extend(arc.steps);
            if let [Step::Move(start), curve] = arc.steps {
                let (after, before, end) = match curve {
                    Step::Cubic(a, b, end) => (a, b, end),
                    Step::Quad(c, end) => (c, c, end),
                    _ => continue,
                };
                if arc.link.writer != Writer::B {
                    heads.extend(arrow(end, before, length));
                }
                if arc.link.writer != Writer::A {
                    heads.extend(arrow(start, after, length));
                }
            }
            labels.push(Item::Rect {
                area: label,
                radius: 8.,
                fill: self.colors.bg,
                border: Some(Border {
                    width: 1. / self.zoom.max(1.),
                    color,
                    dashed: true,
                }),
            });
            labels.push(Item::Icon {
                icon: IconName::LockKeyhole,
                at: (label.x + 5., label.y + 3.),
                side: 10.,
                color: self.colors.wait,
            });
            labels.push(Item::Text(Text {
                content: arc.label.clone().into(),
                at: (label.x + 18., label.y + 1.5),
                width: label.w - 23.,
                size: 10.,
                bold: false,
                color: self.colors.wait,
                right: false,
            }));
        }
        if !lines.is_empty() {
            out.push(Item::Stroke {
                steps: lines,
                width: self.line_width(),
                color,
                dash: Some([5., 4.]),
            });
            out.push(Item::Fill {
                steps: heads,
                color,
            });
            out.append(&mut labels);
        }
    }

    fn card(&self, card: &CardBox, out: &mut Vec<Item>, measure: &mut Measure) {
        const RADIUS: f64 = 6.;
        let (board, colors) = (self.board, self.colors);
        let node = board.node(&card.id);
        let color = node.map_or(colors.accent, |node| {
            colors.tone(state_style::node(node.state).tone)
        });
        let selected = !self.still() && board.selected().contains(&card.id);
        let area = Area::of(card);

        // Ombre sans flou, fond et bordure, puis le liseré d'état à gauche.
        out.push(Item::Rect {
            area: Area {
                y: area.y + 2.,
                ..area
            },
            radius: RADIUS,
            fill: colors.shadow,
            border: None,
        });
        let border = if board.is_invalid(&card.id) {
            colors.danger
        } else if selected {
            colors.accent
        } else {
            colors.border
        };
        let outline = |width: f64, color| {
            Some(Border {
                width: width / self.zoom,
                color,
                dashed: false,
            })
        };
        out.push(Item::Rect {
            area,
            radius: RADIUS,
            fill: colors.panel,
            border: outline(1., border),
        });
        out.push(Item::Edge {
            area,
            radius: RADIUS,
            width: 3.,
            color,
        });
        if selected {
            out.push(Item::Rect {
                area: area.grown(2. / self.zoom),
                radius: RADIUS + 2. / self.zoom,
                fill: gpui::transparent_black(),
                border: outline(2., colors.accent),
            });
        }
        let icon = match node {
            Some(node) => kind_icon(node.kind),
            None if card.id == OBJECTIVE => IconName::Target,
            None => IconName::GitMerge,
        };
        out.push(Item::Icon {
            icon,
            at: (card.x + 12., card.y + 9.),
            side: 13.,
            color,
        });
        self.texts(card, node, color, out, measure);
        if let Some(at) = pause_at(node, card) {
            out.push(Item::Icon {
                icon: IconName::Pause,
                at,
                side: 13.,
                color: colors.wait,
            });
        }
        if self.zoom >= MIN_THUMB_ZOOM {
            self.thumbs(card, out);
        }
        if !self.still() {
            self.tools(card, selected, out);
        }
    }

    fn texts(
        &self,
        card: &CardBox,
        node: Option<&GraphNode>,
        tone: Hsla,
        out: &mut Vec<Item>,
        measure: &mut Measure,
    ) {
        let Some(text) = self.texts.get(&card.id) else {
            return;
        };
        let colors = self.colors;
        let mut line = |content: &SharedString, x, y, width, size, bold, color, right| {
            if !content.is_empty() {
                out.push(Item::Text(Text {
                    content: content.clone(),
                    at: (card.x + x, card.y + y),
                    width,
                    size,
                    bold,
                    color,
                    right,
                }));
            }
        };
        line(&text.state, STATE_X, 8., STATE_W, 11., false, tone, false);
        // Le point de pause prend le bout de la ligne, avant le chevron.
        let model_x = STATE_X + STATE_W + 2.;
        let end = card.w - FOLD.0 - 4.;
        let end = if pause_at(node, card).is_some() {
            end - 16.
        } else {
            end
        };
        let room = end - model_x;
        line(&text.model, model_x, 8., room, 11., false, colors.dim, true);
        // Un nœud au travail montre ce qu'il fait plutôt que sa consigne.
        let activity = node
            .filter(|node| node.state.is_active())
            .and_then(|node| self.activity.get(&node.id))
            .map(super::translate_wait);
        let body = self.board.body(&card.id);
        let width = card.w - TEXT_PAD;
        let mut y = 26.;
        if body.1 < NODE_H + DETAIL.1 {
            let detail = activity.as_ref().unwrap_or(&text.detail);
            line(
                &text.title,
                12.,
                y,
                width,
                TITLE.0,
                true,
                colors.text,
                false,
            );
            line(detail, 12., 46., width, DETAIL.0, false, colors.dim, false);
        } else {
            let detail = activity.as_ref().unwrap_or(&text.long);
            let (titles, details) = self.wraps.of(&card.id, body, &text.title, detail, measure);
            for title in &titles {
                line(title, 12., y, width, TITLE.0, true, colors.text, false);
                y += TITLE.1;
            }
            y = y.max(26. + TITLE.1) + 3.;
            for detail in &details {
                line(detail, 12., y, width, DETAIL.0, false, colors.dim, false);
                y += DETAIL.1;
            }
        }
        let (foot, room) = (body.1 - 23., width - GRIP);
        line(&text.foot, 12., foot, room, 10., false, colors.dim, false);
    }

    /// Bande des vignettes : les médias les plus récents, et le nombre des autres.
    fn thumbs(&self, card: &CardBox, out: &mut Vec<Item>) {
        let colors = self.colors;
        let media = self.board.media(&card.id);
        let shown = self.board.thumbs_shown(&card.id, card.w);
        let body = self.board.body(&card.id).1;
        for (rank, item) in media.iter().take(shown).enumerate() {
            let (x, y) = Board::thumb_at(body, rank);
            let area = Area::new(card.x + x, card.y + y, THUMB_W, THUMB_H);
            out.push(Item::Thumb {
                path: item.thumb.clone(),
                area,
                radius: 3.,
                tile: colors.hover,
                color: colors.dim,
            });
            if !item.seen {
                // Pas encore regardé.
                out.push(Item::Rect {
                    area: Area::new(area.x + THUMB_W - 9., area.y + 3., 6., 6.),
                    radius: 3.,
                    fill: colors.accent,
                    border: None,
                });
            }
            let more = media.len() - shown;
            if rank + 1 == shown && more > 0 {
                let mut veil = colors.bg;
                veil.a = 0.7;
                out.push(Item::Rect {
                    area,
                    radius: 3.,
                    fill: veil,
                    border: None,
                });
                out.push(Item::Text(Text {
                    content: format!("+{more}").into(),
                    at: (area.x + 14., area.y + 11.),
                    width: 34.,
                    size: 12.,
                    bold: true,
                    color: colors.text,
                    right: false,
                }));
            }
        }
    }

    /// Ce qui sert à agir sur une carte : chevron, coin à tirer, poignée des liens.
    fn tools(&self, card: &CardBox, selected: bool, out: &mut Vec<Item>) {
        let colors = self.colors;
        let end = is_end(&card.id);
        if !end {
            let icon = if self.board.is_open(&card.id) {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            };
            out.push(Item::Icon {
                icon,
                at: (card.x + card.w - FOLD.0, card.y + FOLD.1),
                side: FOLD.2,
                color: colors.dim,
            });
        }
        if selected {
            let (right, bottom) = (card.x + card.w - 3., card.y + card.h - 3.);
            let line = |by: f64| {
                [
                    Step::Move((right - by, bottom)),
                    Step::Line((right, bottom - by)),
                ]
            };
            out.push(Item::Stroke {
                steps: [line(8.), line(4.)].concat(),
                width: 1.,
                color: colors.dim,
                dash: None,
            });
        }
        if self.board.editing() && !end {
            let (x, y) = self.board.handle_at(card);
            out.push(Item::Rect {
                area: Area::new(x, y, 0., 0.).grown(HANDLE_R),
                radius: HANDLE_R,
                fill: colors.panel,
                border: Some(Border {
                    width: 1.5 / self.zoom,
                    color: colors.accent,
                    dashed: false,
                }),
            });
        }
    }
}

/// Place de l'icône du point de pause, sur la carte d'un nœud qui en porte un.
pub fn pause_at(node: Option<&GraphNode>, card: &CardBox) -> Option<At> {
    let paused = node.is_some_and(|node| node.pause_after);
    paused.then_some((card.x + card.w - FOLD.0 - 16., card.y + 8.))
}

/// Taille qui montre tout le titre d'une carte (deux lignes si la largeur suffit, quatre au plus)
/// et tout son en-tête.
pub fn fitted(text: &CardText, paused: bool, measure: &mut Measure) -> At {
    const MAX_W: f64 = 380.;
    let mut w = ideuh_core::graph_model::layout::NODE_W;
    let mut lines = |w: f64| {
        let all = usize::MAX;
        wrap(&text.title, w - TEXT_PAD, all, (TITLE.0, true), measure).len()
    };
    while w < MAX_W && lines(w) > 2 {
        w += 8.;
    }
    let count = lines(w).clamp(1, TITLE_LINES);
    let model = measure(&text.model, 11., false);
    // Une unité de plus : la largeur mesurée tient sans être coupée.
    let head = STATE_X + STATE_W + 3. + model + FOLD.0 + 4. + if paused { 16. } else { 0. };
    let extra = f64::from(u32::try_from(count - 1).unwrap_or(0)) * TITLE.1;
    (w.max(head), NODE_H + extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dix unités par lettre.
    fn measure(text: &SharedString, _: f64, _: bool) -> f64 {
        f64::from(u32::try_from(text.chars().count()).unwrap()) * 10.
    }

    #[test]
    fn a_text_is_cut_between_words() {
        let text = "un deux trois quatre".into();
        let lines = |max| wrap(&text, 80., max, (13., false), &mut measure);
        assert_eq!(lines(9), ["un deux", "trois", "quatre"]);
        assert_eq!(lines(2), ["un deux", "trois quatre"], "le reste est gardé");
        assert_eq!(lines(1), ["un deux trois quatre"]);
        assert!(wrap(&"  ".into(), 80., 3, (13., false), &mut measure).is_empty());
        // Un mot trop long a sa ligne.
        let long = "a interminable b".into();
        let lines = wrap(&long, 50., 9, (13., false), &mut measure);
        assert_eq!(lines, ["a", "interminable", "b"]);
    }

    #[test]
    fn a_card_is_fitted_to_its_title() {
        let card = |title: &str| CardText {
            title: SharedString::from(title.to_string()),
            ..Default::default()
        };
        let short = fitted(&card("Court"), false, &mut measure);
        assert_eq!(short, (236., 88.));
        let long = fitted(&card(&"mot ".repeat(60)), false, &mut measure);
        assert!(long.0 >= 380. && long.1 == 88. + 3. * TITLE.1, "{long:?}");
    }

    #[test]
    fn a_pause_point_is_marked_on_its_card() {
        let base = tempfile::tempdir().unwrap();
        let mut node = super::super::state_tests::planned(base.path())
            .graph
            .nodes
            .remove(0);
        let card = CardBox {
            id: node.id.clone(),
            x: 10.,
            y: 20.,
            w: 236.,
            h: 88.,
        };
        assert_eq!(pause_at(Some(&node), &card), None);
        node.pause_after = true;
        assert_eq!(pause_at(Some(&node), &card), Some((208., 28.)));
        assert_eq!(pause_at(None, &card), None);
    }
}

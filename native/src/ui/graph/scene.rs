//! Contenu dessiné d'un graphe : une liste d'éléments en coordonnées du monde, peinte par le
//! canevas (`paint`) et par l'export en image (`export`). Les deux montrent donc la même chose.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{Hsla, SharedString};
use ideuh_core::graph_model::layout::{Dir, NODE_H, NODE_W, OBJECTIVE};
use ideuh_core::graph_model::selection::CardBox;
use ideuh_core::orchestrator::{NodeKind, NodeState};

use super::links::{Step, Writer, arrow, marching};
use super::paint::{Colors, kind_icon};
use super::state::{
    At, Board, FOLD_SIDE, HANDLE_R, LABEL_H, Link, OVERVIEW_ZOOM, THUMB_H, THUMB_W, is_end,
};
use super::timer;
use crate::ui::icons::IconName;
use crate::ui::motion;
use crate::ui::state_style::{self, StateStyle, Tone};
use crate::ui::style;

/// Titre et texte des cartes : corps, et hauteur d'une ligne.
const TITLE: (f64, f64) = (13., 17.);
const DETAIL: (f64, f64) = (11., 15.);
/// Type, état et pied d'une carte ; identifiant, à chasse fixe.
const LABEL: f64 = 11.5;
const FOOT: f64 = 10.;
const ID: f64 = 10.5;
/// Largeur d'un caractère à chasse fixe, en corps.
const MONO: f64 = 0.62;
/// Marge du texte d'une carte, à gauche et à droite.
const PAD: f64 = 12.;
/// Début d'un texte précédé d'une icône.
const AFTER_ICON: f64 = 31.;
const ICON: f64 = 13.;
/// Lignes d'une carte : type et identifiant, titre, puis l'état sous la dernière ligne du titre.
const KIND_Y: f64 = 10.;
const TITLE_Y: f64 = 32.;
const STATE_GAP: f64 = 9.;
/// De l'état au texte d'une carte agrandie, et place de son pied depuis le bas.
const DETAIL_GAP: f64 = 22.;
const FOOT_UP: f64 = 23.;
/// Lignes de titre au plus.
const TITLE_LINES: usize = 4;
/// Bulle du titre complet, en pixels : largeur du texte, marge, écart avec la carte.
const BUBBLE: (f64, f64, f64) = (280., 10., 6.);

/// Textes d'une carte, préparés quand le graphe change et non à chaque image.
#[derive(Default)]
pub struct CardText {
    pub kind: SharedString,
    /// Identifiant du nœud ; vide pour l'objectif et la fusion.
    pub id: SharedString,
    pub state: SharedString,
    pub title: SharedString,
    /// Message, commande ou consigne : sur une carte agrandie, et sous le nom d'un repère.
    pub detail: SharedString,
    pub foot: SharedString,
    /// Quand éteindra une extinction en attente : sur la carte repliée, à la place de l'état.
    pub when: Option<SharedString>,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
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
    /// À chasse fixe.
    pub mono: bool,
    pub color: Hsla,
    pub align: Align,
}

impl Text {
    /// Une ligne ordinaire, à gauche.
    fn new(content: &SharedString, at: At, width: f64, size: f64, color: Hsla) -> Self {
        Self {
            content: content.clone(),
            at,
            width,
            size,
            bold: false,
            mono: false,
            color,
            align: Align::Left,
        }
    }

    fn bold(self) -> Self {
        Self { bold: true, ..self }
    }

    fn mono(self) -> Self {
        Self { mono: true, ..self }
    }

    fn align(self, align: Align) -> Self {
        Self { align, ..self }
    }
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
    /// L'icône d'un travail en cours, tournée d'une fraction de tour.
    Turning {
        at: At,
        side: f64,
        color: Hsla,
        turn: f64,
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
        let (width, extra) = (size.0 - 2. * PAD, size.1 - NODE_H);
        let titles = whole(extra / TITLE.1).saturating_add(1).min(TITLE_LINES);
        let first = wrap(title, width, titles, (TITLE.0, true), measure);
        let used = TITLE_Y + lines_high(first.len(), TITLE.1) + STATE_GAP + DETAIL_GAP;
        let max = whole((size.1 - FOOT_UP - 3. - used) / DETAIL.1);
        let second = if max > 0 {
            wrap(detail, width, max, (DETAIL.0, false), measure)
        } else {
            Vec::new()
        };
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

fn lines_high(count: usize, line: f64) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(0)) * line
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
    /// Carte sous le pointeur.
    pub hovered: Option<&'a str>,
    /// Heure qu'il est, pour dire depuis quand un nœud travaille ; `None` : ne pas le dire.
    pub now: Option<i64>,
    /// Secondes dans le cycle des animations ; `None` : rien ne bouge.
    pub motion: Option<f64>,
}

/// Le nœud travaille, au lieu d'attendre son tour ou l'utilisateur : sa carte bouge.
pub fn works(state: NodeState) -> bool {
    matches!(state_style::node(state).tone, Tone::Run | Tone::Check)
}

/// Étapes d'un nœud agent : l'agent, ses vérifications, sa relecture, son intégration.
const STAGES: usize = 4;

/// Étape où en est un nœud ; `None` avant son départ, ou si rien ne dit où il s'est arrêté.
fn stage(state: NodeState) -> Option<usize> {
    match state {
        NodeState::Running | NodeState::Repairing => Some(0),
        NodeState::Verifying => Some(1),
        NodeState::Reviewing => Some(2),
        NodeState::Queued | NodeState::Integrating => Some(3),
        _ => None,
    }
}

/// `over` posé sur `under`, à hauteur de `part`.
fn mixed(under: Hsla, over: Hsla, part: f32) -> Hsla {
    under.blend(over.opacity(part))
}

impl Scene<'_> {
    /// Place dans un cycle de `seconds`, de 0 à 1 ; 0 quand rien ne bouge.
    fn cycle(&self, seconds: f64) -> f64 {
        self.motion.map_or(0., |at| (at / seconds).rem_euclid(1.))
    }

    /// `color`, qui respire.
    #[allow(clippy::cast_possible_truncation)]
    fn breathing(&self, color: Hsla) -> Hsla {
        color.opacity(motion::breath(self.cycle(motion::BREATH.into()) as f32))
    }

    /// Icône d'un état ; celle d'un travail en cours bouge.
    fn state_icon(&self, state: StateStyle, at: At, side: f64, color: Hsla) -> Item {
        match state.tone {
            _ if state.icon == IconName::LoaderCircle => Item::Turning {
                at,
                side,
                color,
                turn: self.cycle(1.),
            },
            tone => Item::Icon {
                icon: state.icon,
                at,
                side,
                color: match tone {
                    Tone::Run | Tone::Check => self.breathing(color),
                    _ => color,
                },
            },
        }
    }

    /// Mot d'un état, et depuis quand il dure.
    fn state_text(&self, id: &str, text: &CardText) -> SharedString {
        let node = self.board.node(id);
        let since = node.and_then(|node| timer::elapsed(node, self.now?));
        match since {
            Some(since) => format!("{} · {since}", text.state).into(),
            None => text.state.clone(),
        }
    }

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
        self.bubble(&mut out, measure);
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

    /// Longueurs d'un pointillé : jamais plus fin que quelques pixels.
    fn dash(&self, on: f64, off: f64) -> Option<[f64; 2]> {
        let least = 1_f64.max(1. / self.zoom);
        Some([on * least, off * least])
    }

    /// Liens et flèches, regroupés en un tracé par couleur et par trait : le GPU en reçoit dix au
    /// plus, pas des centaines. Plein quand la dépendance est satisfaite, pointillé sinon ; les
    /// traits avancent quand le nœud dont il vient travaille.
    fn links(&self, out: &mut Vec<Item>) {
        let colors = self.colors;
        let mut faint = colors.dim;
        faint.a = 0.7;
        // Ordinaire, dépendance intégrée, travail en cours, lien d'une carte sélectionnée, lien
        // sélectionné.
        let run = colors.tone(Tone::Run);
        let colors = [faint, colors.ok, run, colors.accent, colors.wait];
        // Pour chacun : en attente, puis satisfait.
        let mut lines: [[Vec<Step>; 2]; 5] = Default::default();
        let mut heads: [Vec<Step>; 5] = Default::default();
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
            let mut line = link.steps.clone();
            // Le trait s'arrête à la base de la flèche.
            match line.last_mut() {
                Some(Step::Cubic(_, control, end)) => {
                    *control = (control.0 - dx, control.1 - dy);
                    *end = base;
                }
                Some(Step::Line(end)) => *end = base,
                _ => {}
            }
            let source = self.board.node(&link.from);
            if self.motion.is_some() && source.is_some_and(|node| works(node.state)) {
                // Un pointillé d'avance par seconde.
                let least = 1_f64.max(1. / self.zoom);
                let (on, off) = (6. * least, 6. * least);
                let shift = self.cycle(1.) * (on + off);
                lines[kind][1].extend(marching(&line, on, off, shift));
            } else {
                lines[kind][usize::from(self.satisfied(link))].extend(line);
            }
            heads[kind].extend(arrow(tip, base, length));
        }
        for (kind, ((lines, head), color)) in lines.into_iter().zip(heads).zip(colors).enumerate() {
            // Ce qui est sélectionné ressort aussi par son épaisseur.
            let wider = if kind >= 2 { 1.6 } else { 1. };
            for (steps, dash) in lines.into_iter().zip([self.dash(5., 4.), None]) {
                if !steps.is_empty() {
                    out.push(Item::Stroke {
                        steps,
                        width: self.line_width() * wider,
                        color,
                        dash,
                    });
                }
            }
            if !head.is_empty() {
                out.push(Item::Fill { steps: head, color });
            }
        }
    }

    /// Ce dont ce lien dépend est fait : il ne retient plus rien.
    fn satisfied(&self, link: &Link) -> bool {
        let done = |node: &ideuh_core::orchestrator::GraphNode| node.state.is_done();
        link.from == OBJECTIVE || self.board.node(&link.from).is_some_and(done)
    }

    fn link_kind(&self, link: &Link) -> usize {
        let board = self.board;
        let chosen = |(from, to): &(String, String)| *from == link.from && *to == link.to;
        let ends = |id: &String| *id == link.from || *id == link.to;
        let marked = board.insertion().or(board.selected_link());
        if !self.still() && marked.is_some_and(chosen) {
            4
        } else if !self.still() && board.selected().iter().any(ends) {
            3
        } else {
            match board.node(&link.from).map(|node| node.state) {
                Some(NodeState::Merged) => 1,
                Some(state) if works(state) => 2,
                _ => 0,
            }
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
            let at = (label.x + 18., label.y + 1.5);
            let name = arc.label.clone().into();
            let color = self.colors.wait;
            labels.push(Item::Text(Text::new(&name, at, label.w - 23., 10., color)));
        }
        if !lines.is_empty() {
            out.push(Item::Stroke {
                steps: lines,
                width: self.line_width(),
                color,
                dash: self.dash(1.5, 3.5),
            });
            out.push(Item::Fill {
                steps: heads,
                color,
            });
            out.append(&mut labels);
        }
    }

    /// État d'une carte, et sa couleur ; aucun état pour l'objectif et la fusion.
    fn state(&self, id: &str) -> (Option<StateStyle>, Hsla) {
        let state = self
            .board
            .node(id)
            .map(|node| state_style::node(node.state));
        let color = state.map_or(self.colors.accent, |state| self.colors.tone(state.tone));
        (state, color)
    }

    fn card(&self, card: &CardBox, out: &mut Vec<Item>, measure: &mut Measure) {
        let (board, colors) = (self.board, self.colors);
        let (state, color) = self.state(&card.id);
        let tone = state.map_or(Tone::Idle, |state| state.tone);
        let selected = !self.still() && board.selected().contains(&card.id);
        let border = if board.is_invalid(&card.id) {
            colors.danger
        } else if selected {
            colors.accent
        } else {
            match tone {
                Tone::Wait | Tone::Error => color,
                Tone::Run | Tone::Check => self.breathing(color),
                Tone::Ok => mixed(colors.border, color, 0.45),
                Tone::Idle => colors.border,
            }
        };
        let works = matches!(tone, Tone::Run | Tone::Check);
        out.push(Item::Rect {
            area: Area::of(card),
            radius: f64::from(style::RADIUS_CARD),
            fill: if selected {
                colors.selection
            } else if tone == Tone::Idle {
                colors.panel
            } else {
                // Une teinte de l'état, assez faible pour que le texte garde son contraste.
                mixed(colors.raised, color, if works { 0.1 } else { 0.06 })
            },
            border: Some(Border {
                width: if selected || works { 2. } else { 1. } / self.zoom,
                color: border,
                dashed: state.is_none(),
            }),
        });
        let overview = !self.still() && self.zoom < OVERVIEW_ZOOM;
        if overview {
            self.silhouette(card, state, color, out);
        } else if state.is_none() {
            self.end(card, out);
            self.thumbs(card, out);
        } else {
            self.texts(card, out, measure);
            self.progress(card, color, out);
            self.thumbs(card, out);
        }
        if !self.still() {
            self.tools(card, selected, overview, out);
        }
    }

    /// Avancement, au bas d'une carte : une barre par étape pour un agent, une seule sinon. Un
    /// reflet parcourt celle en cours. Pas de pourcentage : un agent ne sait pas où il en est.
    fn progress(&self, card: &CardBox, color: Hsla, out: &mut Vec<Item>) {
        const HIGH: f64 = 3.;
        const GAP: f64 = 3.;
        let Some(node) = self.board.node(&card.id) else {
            return;
        };
        let now = stage(node.state);
        let merged = node.state == NodeState::Merged;
        if now.is_none() && !merged {
            return;
        }
        let count = match node.kind {
            NodeKind::Agent => STAGES,
            _ => 1,
        };
        let now = now.map(|now| now.min(count - 1));
        #[allow(clippy::cast_precision_loss)]
        let (parts, width) = (count as f64, card.w - 2. * PAD);
        let part = (width - GAP * (parts - 1.)) / parts;
        let y = card.y + self.board.body(&card.id).1 - HIGH - 4.;
        let mut bar = |x: f64, w: f64, fill: Hsla| {
            out.push(Item::Rect {
                area: Area::new(x, y, w, HIGH),
                radius: HIGH / 2.,
                fill,
                border: None,
            });
        };
        let mut x = card.x + PAD;
        for rank in 0..count {
            let done = merged || now.is_some_and(|now| rank < now);
            if done {
                bar(x, part, self.colors.ok.opacity(0.75));
            } else if now == Some(rank) {
                bar(x, part, color.opacity(0.35));
                // Entre par la gauche, sort par la droite.
                let shine = part * 0.4;
                let left = match self.motion {
                    Some(_) => self.cycle(1.5) * (part + shine) - shine,
                    None => 0.,
                };
                let (from, to) = (left.max(0.), (left + shine).min(part));
                if works(node.state) && to > from {
                    bar(x + from, to - from, color);
                }
            } else {
                bar(x, part, self.colors.dim.opacity(0.22));
            }
            x += part + GAP;
        }
    }

    /// De loin : l'icône de l'état et l'identifiant, à taille constante à l'écran.
    fn silhouette(
        &self,
        card: &CardBox,
        state: Option<StateStyle>,
        color: Hsla,
        out: &mut Vec<Item>,
    ) {
        let side = (16. / self.zoom).min(card.h * 0.6).min(card.w * 0.6);
        let id = self.texts.get(&card.id).map(|text| &text.id);
        let (size, gap) = (11. / self.zoom, 5. / self.zoom);
        let width = |id: &SharedString| mono_width(id, size);
        let fits = |id: &&SharedString| {
            !id.is_empty() && side + gap + width(id) <= card.w - 2. * gap && size * 1.3 <= card.h
        };
        let id = id.filter(fits);
        let all = side + id.map_or(0., |id| gap + width(id));
        let x = card.x + (card.w - all) / 2.;
        let middle = card.y + card.h / 2.;
        let at = (x, middle - side / 2.);
        out.push(match state {
            Some(state) => self.state_icon(state, at, side, color),
            None => Item::Icon {
                icon: end_icon(&card.id),
                at,
                side,
                color,
            },
        });
        if let Some(id) = id {
            let at = (x + side + gap, middle - size * 0.65);
            // Un peu de marge : la mesure est approchée, et rien ne doit être coupé.
            let line = Text::new(id, at, width(id) + gap, size, self.colors.soft);
            out.push(Item::Text(line.mono()));
        }
    }

    /// Objectif ou fusion : un repère, son icône et son nom au milieu.
    fn end(&self, card: &CardBox, out: &mut Vec<Item>) {
        const SIDE: f64 = 20.;
        let colors = self.colors;
        let (width, height) = self.board.body(&card.id);
        let top = card.y + (height - NODE_H) / 2.;
        out.push(Item::Icon {
            icon: end_icon(&card.id),
            at: (card.x + (width - SIDE) / 2., top + 13.),
            side: SIDE,
            color: colors.accent,
        });
        let Some(text) = self.texts.get(&card.id) else {
            return;
        };
        let (x, room) = (card.x + PAD, width - 2. * PAD);
        let name = Text::new(&text.title, (x, top + 38.), room, TITLE.0, colors.text);
        let detail = Text::new(&text.detail, (x, top + 59.), room, DETAIL.0, colors.soft);
        out.push(Item::Text(name.bold().align(Align::Center)));
        out.push(Item::Text(detail.align(Align::Center)));
    }

    fn texts(&self, card: &CardBox, out: &mut Vec<Item>, measure: &mut Measure) {
        let (Some(node), Some(text)) = (self.board.node(&card.id), self.texts.get(&card.id)) else {
            return;
        };
        let colors = self.colors;
        let state = state_style::node(node.state);
        let tone = colors.tone(state.tone);
        let (x, y) = (card.x + PAD, card.y);
        let width = card.w - 2. * PAD;
        let icon = |icon, y, color| Item::Icon {
            icon,
            at: (x, y),
            side: ICON,
            color,
        };
        // Type à gauche, identifiant à droite ; un identifiant très long laisse sa place au type.
        let id = (mono_width(&text.id, ID) + 2.).min(width * 0.5);
        let after = card.x + AFTER_ICON;
        let end = x + width;
        out.push(icon(kind_icon(node.kind), y + KIND_Y + 1., colors.soft));
        let kind = (after, y + KIND_Y);
        let kind = Text::new(&text.kind, kind, end - id - 6. - after, LABEL, colors.soft);
        out.push(Item::Text(kind));
        let at = (end - id, y + KIND_Y + 1.);
        let line = Text::new(&text.id, at, id, ID, colors.dim);
        out.push(Item::Text(line.mono().align(Align::Right)));

        // Un nœud au travail montre ce qu'il fait plutôt que sa consigne.
        let activity = Some(node).filter(|node| node.state.is_active());
        let activity = activity.and_then(|node| self.activity.get(&node.id));
        let activity = activity.map(super::translate_wait);
        let body = self.board.body(&card.id);
        let large = body.1 >= NODE_H + TITLE.1;
        let (titles, details) = if large {
            let detail = activity.as_ref().unwrap_or(&text.detail);
            self.wraps.of(&card.id, body, &text.title, detail, measure)
        } else {
            (vec![text.title.clone()], Vec::new())
        };
        let mut top = y + TITLE_Y;
        for title in &titles {
            let line = Text::new(title, (x, top), width, TITLE.0, colors.text);
            out.push(Item::Text(line.bold()));
            top += TITLE.1;
        }
        top = top.max(y + TITLE_Y + TITLE.1) + STATE_GAP;

        out.push(self.state_icon(state, (x, top + 1.), ICON, tone));
        // Le chevron et le point de pause prennent le bout de cette ligne.
        let paused = node.pause_after;
        let room = state_room(card.w, paused);
        if paused {
            let (fold_x, fold_y) = self.board.fold_at(card);
            out.push(Item::Icon {
                icon: IconName::Pause,
                at: (fold_x - ICON - 5., fold_y),
                side: ICON,
                color: colors.wait,
            });
        }
        let when = text.when.as_ref().filter(|_| !large);
        let told = when.map_or_else(|| self.state_text(&card.id, text), Clone::clone);
        out.push(Item::Text(Text::new(
            &told,
            (after, top),
            room,
            LABEL,
            tone,
        )));
        if let Some(activity) = activity.filter(|_| details.is_empty()) {
            let used = measure(&told, LABEL, false) + 8.;
            if room - used > 24. {
                let at = (after + used, top + 0.5);
                let line = Text::new(&activity, at, room - used, DETAIL.0, colors.dim);
                out.push(Item::Text(line));
            }
        }
        if !details.is_empty() {
            top += DETAIL_GAP;
            for detail in &details {
                let line = Text::new(detail, (x, top), width, DETAIL.0, colors.soft);
                out.push(Item::Text(line));
                top += DETAIL.1;
            }
            let at = (x, y + body.1 - FOOT_UP);
            // Le chevron reste au bout, même sur une carte agrandie.
            let foot = Text::new(&text.foot, at, room, FOOT, colors.dim);
            out.push(Item::Text(foot));
        }
    }

    /// Titre complet, état et identifiant de la carte survolée, sinon de la seule sélectionnée :
    /// quand sa carte ne peut pas les montrer. À taille constante à l'écran.
    fn bubble(&self, out: &mut Vec<Item>, measure: &mut Measure) {
        let Some(visible) = self.visible.filter(|_| self.board.gesture().is_none()) else {
            return;
        };
        let single = match self.board.selected() {
            [id] => Some(id.as_str()),
            _ => None,
        };
        let Some(id) = self.hovered.or(single) else {
            return;
        };
        let card = self.board.cards().iter().find(|card| card.id == id);
        let card = card.filter(|card| visible.touches(Area::of(card)));
        let (Some(card), Some(text)) = (card, self.texts.get(id)) else {
            return;
        };
        let body = self.board.body(id);
        // De près, seulement si la carte coupe son titre, ou quand elle éteint.
        let room = body.0 - 2. * PAD;
        let large = body.1 >= NODE_H + TITLE.1;
        let paused = self.board.node(id).is_some_and(|node| node.pause_after);
        let when = text.when.as_ref();
        let cut = !large
            && when.is_some_and(|when| measure(when, LABEL, false) > state_room(body.0, paused));
        let titled = is_end(id) || large || measure(&text.title, TITLE.0, true) <= room;
        if self.zoom >= OVERVIEW_ZOOM && titled && !cut {
            return;
        }
        let colors = self.colors;
        let unit = 1. / self.zoom;
        let (room, pad, gap) = BUBBLE;
        // Mis en page en pixels, puis ramené au monde.
        let title = (TITLE.0, true);
        let lines = wrap(&text.title, room, TITLE_LINES, title, measure);
        let widths = lines.iter().map(|line| measure(line, TITLE.0, true));
        let widest = widths.fold(0., f64::max);
        let (state, tone) = self.state(id);
        let below = match (state, when) {
            (Some(_), Some(when)) => when.clone(),
            (Some(_), None) => {
                SharedString::from(format!("{} · {}", self.state_text(id, text), text.id))
            }
            (None, _) => text.detail.clone(),
        };
        let indent = if state.is_some() { ICON + 6. } else { 0. };
        let second = indent + measure(&below, LABEL, false);
        let width = widest.max(second).min(room) + 1.;
        // La phrase d'une extinction se lit en entier ; le reste tient sur une ligne.
        let below = match when {
            Some(_) => wrap(&below, width - indent, TITLE_LINES, (LABEL, false), measure),
            None => vec![below],
        };
        let high = lines_high(lines.len(), TITLE.1);
        let (w, h) = (
            (width + 2. * pad) * unit,
            (high + 2. * pad + 4. + lines_high(below.len(), DETAIL.1)) * unit,
        );
        // Au-dessus de la carte, ou dessous s'il n'y a pas la place ; jamais hors du canevas.
        let last = (visible.x + visible.w - w - gap * unit).max(visible.x);
        let x = (card.x + (card.w - w) / 2.).clamp(visible.x.min(last), last);
        let above = card.y - h - gap * unit;
        let y = if above >= visible.y {
            above
        } else {
            card.y + card.h + gap * unit
        };
        out.push(Item::Rect {
            area: Area::new(x, y, w, h),
            radius: f64::from(style::RADIUS_CARD) * unit,
            fill: colors.raised,
            border: Some(Border {
                width: unit,
                color: colors.border,
                dashed: false,
            }),
        });
        let at = |dx: f64, dy: f64| (x + (pad + dx) * unit, y + (pad + dy) * unit);
        let mut top = 0.;
        for line in &lines {
            let line = Text::new(line, at(0., top), width * unit, TITLE.0 * unit, colors.text);
            out.push(Item::Text(line.bold()));
            top += TITLE.1;
        }
        top += 4.;
        if let Some(state) = state {
            out.push(self.state_icon(state, at(0., top + 1.), ICON * unit, tone));
        }
        let room = (width - indent) * unit;
        for below in &below {
            let line = Text::new(below, at(indent, top), room, LABEL * unit, colors.soft);
            out.push(Item::Text(line));
            top += DETAIL.1;
        }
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
                let count = format!("+{more}").into();
                let line = Text::new(&count, (area.x, area.y + 11.), area.w, 12., colors.text);
                out.push(Item::Text(line.bold().align(Align::Center)));
            }
        }
    }

    /// Ce qui sert à agir sur une carte : chevron, coin à tirer, poignée des liens.
    fn tools(&self, card: &CardBox, selected: bool, overview: bool, out: &mut Vec<Item>) {
        let colors = self.colors;
        let end = is_end(&card.id);
        let open = self.board.is_open(&card.id);
        let used = open || selected || self.hovered == Some(card.id.as_str());
        if !end && !overview && used {
            let icon = if open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            };
            out.push(Item::Icon {
                icon,
                at: self.board.fold_at(card),
                side: FOLD_SIDE,
                color: colors.dim,
            });
        }
        if selected && !overview {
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
        if self.board.editing() {
            // L'entrée est plus petite : la sortie reste le geste principal.
            let entry = (self.board.entry_at(card), HANDLE_R - 1.5);
            let entry = (!end && self.board.node_editable(&card.id)).then_some(entry);
            let exit = (self.board.handle_at(card), HANDLE_R);
            let exit = self.board.has_exit(&card.id).then_some(exit);
            for ((x, y), side) in entry.into_iter().chain(exit) {
                out.push(Item::Rect {
                    area: Area::new(x, y, 0., 0.).grown(side),
                    radius: side,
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
}

/// Icône de l'objectif ou de la fusion.
fn end_icon(id: &str) -> IconName {
    if id == OBJECTIVE {
        IconName::Target
    } else {
        IconName::GitMerge
    }
}

/// Place du mot d'état sur une carte large de `w` : le chevron et la pause prennent le bout.
fn state_room(w: f64, paused: bool) -> f64 {
    let pause = if paused { ICON + 5. } else { 0. };
    w - PAD - AFTER_ICON - FOLD_SIDE - 6. - pause
}

fn mono_width(text: &str, size: f64) -> f64 {
    f64::from(u32::try_from(text.chars().count()).unwrap_or(0)) * size * MONO
}

/// Taille qui montre tout le titre d'une carte (deux lignes si la largeur suffit, quatre au plus)
/// et tout son en-tête.
pub fn fitted(text: &CardText, measure: &mut Measure) -> At {
    const MAX_W: f64 = 380.;
    let mut w = NODE_W;
    let mut lines = |w: f64| {
        let all = usize::MAX;
        wrap(&text.title, w - 2. * PAD, all, (TITLE.0, true), measure).len()
    };
    while w < MAX_W && lines(w) > 2 {
        w += 8.;
    }
    let count = lines(w).clamp(1, TITLE_LINES);
    // Une unité de plus : la largeur mesurée tient sans être coupée.
    let kind = AFTER_ICON + measure(&text.kind, LABEL, false) + 1.;
    // L'identifiant ne prend jamais plus de la moitié de la carte.
    let head = (kind + 8. + mono_width(&text.id, ID) + PAD).min(MAX_W);
    (w.max(head), NODE_H + lines_high(count - 1, TITLE.1))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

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
        let short = fitted(&card("Court"), &mut measure);
        assert_eq!(short, (236., 88.));
        let long = fitted(&card(&"mot ".repeat(60)), &mut measure);
        assert!(long.0 >= 380. && long.1 == 88. + 3. * TITLE.1, "{long:?}");
    }

    /// Ce qui est dessiné d'un graphe de quatre nœuds (a -> b -> c, et d seul).
    fn drawn(
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut Board),
        visible: Option<Area>,
        zoom: f64,
        hovered: Option<&str>,
    ) -> Vec<Item> {
        drawn_at(cx, change, visible, zoom, hovered, None)
    }

    fn drawn_at(
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut Board),
        visible: Option<Area>,
        zoom: f64,
        hovered: Option<&str>,
        motion: Option<f64>,
    ) -> Vec<Item> {
        drawn_with(cx, change, visible, zoom, hovered, motion, None)
    }

    /// Comme `drawn_at`, une carte disant quand elle éteint.
    fn drawn_with(
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut Board),
        visible: Option<Area>,
        zoom: f64,
        hovered: Option<&str>,
        motion: Option<f64>,
        when: Option<(&str, &'static str)>,
    ) -> Vec<Item> {
        let base = tempfile::tempdir().unwrap();
        let mut graph = super::super::state_tests::planned(base.path());
        graph.graph.nodes[0].state = NodeState::Merged;
        graph.graph.nodes[1].pause_after = true;
        if motion.is_some() {
            // b travaille depuis 65 secondes.
            graph.graph.nodes[1].state = NodeState::Running;
            graph.graph.nodes[1].since = Some(1000);
        }
        let mut board = Board::new(graph);
        change(&mut board);
        let text = |card: &CardBox| {
            let text = CardText {
                id: card.id.clone().into(),
                title: format!("Titre {}", card.id).into(),
                state: "État".into(),
                when: when
                    .filter(|(id, _)| *id == card.id)
                    .map(|(_, when)| when.into()),
                ..Default::default()
            };
            (card.id.clone(), text)
        };
        let texts = board.cards().iter().map(text).collect();
        cx.update(|cx| {
            gpui_component::init(cx);
            let scene = Scene {
                board: &board,
                texts: &texts,
                activity: &HashMap::new(),
                wraps: &Wraps::default(),
                colors: &Colors::new(cx),
                zoom,
                visible,
                hovered,
                now: Some(1065),
                motion,
            };
            scene.items(&mut measure)
        })
    }

    fn has_text(items: &[Item], wanted: &str) -> bool {
        let is = |item: &Item| matches!(item, Item::Text(text) if text.content.as_ref() == wanted);
        items.iter().any(is)
    }

    fn icons(items: &[Item], wanted: IconName) -> usize {
        let is = |item: &&Item| matches!(item, Item::Icon { icon, .. } if *icon == wanted);
        items.iter().filter(is).count()
    }

    const EVERYTHING: Area = Area {
        x: -5000.,
        y: -5000.,
        w: 10_000.,
        h: 10_000.,
    };

    #[gpui::test]
    fn a_card_loses_its_title_from_afar_but_not_its_state(cx: &mut TestAppContext) {
        let near = drawn(cx, |_| {}, Some(EVERYTHING), 1., None);
        assert!(has_text(&near, "Titre a") && has_text(&near, "a"));
        assert_eq!(icons(&near, IconName::CircleCheck), 1);
        assert_eq!(icons(&near, IconName::Pause), 1, "le point de pause de b");
        let far = drawn(cx, |_| {}, Some(EVERYTHING), 0.3, None);
        assert!(!has_text(&far, "Titre a") && has_text(&far, "a"));
        assert_eq!(icons(&far, IconName::CircleCheck), 1);
        // Survolée ou seule sélectionnée, son titre complet revient.
        let hovered = drawn(cx, |_| {}, Some(EVERYTHING), 0.3, Some("a"));
        assert!(has_text(&hovered, "Titre a") && !has_text(&hovered, "Titre b"));
        let select = |board: &mut Board| board.select(vec!["b".into()]);
        let selected = drawn(cx, select, Some(EVERYTHING), 0.3, None);
        assert!(has_text(&selected, "Titre b"));
        // L'image exportée garde tout.
        assert!(has_text(&drawn(cx, |_| {}, None, 0.3, None), "Titre a"));
    }

    #[gpui::test]
    fn a_folded_shutdown_says_when_in_place_of_its_state(cx: &mut TestAppContext) {
        let when = "Éteindra après la fusion, pas avant le 31/12/2026 23:30";
        let scene = |cx: &mut TestAppContext, open: bool, hovered| {
            let change = |board: &mut Board| {
                if open {
                    board.toggle_fold("a");
                }
            };
            let told = Some(("a", when));
            drawn_with(cx, change, Some(EVERYTHING), 1., hovered, None, told)
        };
        let count = |items: &[Item], wanted: &str| {
            let is = |item: &&Item| matches!(item, Item::Text(t) if t.content.as_ref() == wanted);
            items.iter().filter(is).count()
        };
        let folded = scene(cx, false, None);
        assert_eq!(count(&folded, when), 1);
        assert_eq!(count(&folded, "État"), 3, "les trois autres cartes");
        // Trop longue pour la carte : au survol, la bulle la donne en entier.
        let hovered = scene(cx, false, Some("a"));
        assert!(hovered.len() > folded.len());
        // Dépliée, la carte dit son état.
        assert_eq!(count(&scene(cx, true, None), "État"), 4);
    }

    #[gpui::test]
    fn a_satisfied_dependency_is_solid_and_the_others_are_dashed(cx: &mut TestAppContext) {
        let items = drawn(cx, |_| {}, Some(EVERYTHING), 1., None);
        let starts = |solid: bool| -> usize {
            let strokes = items.iter().filter_map(|item| match item {
                Item::Stroke { steps, dash, .. } if dash.is_none() == solid => Some(steps),
                _ => None,
            });
            let moves = |step: &&Step| matches!(step, Step::Move(_));
            strokes
                .map(|steps| steps.iter().filter(moves).count())
                .sum()
        };
        // Objectif vers a et d, a vers b ; restent b vers c, puis c et d vers la fusion.
        assert_eq!((starts(true), starts(false)), (3, 3));
    }

    #[gpui::test]
    fn what_is_off_screen_is_left_out_but_not_the_links_that_cross(cx: &mut TestAppContext) {
        let mut link = None;
        drawn(
            cx,
            |board| link = board.links().iter().find(|l| l.from == "b").map(|l| l.ends),
            Some(EVERYTHING),
            1.,
            None,
        );
        // Entre b et c, sans toucher ni l'une ni l'autre.
        let ends = link.unwrap();
        let between = Area::new(ends.x1 + 20., ends.y1 - 5., ends.x2 - ends.x1 - 40., 10.);
        let items = drawn(cx, |_| {}, Some(between), 1., None);
        let kinds = |check: fn(&&Item) -> bool| items.iter().filter(check).count();
        assert_eq!(kinds(|item| matches!(item, Item::Rect { .. })), 0);
        assert_eq!(kinds(|item| matches!(item, Item::Stroke { .. })), 1);
    }

    #[gpui::test]
    fn a_working_node_moves_and_says_since_when(cx: &mut TestAppContext) {
        let mut at = |motion| drawn_at(cx, |_| {}, Some(EVERYTHING), 1., None, Some(motion));
        let (first, later) = (at(0.), at(0.25));
        assert!(has_text(&first, "État · 1:05"), "depuis quand b travaille");
        assert!(has_text(&first, "État"), "les autres n'ont pas de durée");
        let turns = |items: &[Item]| -> Vec<f64> {
            let turn = items.iter().filter_map(|item| match item {
                Item::Turning { turn, .. } => Some(*turn),
                _ => None,
            });
            turn.collect()
        };
        assert_eq!((turns(&first), turns(&later)), (vec![0.], vec![0.25]));
        // Sa carte, ses liens et son avancement bougent ; ce qui ne travaille pas reste en place.
        let moved = first.iter().filter(|item| !later.contains(item)).count();
        assert!((3..=6).contains(&moved), "{moved} éléments ont bougé");
        assert_eq!(at(6.), first, "le cycle se referme sans saut");
    }
}

//! Peinture du canevas, en mode immédiat : une seule passe, et rien n'est envoyé à gpui pour ce
//! qui sort du volet. C'est ce qui garde 200 nœuds fluides (mesures du prototype : `PROTO.md`).

use std::collections::HashMap;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, FillOptions, FillRule, Font, FontWeight, Hsla,
    PathBuilder, PathStyle, Pixels, Point, Rgba, SharedString, TextAlign, TextRun,
    TransformationMatrix, Window, fill, point, px, quad, size,
};
use gpui_component::ActiveTheme;
use ideuh_core::graph_model::layout::{MERGE, NODE_H, OBJECTIVE};
use ideuh_core::graph_model::selection::{CardBox, rect_between};
use ideuh_core::orchestrator::{GraphNode, NodeKind, NodeState};

use super::media::Thumbs;
use super::state::{
    At, Board, Camera, Gesture, HANDLE_R, Link, MIN_THUMB_ZOOM, THUMB_H, THUMB_W, THUMBS, is_end,
};
use crate::theme;
use crate::ui::icons::IconName;

/// Sous cette taille à l'écran (en pixels), un texte est illisible : il n'est pas dessiné.
const MIN_FONT: f32 = 4.;

/// Ton d'un état : le même partout où un nœud est montré.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Idle,
    Run,
    /// Attend l'utilisateur.
    Wait,
    Ok,
    Error,
}

pub fn tone(state: NodeState) -> Tone {
    match state {
        NodeState::Merged => Tone::Ok,
        NodeState::Failed => Tone::Error,
        NodeState::Blocked => Tone::Wait,
        state if state.is_active() => Tone::Run,
        _ => Tone::Idle,
    }
}

pub fn kind_icon(kind: NodeKind) -> IconName {
    match kind {
        NodeKind::Agent => IconName::Bot,
        NodeKind::Shell => IconName::Terminal,
        NodeKind::Human => IconName::Flag,
        NodeKind::Approval => IconName::BadgeCheck,
        NodeKind::Check => IconName::ListChecks,
        NodeKind::Test => IconName::FlaskConical,
        NodeKind::Review => IconName::ScanEye,
        NodeKind::Explore => IconName::Telescope,
        NodeKind::Notify => IconName::Bell,
    }
}

/// Une couleur de la palette du thème.
fn color(hex: &str) -> Hsla {
    Rgba::try_from(hex).unwrap_or_default().into()
}

struct Colors {
    bg: Hsla,
    panel: Hsla,
    hover: Hsla,
    border: Hsla,
    text: Hsla,
    dim: Hsla,
    accent: Hsla,
    ok: Hsla,
    wait: Hsla,
    danger: Hsla,
    shadow: Hsla,
}

impl Colors {
    fn new(cx: &App) -> Self {
        let p = theme::palette(cx);
        Self {
            bg: color(p.bg),
            panel: color(p.bg_panel),
            hover: color(p.bg_hover),
            border: color(p.border_soft),
            text: color(p.text),
            dim: color(p.text_dim),
            accent: color(p.accent),
            ok: color(p.git_added),
            wait: color(p.warning),
            danger: color(p.danger),
            shadow: color(p.shadow),
        }
    }

    fn tone(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Idle => self.dim,
            Tone::Run => self.accent,
            Tone::Wait => self.wait,
            Tone::Ok => self.ok,
            Tone::Error => self.danger,
        }
    }
}

/// Couleur d'un ton hors du canevas (listes, onglets).
pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    Colors::new(cx).tone(tone)
}

/// Textes d'une carte, préparés quand le graphe change et non à chaque image.
#[derive(Default)]
pub struct CardText {
    /// État, ou nom de la carte de l'objectif et de celle de la fusion.
    pub state: SharedString,
    pub model: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
    pub foot: SharedString,
}

pub struct Scene<'a> {
    pub board: &'a Board,
    pub texts: &'a HashMap<String, CardText>,
    /// Ce que fait l'agent d'un nœud en ce moment.
    pub activity: &'a HashMap<String, SharedString>,
    pub thumbs: &'a Thumbs,
}

/// Outils de dessin d'une image, communs à toutes les cartes.
struct Brush<'a> {
    camera: Camera,
    bounds: Bounds<Pixels>,
    colors: &'a Colors,
    font: Font,
    bold: Font,
}

#[allow(clippy::cast_possible_truncation)]
fn pixels(value: f64) -> Pixels {
    px(value as f32)
}

impl Brush<'_> {
    fn at(&self, x: f64, y: f64) -> Point<Pixels> {
        let (x, y) = self.camera.to_screen((x, y));
        self.bounds.origin + point(pixels(x), pixels(y))
    }

    fn len(&self, value: f64) -> Pixels {
        pixels(value * self.camera.zoom)
    }

    fn block(&self, x: f64, y: f64, w: f64, h: f64) -> Bounds<Pixels> {
        Bounds::new(self.at(x, y), size(self.len(w), self.len(h)))
    }

    /// Une ligne de texte, coupée à `width`. gpui garde d'une image à l'autre la mise en forme d'un
    /// texte inchangé : pas de second cache ici. La taille est arrondie au demi-pixel : un zoom
    /// continu réutilise ainsi les glyphes déjà tramés au lieu d'en créer à chaque image.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        content: &SharedString,
        (x, y): (f64, f64),
        width: f64,
        font_size: f64,
        font: &Font,
        color: Hsla,
        align_right: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let font_size = (self.len(font_size) * 2.).round() / 2.;
        if font_size < px(MIN_FONT) || content.is_empty() {
            return;
        }
        let shape = |content: SharedString, window: &mut Window| {
            let run = TextRun {
                len: content.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let system = window.text_system();
            system.shape_line(content, font_size, &[run], None)
        };
        let room = self.len(width);
        let mut line = shape(content.clone(), window);
        if line.width() > room {
            let cut = line.closest_index_for_x((room - font_size).max(px(0.)));
            let kept = content.get(..cut).unwrap_or_default().trim_end();
            line = shape(format!("{kept}…").into(), window);
        }
        let mut origin = self.at(x, y);
        if align_right {
            origin.x += (room - line.width()).max(px(0.));
        }
        let height = font_size * 1.3;
        if let Err(error) = line.paint(origin, height, TextAlign::Left, None, window, cx) {
            eprintln!("[ideuh] graphe : texte impossible : {error:#}");
        }
    }

    fn icon(&self, icon: IconName, x: f64, y: f64, side: f64, color: Hsla, cx: &mut Drawing) {
        if self.len(side) < px(MIN_FONT) {
            return;
        }
        let area = self.block(x, y, side, side);
        let unit = TransformationMatrix::unit();
        let painted = cx
            .window
            .paint_svg(area, icon.path(), None, unit, color, cx.app);
        if let Err(error) = painted {
            eprintln!("[ideuh] graphe : icône impossible : {error:#}");
        }
    }
}

/// Où dessiner.
struct Drawing<'a> {
    window: &'a mut Window,
    app: &'a mut App,
}

/// Dessine le graphe et rend les miniatures visibles qui restent à charger.
pub fn paint(
    scene: &Scene,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<String> {
    let mut missing = Vec::new();
    let Some(camera) = scene.board.camera() else {
        return missing;
    };
    let colors = Colors::new(cx);
    let font = gpui::font(cx.theme().font_family.clone());
    let mut bold = font.clone();
    bold.weight = FontWeight::SEMIBOLD;
    let brush = Brush {
        camera,
        bounds,
        colors: &colors,
        font,
        bold,
    };
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, colors.bg));
        dots(&brush, window);
        links(scene.board, &brush, window);
        for card in scene.board.cards() {
            let area = brush.block(card.x, card.y, card.w, card.h);
            // La poignée dépasse un peu de la carte.
            if area.dilate(brush.len(HANDLE_R)).intersects(&bounds) {
                paint_card(scene, card, &brush, &mut missing, window, cx);
            }
        }
        gesture(scene.board, &brush, window);
    });
    missing
}

/// Fond pointillé, abandonné quand les points se toucheraient.
fn dots(brush: &Brush, window: &mut Window) {
    let step = 22. * brush.camera.zoom;
    if step < 14. {
        return;
    }
    let (width, height) = (
        f64::from(f32::from(brush.bounds.size.width)),
        f64::from(f32::from(brush.bounds.size.height)),
    );
    let mut y = brush.camera.y.rem_euclid(step);
    while y < height {
        let mut x = brush.camera.x.rem_euclid(step);
        while x < width {
            let origin = brush.bounds.origin + point(pixels(x), pixels(y));
            let dot = Bounds::new(origin, size(px(1.5), px(1.5)));
            window.paint_quad(fill(dot, brush.colors.border));
            x += step;
        }
        y += step;
    }
}

/// Courbes et flèches, regroupées en un tracé par couleur : le GPU en reçoit quatre, pas des
/// centaines.
fn links(board: &Board, brush: &Brush, window: &mut Window) {
    let zoom = brush.camera.zoom;
    let width = pixels((1.5 * zoom).clamp(0.75, 3.));
    let mut faint = brush.colors.dim;
    faint.a = 0.55;
    // Ordinaire, dépendance intégrée, lien d'une carte sélectionnée, lien sélectionné.
    let colors = [
        faint,
        brush.colors.ok,
        brush.colors.accent,
        brush.colors.wait,
    ];
    let mut lines = colors.map(|_| (PathBuilder::stroke(width), 0));
    let mut arrows = colors.map(|_| {
        PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
            fill_rule: FillRule::NonZero,
        }))
    });
    let arrow = pixels((7. * zoom).clamp(3., 12.));
    for link in board.links() {
        let ends = link.ends;
        let (start, end) = (brush.at(ends.x1, ends.y1), brush.at(ends.x2, ends.y2));
        let reach = brush.len(link.reach());
        let (c1, c2) = (point(start.x + reach, start.y), point(end.x - reach, end.y));
        // La courbe reste dans l'enveloppe de ses quatre points.
        let hull = Bounds::from_corners(
            point(start.x.min(c2.x) - arrow, start.y.min(end.y) - arrow),
            point(end.x.max(c1.x) + arrow, start.y.max(end.y) + arrow),
        );
        if !hull.intersects(&brush.bounds) {
            continue;
        }
        let kind = link_kind(board, link);
        let base = point(end.x - arrow, end.y);
        let (line, count) = &mut lines[kind];
        line.move_to(start);
        line.cubic_bezier_to(base, c1, point(c2.x - arrow, c2.y));
        *count += 1;
        let head = &mut arrows[kind];
        head.move_to(end);
        head.line_to(point(base.x, base.y - arrow * 0.6));
        head.line_to(point(base.x, base.y + arrow * 0.6));
        head.close();
    }
    for (((line, count), head), color) in lines.into_iter().zip(arrows).zip(colors) {
        if count > 0 {
            stroke(line, color, window);
            stroke(head, color, window);
        }
    }
}

fn link_kind(board: &Board, link: &Link) -> usize {
    let chosen = |(from, to): &(String, String)| *from == link.from && *to == link.to;
    if board.selected_link().is_some_and(chosen) {
        3
    } else if board
        .selected()
        .iter()
        .any(|id| *id == link.from || *id == link.to)
    {
        2
    } else {
        let merged = |id| board.node(id).is_some_and(|n| n.state == NodeState::Merged);
        usize::from(merged(&link.from))
    }
}

fn stroke(builder: PathBuilder, color: Hsla, window: &mut Window) {
    match builder.build() {
        Ok(path) => window.paint_path(path, color),
        Err(error) => eprintln!("[ideuh] graphe : tracé impossible : {error:#}"),
    }
}

fn paint_card(
    scene: &Scene,
    card: &CardBox,
    brush: &Brush,
    missing: &mut Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let (board, colors) = (scene.board, brush.colors);
    let node = board.node(&card.id);
    let end = is_end(&card.id);
    let color = match node {
        Some(node) => colors.tone(tone(node.state)),
        None => colors.accent,
    };
    let selected = board.selected().contains(&card.id);
    let invalid = board.is_invalid(&card.id);
    let area = brush.block(card.x, card.y, card.w, card.h);
    let radius = brush.len(6.);

    // Ombre sans flou, fond et bordure, puis le liseré d'état à gauche.
    let mut shadow = area;
    shadow.origin.y += brush.len(2.);
    window.paint_quad(fill(shadow, colors.shadow).corner_radii(radius));
    let border = if invalid {
        colors.danger
    } else if selected {
        colors.accent
    } else {
        colors.border
    };
    window.paint_quad(quad(
        area,
        radius,
        colors.panel,
        px(1.),
        border,
        BorderStyle::Solid,
    ));
    let edge = brush.block(card.x, card.y, 3., card.h);
    window.paint_quad(fill(edge, color).corner_radii(Corners {
        top_left: radius,
        bottom_left: radius,
        ..Default::default()
    }));
    if selected {
        window.paint_quad(quad(
            area.dilate(px(2.)),
            radius + px(2.),
            gpui::transparent_black(),
            px(2.),
            colors.accent,
            BorderStyle::Solid,
        ));
    }

    let icon = match node {
        Some(node) => kind_icon(node.kind),
        None if card.id == OBJECTIVE => IconName::Target,
        None => IconName::GitMerge,
    };
    let mut drawing = Drawing { window, app: cx };
    brush.icon(icon, card.x + 12., card.y + 9., 13., color, &mut drawing);
    if let Some(text) = scene.texts.get(&card.id) {
        let mut line = |content: &SharedString, x, y, width, size, font, color, right| {
            let at = (card.x + x, card.y + y);
            brush.text(content, at, width, size, font, color, right, window, cx);
        };
        let (font, bold) = (&brush.font, &brush.bold);
        line(&text.state, 30., 8., 110., 11., font, color, false);
        // Le point de pause prend le bout de la ligne.
        let model = if pause_at(node, card).is_some() {
            68.
        } else {
            84.
        };
        line(&text.model, 142., 8., model, 11., font, colors.dim, true);
        line(&text.title, 12., 26., 214., 13., bold, colors.text, false);
        // Un nœud au travail montre ce qu'il fait plutôt que sa consigne.
        let activity = node
            .filter(|node| node.state.is_active())
            .and_then(|node| scene.activity.get(&node.id))
            .map(super::translate_wait);
        let detail = activity.as_ref().unwrap_or(&text.detail);
        line(detail, 12., 46., 214., 11., font, colors.dim, false);
        line(&text.foot, 12., 65., 214., 10., font, colors.dim, false);
    }
    if let Some((x, y)) = pause_at(node, card) {
        let mut drawing = Drawing { window, app: cx };
        brush.icon(IconName::Pause, x, y, 13., colors.wait, &mut drawing);
    }
    thumbs(scene, card, brush, missing, window, cx);
    if board.editing() && !end {
        handle(card, brush, window);
    }
}

/// Place de l'icône du point de pause, sur la carte d'un nœud qui en porte un.
fn pause_at(node: Option<&GraphNode>, card: &CardBox) -> Option<At> {
    let paused = node.is_some_and(|node| node.pause_after);
    paused.then_some((card.x + 214., card.y + 8.))
}

/// Bande des vignettes : les médias les plus récents, et le nombre des autres.
fn thumbs(
    scene: &Scene,
    card: &CardBox,
    brush: &Brush,
    missing: &mut Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    if brush.camera.zoom < MIN_THUMB_ZOOM {
        return;
    }
    let colors = brush.colors;
    let media = scene.board.media(&card.id);
    let corners = Corners::all(brush.len(3.));
    for (rank, item) in media.iter().take(THUMBS).enumerate() {
        let (x, y) = Board::thumb_at(rank);
        let (x, y) = (card.x + x, card.y + y);
        let area = brush.block(x, y, THUMB_W, THUMB_H);
        let image = item.thumb.as_ref().and_then(|path| {
            let image = scene.thumbs.get(path);
            if image.is_none() && !scene.thumbs.known(path) {
                missing.push(path.clone());
            }
            image
        });
        let painted = image.is_some_and(|image| {
            window
                .paint_image(area, area, corners, image, 0, false)
                .is_ok()
        });
        if !painted {
            // Pas encore chargée, ou un média sans image : une tuile.
            window.paint_quad(fill(area, colors.hover).corner_radii(corners));
            let mut drawing = Drawing { window, app: cx };
            let (x, y) = (x + THUMB_W / 2. - 8., y + THUMB_H / 2. - 8.);
            brush.icon(IconName::Image, x, y, 16., colors.dim, &mut drawing);
        }
        if !item.seen {
            // Pas encore regardé.
            let dot = brush.block(x + THUMB_W - 9., y + 3., 6., 6.);
            window.paint_quad(fill(dot, colors.accent).corner_radii(brush.len(3.)));
        }
        let more = media.len().saturating_sub(THUMBS);
        if rank + 1 == THUMBS && more > 0 {
            let mut veil = colors.bg;
            veil.a = 0.7;
            window.paint_quad(fill(area, veil).corner_radii(corners));
            let count = format!("+{more}").into();
            let at = (x + 14., y + 11.);
            let (font, white) = (&brush.bold, colors.text);
            brush.text(&count, at, 34., 12., font, white, false, window, cx);
        }
    }
}

/// Poignée ronde d'où se tire un lien.
fn handle(card: &CardBox, brush: &Brush, window: &mut Window) {
    let side = 2. * HANDLE_R;
    let (x, y) = (card.x + card.w - HANDLE_R, card.y + NODE_H / 2. - HANDLE_R);
    let area = brush.block(x, y, side, side);
    window.paint_quad(quad(
        area,
        brush.len(HANDLE_R),
        brush.colors.panel,
        px(1.5),
        brush.colors.accent,
        BorderStyle::Solid,
    ));
}

/// Rectangle de sélection, ou lien en cours de tracé.
fn gesture(board: &Board, brush: &Brush, window: &mut Window) {
    let accent = brush.colors.accent;
    match board.gesture() {
        Some(Gesture::Band { from, to, .. }) => {
            let rect = rect_between(*from, *to);
            let area = brush.block(rect.x1, rect.y1, rect.x2 - rect.x1, rect.y2 - rect.y1);
            let mut veil = accent;
            veil.a = 0.12;
            window.paint_quad(quad(area, px(2.), veil, px(1.), accent, BorderStyle::Solid));
        }
        Some(Gesture::Link { from, to }) => {
            let cards = board.cards();
            let Some(card) = cards.iter().find(|c| c.id == *from) else {
                return;
            };
            let start = brush.at(card.x + card.w, card.y + NODE_H / 2.);
            let end = brush.at(to.0, to.1);
            let reach = ((end.x - start.x) / 2.).max(brush.len(30.));
            let dash = [px(5.), px(4.)];
            let mut line = PathBuilder::stroke(px(1.5)).dash_array(&dash);
            line.move_to(start);
            line.cubic_bezier_to(
                end,
                point(start.x + reach, start.y),
                point(end.x - reach, end.y),
            );
            stroke(line, accent, window);
        }
        _ => {}
    }
}

/// Icône de la carte de la fusion et de celle de l'objectif, pour qui les nomme ailleurs.
pub fn end_label(id: &str) -> Option<&'static str> {
    match id {
        OBJECTIVE => Some("orchestrator.objective"),
        MERGE => Some("orchestrator.merge"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_has_its_tone() {
        assert_eq!(tone(NodeState::Pending), Tone::Idle);
        assert_eq!(tone(NodeState::Escalated), Tone::Idle);
        for state in NodeState::ACTIVE {
            assert_eq!(tone(state), Tone::Run, "{state:?}");
        }
        assert_eq!(tone(NodeState::Blocked), Tone::Wait);
        assert_eq!(tone(NodeState::Failed), Tone::Error);
        assert_eq!(tone(NodeState::Merged), Tone::Ok);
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
        assert_eq!(pause_at(Some(&node), &card), Some((224., 28.)));
        assert_eq!(pause_at(None, &card), None);
    }

    #[test]
    fn theme_colors_are_read() {
        for palette in [&theme::DARK, &theme::LIGHT] {
            for hex in [palette.bg, palette.shadow, palette.git_added] {
                assert!(Rgba::try_from(hex).is_ok(), "{hex}");
            }
        }
    }
}

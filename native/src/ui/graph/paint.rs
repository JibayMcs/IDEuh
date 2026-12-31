//! Peinture du canevas, en mode immédiat : une seule passe, et rien n'est envoyé à gpui pour ce
//! qui sort du volet. C'est ce qui garde 200 nœuds fluides (mesures du prototype : `PROTO.md`).

use std::collections::HashMap;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, FillOptions, FillRule, Font, FontWeight, Hsla,
    PathBuilder, PathStyle, Pixels, Point, ShapedLine, SharedString, TextAlign, TextRun,
    TransformationMatrix, Window, fill, percentage, point, px, quad, size,
};
use gpui_component::ActiveTheme;
use ideuh_core::graph_model::layout::{Dir, MERGE, OBJECTIVE};
use ideuh_core::graph_model::selection::rect_between;
use ideuh_core::orchestrator::NodeKind;

use super::links::Step;
use super::media::Thumbs;
use super::scene::{Align, Area, CardText, Item, Scene, Text, Wraps, tile_icon};
use super::state::{At, Board, Camera, Gesture};
use super::timer;
use crate::theme::{self, color};
use crate::ui::icons::IconName;
use crate::ui::state_style::Tone;

/// Sous cette taille à l'écran (en pixels), un texte est illisible : il n'est pas dessiné.
const MIN_FONT: f32 = 4.;
/// Hauteur d'une ligne, en corps.
pub const LINE_HEIGHT: f32 = 1.3;

pub fn kind_icon(kind: NodeKind) -> IconName {
    match kind {
        NodeKind::Agent => IconName::Bot,
        NodeKind::Shell => IconName::Terminal,
        NodeKind::Human => IconName::Flag,
        NodeKind::Approval => IconName::BadgeCheck,
        NodeKind::Check => IconName::ListChecks,
        NodeKind::Test => IconName::FlaskConical,
        NodeKind::Review => IconName::ScanEye,
        NodeKind::Security => IconName::ShieldCheck,
        NodeKind::Explore => IconName::Telescope,
        NodeKind::Notify => IconName::Bell,
        NodeKind::Shutdown => IconName::Power,
    }
}

/// Couleurs du canevas, prises au thème.
pub struct Colors {
    pub bg: Hsla,
    /// Points du fond.
    pub dots: Hsla,
    pub panel: Hsla,
    pub raised: Hsla,
    pub selection: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub soft: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub ok: Hsla,
    pub wait: Hsla,
    pub danger: Hsla,
    tones: [(Tone, Hsla); Tone::ALL.len()],
}

impl Colors {
    pub fn new(cx: &App) -> Self {
        let r = theme::roles(cx);
        Self {
            bg: color(r.canvas),
            dots: color(r.canvas_dots),
            panel: color(r.panel),
            raised: color(r.raised),
            selection: color(r.selection),
            hover: color(r.hover),
            border: color(r.outline),
            text: color(r.text),
            soft: color(r.text_soft),
            dim: color(r.text_dim),
            accent: color(r.focus),
            ok: Tone::Ok.color(cx),
            wait: Tone::Wait.color(cx),
            danger: Tone::Error.color(cx),
            tones: Tone::ALL.map(|tone| (tone, tone.color(cx))),
        }
    }

    pub fn tone(&self, tone: Tone) -> Hsla {
        let found = self.tones.iter().find(|(known, _)| *known == tone);
        found.map_or(self.dim, |(_, color)| *color)
    }
}

/// Outils de dessin d'une image.
struct Brush<'a> {
    camera: Camera,
    bounds: Bounds<Pixels>,
    colors: &'a Colors,
    fonts: Fonts,
}

/// Polices de l'interface : ordinaire, grasse, à chasse fixe.
pub(super) struct Fonts {
    plain: Font,
    bold: Font,
    mono: Font,
}

impl Fonts {
    pub fn new(cx: &App) -> Self {
        let plain = gpui::font(cx.theme().font_family.clone());
        let mono = gpui::font(cx.theme().mono_font_family.clone());
        let mut bold = plain.clone();
        bold.weight = FontWeight::SEMIBOLD;
        Self { plain, bold, mono }
    }

    /// Familles réellement employées, celles de remplacement comprises : ordinaire, chasse fixe.
    pub fn families(&self, window: &Window) -> (String, String) {
        let system = window.text_system();
        let family = |font: &Font| {
            let used = system.get_font_for_id(system.resolve_font(font));
            let family = used.map_or_else(|| font.family.clone(), |font| font.family);
            // Nom de gpui pour la police du système.
            if family.as_ref() != ".SystemUIFont" {
                family.to_string()
            } else if cfg!(target_os = "linux") {
                "IBM Plex Sans".into()
            } else {
                String::new()
            }
        };
        (family(&self.plain), family(&self.mono))
    }

    fn shape(
        text: SharedString,
        size: Pixels,
        font: &Font,
        color: Hsla,
        window: &Window,
    ) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(text, size, &[run], None)
    }

    /// Largeur d'un texte, dans le monde.
    pub fn measure(&self, text: &SharedString, size: f64, bold: bool, window: &Window) -> f64 {
        let font = if bold { &self.bold } else { &self.plain };
        let color = gpui::transparent_black();
        let line = Self::shape(text.clone(), pixels(size), font, color, window);
        f64::from(f32::from(line.width()))
    }

    /// Une ligne coupée à `room`, avec des points de suspension.
    pub fn cut(&self, text: &Text, size: Pixels, room: Pixels, window: &Window) -> ShapedLine {
        let font = match (text.mono, text.bold) {
            (true, _) => &self.mono,
            (false, true) => &self.bold,
            (false, false) => &self.plain,
        };
        let line = Self::shape(text.content.clone(), size, font, text.color, window);
        if line.width() <= room {
            return line;
        }
        let cut = line.closest_index_for_x((room - size).max(px(0.)));
        let kept = text.content.get(..cut).unwrap_or_default().trim_end();
        let kept = format!("{kept}…").into();
        Self::shape(kept, size, font, text.color, window)
    }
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

    /// Une ligne de texte, coupée à sa largeur. gpui garde d'une image à l'autre la mise en forme
    /// d'un texte inchangé : pas de second cache ici. La taille est arrondie au demi-pixel : un zoom
    /// continu réutilise ainsi les glyphes déjà tramés au lieu d'en créer à chaque image.
    fn text(&self, text: &Text, window: &mut Window, cx: &mut App) {
        let size = (self.len(text.size) * 2.).round() / 2.;
        if size < px(MIN_FONT) || text.content.is_empty() {
            return;
        }
        let room = self.len(text.width);
        let line = self.fonts.cut(text, size, room, window);
        let mut origin = self.at(text.at.0, text.at.1);
        let left = (room - line.width()).max(px(0.));
        origin.x += match text.align {
            Align::Left => px(0.),
            Align::Center => left / 2.,
            Align::Right => left,
        };
        let height = size * LINE_HEIGHT;
        if let Err(error) = line.paint(origin, height, TextAlign::Left, None, window, cx) {
            eprintln!("[ideuh] graphe : texte impossible : {error:#}");
        }
    }

    fn icon(&self, icon: IconName, at: At, side: f64, color: Hsla, window: &mut Window, cx: &App) {
        self.turned(icon, at, side, 0., color, window, cx);
    }

    /// Une icône tournée autour de son milieu, d'une fraction de tour.
    #[allow(clippy::too_many_arguments, clippy::cast_possible_truncation)]
    fn turned(
        &self,
        icon: IconName,
        at: At,
        side: f64,
        turn: f64,
        color: Hsla,
        window: &mut Window,
        cx: &App,
    ) {
        if self.len(side) < px(MIN_FONT) {
            return;
        }
        let area = self.block(at.0, at.1, side, side);
        let mut place = TransformationMatrix::unit();
        if turn != 0. {
            let factor = window.scale_factor();
            place = place
                .translate(area.center().scale(factor))
                .rotate(percentage(turn as f32).into())
                .translate(area.center().scale(-factor));
        }
        if let Err(error) = window.paint_svg(area, icon.path(), None, place, color, cx) {
            eprintln!("[ideuh] graphe : icône impossible : {error:#}");
        }
    }

    fn area(&self, area: Area) -> Bounds<Pixels> {
        self.block(area.x, area.y, area.w, area.h)
    }

    fn follow(&self, mut builder: PathBuilder, steps: &[Step], color: Hsla, window: &mut Window) {
        let at = |(x, y): At| self.at(x, y);
        for step in steps {
            match *step {
                Step::Move(p) => builder.move_to(at(p)),
                Step::Line(p) => builder.line_to(at(p)),
                Step::Quad(c, p) => builder.curve_to(at(p), at(c)),
                Step::Cubic(a, b, p) => builder.cubic_bezier_to(at(p), at(a), at(b)),
                Step::Close => builder.close(),
            }
        }
        stroke(builder, color, window);
    }

    fn item(
        &self,
        item: &Item,
        thumbs: &Thumbs,
        missing: &mut Vec<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        match item {
            Item::Rect {
                area,
                radius,
                fill: color,
                border,
            } => {
                let (area, radius) = (self.area(*area), self.len(*radius));
                window.paint_quad(match border {
                    Some(border) => quad(
                        area,
                        radius,
                        *color,
                        self.len(border.width),
                        border.color,
                        if border.dashed {
                            BorderStyle::Dashed
                        } else {
                            BorderStyle::Solid
                        },
                    ),
                    None => fill(area, *color).corner_radii(radius),
                });
            }
            Item::Stroke {
                steps,
                width,
                color,
                dash,
            } => {
                let builder = PathBuilder::stroke(self.len(*width));
                let builder = match dash {
                    Some(dash) => builder.dash_array(&dash.map(|length| self.len(length))),
                    None => builder,
                };
                self.follow(builder, steps, *color, window);
            }
            Item::Fill { steps, color } => {
                let builder = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
                    fill_rule: FillRule::NonZero,
                }));
                self.follow(builder, steps, *color, window);
            }
            Item::Text(text) => self.text(text, window, cx),
            Item::Icon {
                icon,
                at,
                side,
                color,
            } => self.icon(*icon, *at, *side, *color, window, cx),
            Item::Turning {
                at,
                side,
                color,
                turn,
            } => {
                let icon = IconName::LoaderCircle;
                self.turned(icon, *at, *side, *turn, *color, window, cx);
            }
            Item::Thumb {
                path,
                area,
                radius,
                tile,
                color,
            } => {
                let image = path.as_ref().and_then(|path| {
                    let image = thumbs.get(path);
                    if image.is_none() && !thumbs.known(path) {
                        missing.push(path.clone());
                    }
                    image
                });
                let (bounds, corners) = (self.area(*area), Corners::all(self.len(*radius)));
                let painted = image.is_some_and(|image| {
                    let painted = window.paint_image(bounds, bounds, corners, image, 0, false);
                    painted.is_ok()
                });
                if !painted {
                    // Pas encore chargée, ou un média sans image.
                    window.paint_quad(fill(bounds, *tile).corner_radii(corners));
                    let (at, side) = tile_icon(*area);
                    self.icon(IconName::Image, at, side, *color, window, cx);
                }
            }
        }
    }
}

/// Ce que le canevas montre.
pub struct Drawn<'a> {
    pub board: &'a Board,
    pub texts: &'a HashMap<String, CardText>,
    pub activity: &'a HashMap<String, SharedString>,
    pub thumbs: &'a Thumbs,
    pub wraps: &'a Wraps,
    /// Carte sous le pointeur.
    pub hovered: Option<&'a str>,
    /// Secondes dans le cycle des animations ; `None` : rien ne bouge.
    pub motion: Option<f64>,
}

/// Dessine le graphe et rend les miniatures visibles qui restent à charger.
pub fn paint(
    drawn: &Drawn,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<String> {
    let mut missing = Vec::new();
    let board = drawn.board;
    let (Some(camera), Some(view)) = (board.camera(), board.view()) else {
        return missing;
    };
    let colors = Colors::new(cx);
    let brush = Brush {
        camera,
        bounds,
        colors: &colors,
        fonts: Fonts::new(cx),
    };
    let scene = Scene {
        board,
        texts: drawn.texts,
        activity: drawn.activity,
        wraps: drawn.wraps,
        colors: &colors,
        zoom: camera.zoom,
        visible: Some(Area::new(
            view.x1,
            view.y1,
            view.x2 - view.x1,
            view.y2 - view.y1,
        )),
        hovered: drawn.hovered,
        now: Some(timer::now()),
        motion: drawn.motion,
    };
    let measured: &Window = window;
    let items =
        scene.items(&mut |text, size, bold| brush.fonts.measure(text, size, bold, measured));
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, colors.bg));
        dots(&brush, window);
        for item in &items {
            brush.item(item, drawn.thumbs, &mut missing, window, cx);
        }
        gesture(board, &brush, window);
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
            window.paint_quad(fill(dot, brush.colors.dots));
            x += step;
        }
        y += step;
    }
}

fn stroke(builder: PathBuilder, color: Hsla, window: &mut Window) {
    match builder.build() {
        Ok(path) => window.paint_path(path, color),
        Err(error) => eprintln!("[ideuh] graphe : tracé impossible : {error:#}"),
    }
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
            if let Some(card) = board.cards().iter().find(|c| c.id == *from) {
                pulled(board, brush, board.handle_at(card), *to, window);
            }
        }
        Some(Gesture::Entry { node, to }) => {
            if let Some(card) = board.cards().iter().find(|c| c.id == *node) {
                pulled(board, brush, *to, board.entry_at(card), window);
            }
        }
        _ => {}
    }
}

/// Lien en cours de tracé, dans le sens des dépendances.
fn pulled(board: &Board, brush: &Brush, from: At, to: At, window: &mut Window) {
    let (start, end) = (brush.at(from.0, from.1), brush.at(to.0, to.1));
    let least = brush.len(30.);
    let (first, last) = match board.look().dir() {
        Dir::Lr => {
            let reach = ((end.x - start.x) / 2.).max(least);
            (point(start.x + reach, start.y), point(end.x - reach, end.y))
        }
        Dir::Tb => {
            let reach = ((end.y - start.y) / 2.).max(least);
            (point(start.x, start.y + reach), point(end.x, end.y - reach))
        }
    };
    let dash = [px(5.), px(4.)];
    let mut line = PathBuilder::stroke(px(1.5)).dash_array(&dash);
    line.move_to(start);
    line.cubic_bezier_to(end, first, last);
    stroke(line, brush.colors.accent, window);
}

/// Icône de la carte de la fusion et de celle de l'objectif, pour qui les nomme ailleurs.
pub fn end_label(id: &str) -> Option<&'static str> {
    match id {
        OBJECTIVE => Some("orchestrator.objective"),
        MERGE => Some("orchestrator.merge"),
        _ => None,
    }
}

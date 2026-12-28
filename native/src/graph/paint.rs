//! Peinture du canevas en mode immédiat : seul ce qui touche le volet est envoyé à gpui.

use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, FillOptions, FillRule, Font, FontWeight, Hsla,
    PathBuilder, PathStyle, Pixels, Point, RenderImage, SharedString, TextAlign, TextRun, Window,
    fill, point, px, quad, rgb, rgba, size,
};
use gpui_component::ActiveTheme;

use super::Camera;
use super::model::{Graph, NODE_H, NODE_W, Node, State};

/// Sous cette taille à l'écran (en pixels), un texte est illisible : il n'est pas dessiné.
const MIN_FONT: f32 = 4.;
const THUMB_W: f32 = 51.;
const THUMB_H: f32 = 38.;

/// Ce qui a été dessiné à la dernière image (relevé par le banc de mesure).
#[derive(Clone, Copy, Default)]
pub struct Drawn {
    pub cards: usize,
    pub thumbs: usize,
    pub edges: usize,
}

pub struct Scene<'a> {
    pub graph: &'a Graph,
    /// Ordre de dessin des cartes, la dernière au-dessus.
    pub order: &'a [usize],
    pub camera: Camera,
    pub selected: Option<usize>,
    pub thumbs: &'a [Option<Arc<RenderImage>>],
    pub show_images: bool,
}

fn state_color(state: State) -> Hsla {
    rgb(match state {
        State::Pending => 0x868a91,
        State::Running => 0x3574f0,
        State::Review => 0xe0bb65,
        State::Failed => 0xf75464,
        State::Merged => 0x73bd79,
    })
    .into()
}

fn intersects(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    a.left() < b.right() && a.right() > b.left() && a.top() < b.bottom() && a.bottom() > b.top()
}

pub fn paint(scene: &Scene, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Drawn {
    let mut drawn = Drawn::default();
    let font = gpui::font(cx.theme().font_family.clone());
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, rgb(0x1e1f22)));
        dots(scene.camera, bounds, window);
        drawn.edges = edges(scene, bounds, window);
        for &id in scene.order {
            let node = &scene.graph.nodes[id];
            let card = Bounds {
                origin: scene.camera.to_screen(node.x, node.y, bounds),
                size: size(
                    px(NODE_W * scene.camera.zoom),
                    px(node.height() * scene.camera.zoom),
                ),
            };
            if !intersects(card, bounds) {
                continue;
            }
            drawn.cards += 1;
            drawn.thumbs += paint_card(scene, id, node, card, &font, window, cx);
        }
    });
    drawn
}

/// Fond pointillé, comme le canevas actuel (abandonné quand les points se toucheraient).
fn dots(camera: Camera, bounds: Bounds<Pixels>, window: &mut Window) {
    let step = 22. * camera.zoom;
    if step < 14. {
        return;
    }
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut y = camera.y.rem_euclid(step);
    while y < height {
        let mut x = camera.x.rem_euclid(step);
        while x < width {
            let origin = bounds.origin + point(px(x), px(y));
            window.paint_quad(fill(
                Bounds::new(origin, size(px(1.5), px(1.5))),
                rgb(0x393b40),
            ));
            x += step;
        }
        y += step;
    }
}

/// Courbes de Bézier et flèches, regroupées en un tracé par couleur.
fn edges(scene: &Scene, bounds: Bounds<Pixels>, window: &mut Window) -> usize {
    let zoom = scene.camera.zoom;
    let width = px((1.5 * zoom).clamp(0.75, 3.));
    // Normal, dépendance fusionnée, lien du nœud sélectionné (dessiné au-dessus).
    let colors: [Hsla; 3] = [
        rgba(0x868a918c).into(),
        rgba(0x73bd79e6).into(),
        rgb(0x3574f0).into(),
    ];
    let mut lines = colors.map(|_| (PathBuilder::stroke(width), 0));
    let mut arrows = colors.map(|_| {
        PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
            fill_rule: FillRule::NonZero,
        }))
    });
    let arrow = px((7. * zoom).clamp(3., 12.));
    let mut count = 0;

    for edge in &scene.graph.edges {
        let (a, b) = (&scene.graph.nodes[edge.from], &scene.graph.nodes[edge.to]);
        let start = scene
            .camera
            .to_screen(a.x + NODE_W, a.y + NODE_H * edge.out_at, bounds);
        let end = scene
            .camera
            .to_screen(b.x, b.y + NODE_H * edge.in_at, bounds);
        let reach = ((end.x - start.x) / 2.).max(px(30. * zoom));
        let (c1, c2) = (point(start.x + reach, start.y), point(end.x - reach, end.y));
        // La courbe reste dans l'enveloppe de ses quatre points.
        let hull = Bounds::from_corners(
            point(start.x.min(c2.x) - arrow, start.y.min(end.y) - arrow),
            point(end.x.max(c1.x) + arrow, start.y.max(end.y) + arrow),
        );
        if !intersects(hull, bounds) {
            continue;
        }
        count += 1;
        let kind = if scene.selected == Some(edge.from) || scene.selected == Some(edge.to) {
            2
        } else {
            usize::from(a.state == State::Merged)
        };
        let base = point(end.x - arrow, end.y);
        let (line, segments) = &mut lines[kind];
        line.move_to(start);
        line.cubic_bezier_to(base, c1, point(c2.x - arrow, c2.y));
        *segments += 1;
        let head = &mut arrows[kind];
        head.move_to(end);
        head.line_to(point(base.x, base.y - arrow * 0.6));
        head.line_to(point(base.x, base.y + arrow * 0.6));
        head.close();
    }

    for (((line, segments), head), color) in lines.into_iter().zip(arrows).zip(colors) {
        if segments == 0 {
            continue;
        }
        for builder in [line, head] {
            match builder.build() {
                Ok(path) => window.paint_path(path, color),
                Err(error) => eprintln!("graphe : tracé impossible : {error:#}"),
            }
        }
    }
    count
}

/// Une ligne de texte. La taille est arrondie au demi-pixel : un zoom continu réutilise ainsi les
/// glyphes déjà tramés et les mises en forme en cache au lieu d'en créer à chaque image.
fn text(
    content: SharedString,
    origin: Point<Pixels>,
    font_size: f32,
    font: &Font,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let font_size = (font_size * 2.).round() / 2.;
    if font_size < MIN_FONT {
        return;
    }
    let run = TextRun {
        len: content.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(content, px(font_size), &[run], None);
    let line_height = px(font_size * 1.3);
    if let Err(error) = line.paint(origin, line_height, TextAlign::Left, None, window, cx) {
        eprintln!("graphe : texte impossible : {error:#}");
    }
}

/// Dessine une carte et rend le nombre de vignettes peintes.
fn paint_card(
    scene: &Scene,
    id: usize,
    node: &Node,
    card: Bounds<Pixels>,
    font: &Font,
    window: &mut Window,
    cx: &mut App,
) -> usize {
    let zoom = scene.camera.zoom;
    let at = |x: f32, y: f32| card.origin + point(px(x * zoom), px(y * zoom));
    let block =
        |x: f32, y: f32, w: f32, h: f32| Bounds::new(at(x, y), size(px(w * zoom), px(h * zoom)));
    let radius = px(6. * zoom);
    let selected = scene.selected == Some(id);
    let color = state_color(node.state);

    // Ombre sans flou, fond et bordure, puis le liseré d'état à gauche.
    let mut shadow = card;
    shadow.origin.y += px(2. * zoom);
    window.paint_quad(fill(shadow, rgba(0x00000088)).corner_radii(radius));
    window.paint_quad(quad(
        card,
        radius,
        rgb(0x2b2d30),
        px(1.),
        rgb(if selected { 0x3574f0 } else { 0x393b40 }),
        BorderStyle::Solid,
    ));
    window.paint_quad(
        fill(block(0., 0., 3., node.height()), color).corner_radii(Corners {
            top_left: radius,
            bottom_left: radius,
            ..Default::default()
        }),
    );
    if selected {
        window.paint_quad(quad(
            card.dilate(px(2.)),
            radius + px(2.),
            gpui::transparent_black(),
            px(2.),
            rgb(0x3574f0),
            BorderStyle::Solid,
        ));
    }

    let mut thumbs = 0;
    window.with_content_mask(Some(ContentMask { bounds: card }), |window| {
        let light: Hsla = rgb(0xdfe1e5).into();
        let dim: Hsla = rgb(0x868a91).into();
        window.paint_quad(fill(block(11., 11., 7., 7.), color).corner_radii(px(3.5 * zoom)));
        text(
            node.state.label().into(),
            at(24., 7.),
            11. * zoom,
            font,
            color,
            window,
            cx,
        );
        text(
            node.model.into(),
            at(166., 7.),
            11. * zoom,
            font,
            dim,
            window,
            cx,
        );
        let mut bold = font.clone();
        bold.weight = FontWeight::SEMIBOLD;
        text(
            node.title.clone().into(),
            at(12., 26.),
            13. * zoom,
            &bold,
            light,
            window,
            cx,
        );
        text(
            node.detail.clone().into(),
            at(12., 47.),
            11. * zoom,
            font,
            dim,
            window,
            cx,
        );
        if !scene.show_images {
            return;
        }
        for (slot, &image) in node.images.iter().enumerate() {
            let area = block(12. + slot as f32 * (THUMB_W + 4.), 84., THUMB_W, THUMB_H);
            match &scene.thumbs[image] {
                Some(data) => {
                    let corners = Corners::all(px(3. * zoom));
                    match window.paint_image(area, area, corners, data.clone(), 0, false) {
                        Ok(()) => thumbs += 1,
                        Err(error) => eprintln!("graphe : image impossible : {error:#}"),
                    }
                }
                // Pas encore chargée : un emplacement vide.
                None => window.paint_quad(fill(area, rgb(0x393b40))),
            }
        }
    });
    thumbs
}

//! Export d'un graphe en PNG : la même liste d'éléments que le canevas (`scene`), dessinée par
//! resvg sur le processeur. Tout le graphe y est, quels que soient le zoom et le volet.
//!
//! Seule la mise en page des textes demande la fenêtre ; le reste se fait hors du fil principal.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AssetSource, Context, Hsla, Rgba, SharedString, Window, px};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, SaveFile, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::fs::write_atomic;
use ideuh_core::platform::Slash;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, ImageHrefResolver, ImageKind, Tree};

use super::links::Step;
use super::paint::{Colors, Fonts, LINE_HEIGHT};
use super::scene::{Align, Area, Item, Scene, Text, tile_icon};
use super::{GraphView, flatten, media};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::{Assets, IconName};

/// Marge autour du graphe.
const PAD: f64 = 40.;
/// Pixels par unité du monde, au moins, tant que l'image reste d'une taille raisonnable.
const SCALE: f64 = 3.;
/// Bornes de l'image : côté, et nombre de pixels (quatre octets chacun en mémoire).
const MAX_SIDE: f64 = 16_000.;
const MAX_AREA: f64 = 90_000_000.;

/// Un texte prêt à écrire : déjà coupé, et placé par sa ligne de base.
struct Line {
    text: Text,
    baseline: f64,
}

enum Piece {
    Item(Item),
    Line(Line),
}

/// Un graphe prêt à dessiner, sans plus rien demander à la fenêtre.
pub struct Picture {
    pieces: Vec<Piece>,
    area: Area,
    scale: f64,
    background: Hsla,
    /// Familles des polices de l'interface : ordinaire, chasse fixe.
    families: (String, String),
}

/// Échelle de l'image d'un graphe de cette étendue, sur un écran de densité `density`.
fn scale(area: Area, density: f64) -> f64 {
    SCALE
        .max(2. * density)
        .min(MAX_SIDE / area.w.max(area.h))
        .min((MAX_AREA / (area.w * area.h)).sqrt())
}

impl Picture {
    /// Met le graphe en page ; `None` s'il n'y a rien à montrer.
    pub fn new(scene: &Scene, fonts: &Fonts, window: &Window) -> Option<Self> {
        let area = scene.extent()?.grown(PAD);
        let mut measure = |text: &SharedString, size, bold| fonts.measure(text, size, bold, window);
        let items = scene.items(&mut measure);
        let place = |item| match item {
            Item::Text(text) => {
                #[allow(clippy::cast_possible_truncation)]
                let (size, room) = (px(text.size as f32), px(text.width as f32));
                let line = fonts.cut(&text, size, room, window);
                let (up, down) = (f32::from(line.ascent), f32::from(line.descent));
                let height = f32::from(size) * LINE_HEIGHT;
                let baseline = text.at.1 + f64::from((height - up - down) / 2. + up);
                let content = line.text.clone();
                let text = Text { content, ..text };
                Piece::Line(Line { text, baseline })
            }
            item => Piece::Item(item),
        };
        Some(Self {
            pieces: items.into_iter().map(place).collect(),
            area,
            scale: scale(area, f64::from(window.scale_factor())),
            background: scene.colors.bg,
            families: fonts.families(window),
        })
    }

    /// Dessine l'image et la rend en PNG. Bloquant.
    pub fn png(&self) -> Result<Vec<u8>> {
        let failed = |reason: &str| {
            let reason = t_with("native.graph.exportDraw", &[("reason", reason)]);
            Error::msg(reason.to_string())
        };
        let mut images = HashMap::new();
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let (plain, mono) = &self.families;
        let family = family(plain, &fonts);
        // Sans la police à chasse fixe, celle de l'interface.
        let mono = Some(mono).filter(|name| known(name, &fonts));
        let svg = self.svg(mono.map_or(&family, |mono| mono), &mut images);
        // Ce que gpui prendrait pour un caractère absent de sa police est choisi par usvg.
        let options = usvg::Options {
            font_family: family,
            fontdb: Arc::new(fonts),
            image_href_resolver: ImageHrefResolver {
                // Seulement les vignettes préparées : jamais un fichier nommé par le graphe.
                resolve_string: Box::new(move |href, _| {
                    images.get(href).cloned().map(ImageKind::PNG)
                }),
                resolve_data: Box::new(|_, _, _| None),
            },
            ..Default::default()
        };
        let tree = Tree::from_str(&svg, &options).map_err(|e| failed(&e.to_string()))?;
        let size = tree.size().to_int_size();
        let mut pixels = Pixmap::new(size.width(), size.height())
            .ok_or_else(|| Error::msg(t("native.graph.exportSize").to_string()))?;
        resvg::render(&tree, Transform::identity(), &mut pixels.as_mut());
        pixels.encode_png().map_err(|e| failed(&e.to_string()))
    }

    fn svg(&self, mono: &str, images: &mut HashMap<String, Arc<Vec<u8>>>) -> String {
        let Area { x, y, w, h } = self.area;
        let (width, height) = ((w * self.scale).ceil(), (h * self.scale).ceil());
        let mut out = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
             viewBox=\"{x} {y} {w} {h}\">\
             <rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" {}/>",
            paint("fill", self.background)
        );
        for (rank, piece) in self.pieces.iter().enumerate() {
            match piece {
                Piece::Item(item) => draw(item, rank, images, &mut out),
                Piece::Line(line) => write_text(line, mono, &mut out),
            }
        }
        out.push_str("</svg>");
        out
    }
}

fn known(name: &str, fonts: &usvg::fontdb::Database) -> bool {
    let mut families = fonts.faces().flat_map(|face| &face.families);
    families.any(|(family, _)| family.eq_ignore_ascii_case(name))
}

/// La famille demandée si le système l'a, sinon une police d'interface courante, sinon la première.
fn family(wanted: &str, fonts: &usvg::fontdb::Database) -> String {
    const USUAL: [&str; 7] = [
        "Segoe UI",
        "Helvetica Neue",
        "Ubuntu",
        "Noto Sans",
        "DejaVu Sans",
        "Liberation Sans",
        "Arial",
    ];
    let mut names = std::iter::once(wanted).chain(USUAL);
    let found = names.find(|name| known(name, fonts)).map(str::to_string);
    let first = || {
        let face = fonts.faces().next()?;
        face.families.first().map(|(family, _)| family.clone())
    };
    found.or_else(first).unwrap_or_default()
}

/// Attributs d'une couleur, pour `fill` ou `stroke`.
fn paint(what: &str, color: Hsla) -> String {
    let color = Rgba::from(color);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b) = (byte(color.r), byte(color.g), byte(color.b));
    format!(
        "{what}=\"#{r:02x}{g:02x}{b:02x}\" {what}-opacity=\"{}\"",
        color.a
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Interdits dans du XML, même échappés.
            '\u{fffe}' | '\u{ffff}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn path(steps: &[Step]) -> String {
    let mut out = String::new();
    for step in steps {
        // Écrire dans une chaîne n'échoue pas.
        let _ = match *step {
            Step::Move((x, y)) => write!(out, "M{x} {y}"),
            Step::Line((x, y)) => write!(out, "L{x} {y}"),
            Step::Quad((a, b), (x, y)) => write!(out, "Q{a} {b} {x} {y}"),
            Step::Cubic((a, b), (c, d), (x, y)) => write!(out, "C{a} {b} {c} {d} {x} {y}"),
            Step::Close => write!(out, "Z"),
        };
    }
    out
}

fn write_text(line: &Line, family: &str, out: &mut String) {
    let Text {
        content,
        at,
        width,
        size,
        bold,
        mono,
        color,
        align,
    } = &line.text;
    let (x, anchor) = match align {
        Align::Left => (at.0, "start"),
        Align::Center => (at.0 + width / 2., "middle"),
        Align::Right => (at.0 + width, "end"),
    };
    let family = if *mono {
        format!("font-family=\"'{}'\" ", escape(&family.replace('\'', "")))
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<text x=\"{x}\" y=\"{}\" font-size=\"{size}\" font-weight=\"{}\" \
         text-anchor=\"{anchor}\" {family}{}>{}</text>",
        line.baseline,
        if *bold { 600 } else { 400 },
        paint("fill", *color),
        escape(content)
    );
}

/// Une icône : son SVG, tel quel, dans sa couleur.
fn write_icon(icon: IconName, (x, y): (f64, f64), side: f64, color: Hsla, out: &mut String) {
    let loaded = Assets.load(&icon.path()).ok().flatten();
    let Some(source) = loaded.and_then(|bytes| String::from_utf8(bytes.into_owned()).ok()) else {
        return;
    };
    // Sans déclaration XML, permise seulement au début d'un document.
    let Some(start) = source.find("<svg") else {
        return;
    };
    let color = Rgba::from(color);
    let solid = paint("fill", Hsla::from(Rgba { a: 1., ..color }));
    let hex = solid.split('"').nth(1).unwrap_or("#000000").to_string();
    // Les icônes sont dessinées sur 24 unités.
    let _ = write!(
        out,
        "<g transform=\"translate({x} {y}) scale({})\" color=\"{hex}\" opacity=\"{}\">{}</g>",
        side / 24.,
        color.a,
        &source[start..]
    );
}

fn draw(item: &Item, rank: usize, images: &mut HashMap<String, Arc<Vec<u8>>>, out: &mut String) {
    // Écrire dans une chaîne n'échoue pas.
    match item {
        Item::Rect {
            area,
            radius,
            fill,
            border,
        } => {
            let Area { x, y, w, h } = *area;
            let round = radius.min(w / 2.).min(h / 2.);
            let _ = write!(
                out,
                "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{round}\" {}/>",
                paint("fill", *fill)
            );
            if let Some(border) = border {
                // Un trait SVG est centré sur son tracé ; la bordure est à l'intérieur.
                let Area { x, y, w, h } = area.grown(-border.width / 2.);
                let round = (round - border.width / 2.).max(0.);
                let dash = if border.dashed {
                    " stroke-dasharray=\"3 2\""
                } else {
                    ""
                };
                let _ = write!(
                    out,
                    "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{round}\" \
                     fill=\"none\" stroke-width=\"{}\" {}{dash}/>",
                    border.width,
                    paint("stroke", border.color)
                );
            }
        }
        Item::Stroke {
            steps,
            width,
            color,
            dash,
        } => {
            let dash = dash.map_or(String::new(), |[on, off]| {
                format!(" stroke-dasharray=\"{on} {off}\"")
            });
            let _ = write!(
                out,
                "<path d=\"{}\" fill=\"none\" stroke-width=\"{width}\" {}{dash}/>",
                path(steps),
                paint("stroke", *color)
            );
        }
        Item::Fill { steps, color } => {
            let _ = write!(
                out,
                "<path d=\"{}\" {}/>",
                path(steps),
                paint("fill", *color)
            );
        }
        // Mis en page à part.
        Item::Text(_) => {}
        Item::Icon {
            icon,
            at,
            side,
            color,
        } => write_icon(*icon, *at, *side, *color, out),
        // Une image ne bouge pas.
        Item::Turning {
            at, side, color, ..
        } => write_icon(IconName::LoaderCircle, *at, *side, *color, out),
        Item::Thumb {
            path,
            area,
            radius,
            tile,
            color,
        } => {
            let Area { x, y, w, h } = *area;
            let place = format!("x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\"");
            match path.as_ref().and_then(|path| thumb(Path::new(path))) {
                Some(image) => {
                    let name = format!("vignette-{rank}");
                    let _ = write!(
                        out,
                        "<clipPath id=\"coupe-{rank}\"><rect {place} rx=\"{radius}\"/></clipPath>\
                         <image {place} clip-path=\"url(#coupe-{rank})\" href=\"{name}\"/>"
                    );
                    images.insert(name, Arc::new(image));
                }
                None => {
                    let _ = write!(
                        out,
                        "<rect {place} rx=\"{radius}\" {}/>",
                        paint("fill", *tile)
                    );
                    let (at, side) = tile_icon(*area);
                    write_icon(IconName::Image, at, side, *color, out);
                }
            }
        }
    }
}

/// Vignette d'un média, en PNG ; `None` si elle est illisible.
fn thumb(path: &Path) -> Option<Vec<u8>> {
    let image = media::crop(path).ok()?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Nom proposé : le numéro et le titre du graphe, sans rien que refuse un système de fichiers.
fn file_name(id: i64, title: &str) -> String {
    let kept: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = kept.split_whitespace().collect();
    let title: String = words.join("-").chars().take(60).collect();
    let title = title.trim_end_matches('-');
    if title.is_empty() {
        format!("graphe-{id}.png")
    } else {
        format!("graphe-{id}-{title}.png")
    }
}

/// Le fichier à écrire, avec son extension. Celle ajoutée ici n'a pas été confirmée dans le
/// dialogue : elle ne doit pas remplacer un fichier existant.
fn target(chosen: PathBuf) -> Result<PathBuf> {
    let png = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case("png");
    if chosen.extension().is_some_and(png) {
        return Ok(chosen);
    }
    let mut name = chosen.into_os_string();
    name.push(".png");
    let path = PathBuf::from(name);
    if path.exists() {
        let path = path.slash();
        return Err(Error::msg(
            t_with("native.graph.exportExists", &[("path", &path)]).to_string(),
        ));
    }
    Ok(path)
}

/// Demande où écrire, dessine et écrit. Bloquant ; `None` si l'utilisateur annule.
fn save(core: &Core, name: String, picture: &Picture) -> Result<Option<String>> {
    let request = SaveFile {
        title: t("orchestrator.look.exportPng").to_string(),
        file_name: name,
        filter: Some(("PNG".into(), vec!["png".into()])),
    };
    let Some(chosen) = core.host.save_file(request)? else {
        return Ok(None);
    };
    let path = target(chosen)?;
    let png = picture.png()?;
    let name = path.slash();
    // D'un coup : un export interrompu n'abîme pas l'image qu'il remplace.
    write_atomic(&path, &png).map_err(|error| {
        let values = [("path", name.as_str()), ("reason", &error.to_string())];
        Error::msg(t_with("native.graph.exportWrite", &values).to_string())
    })?;
    Ok(Some(name))
}

impl GraphView {
    /// L'image de tout le graphe, tel qu'il est affiché.
    pub(super) fn picture(&self, window: &Window, cx: &Context<Self>) -> Option<Picture> {
        let board = self.board.as_ref()?;
        if board.graph().nodes.is_empty() {
            return None;
        }
        let colors = Colors::new(cx);
        let scene = Scene {
            board,
            texts: &self.texts,
            activity: &self.activity,
            wraps: &self.wraps,
            colors: &colors,
            zoom: 1.,
            visible: None,
            hovered: None,
            now: None,
            motion: None,
        };
        Picture::new(&scene, &Fonts::new(cx), window)
    }

    pub(super) fn export_png(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some(picture) = self.picture(window, cx) else {
            self.show(
                Notification::warning(t("orchestrator.look.exportEmpty")),
                cx,
            );
            return;
        };
        let title = self.board.as_ref().map(|b| b.graph().title.clone());
        let name = file_name(self.id, &title.unwrap_or_default());
        let core = self.workspace.read(cx).core().clone();
        self.exporting = true;
        cx.notify();
        let saving = executor::spawn_blocking(move || save(&core, name, &picture));
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let result = flatten(saving.await);
            let _ = this.update(cx, |this, cx| {
                this.exporting = false;
                cx.notify();
            });
            let note = match result {
                Ok(None) => return,
                Ok(Some(path)) => Notification::success(t_with(
                    "orchestrator.look.exportDone",
                    &[("path", &path)],
                )),
                Err(reason) => Notification::error(t_with(
                    "orchestrator.look.exportFailed",
                    &[("reason", &reason)],
                )),
            };
            // Annoncé même si l'onglet du graphe a été fermé entre-temps.
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::graph::scene::Border;

    fn picture(pieces: Vec<Piece>) -> Picture {
        Picture {
            pieces,
            area: Area::new(-10., -10., 120., 60.),
            scale: 2.,
            background: gpui::black(),
            families: Default::default(),
        }
    }

    fn pixels(picture: &Picture) -> image::RgbaImage {
        let png = picture.png().unwrap();
        image::load_from_memory(&png).unwrap().into_rgba8()
    }

    #[test]
    fn every_item_is_drawn_at_its_place() {
        let base = tempfile::tempdir().unwrap();
        let file = base.path().join("vignette.png");
        let blue = image::Rgba([0, 0, 255, 255]);
        image::RgbaImage::from_pixel(8, 8, blue)
            .save(&file)
            .unwrap();
        let area = Area::new(0., 0., 40., 40.);
        let image = pixels(&picture(vec![
            Piece::Item(Item::Rect {
                area,
                radius: 6.,
                fill: gpui::white(),
                border: Some(Border {
                    width: 2.,
                    color: gpui::green(),
                    dashed: false,
                }),
            }),
            Piece::Item(Item::Stroke {
                steps: vec![Step::Move((50., 20.)), Step::Line((60., 20.))],
                width: 4.,
                color: gpui::red(),
                dash: None,
            }),
            Piece::Item(Item::Icon {
                icon: IconName::Pause,
                at: (62., 0.),
                side: 24.,
                color: gpui::white(),
            }),
            Piece::Item(Item::Thumb {
                path: Some(file.to_string_lossy().into_owned()),
                area: Area::new(65., 25., 20., 20.),
                radius: 3.,
                tile: gpui::white(),
                color: gpui::black(),
            }),
        ]));
        assert_eq!(image.dimensions(), (240, 120));
        // Du monde aux pixels : marge de 10, échelle 2.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let at = |x: f64, y: f64| {
            let place = |v: f64| ((v + 10.) * 2.) as u32;
            image.get_pixel(place(x), place(y)).0
        };
        assert_eq!(at(20., 20.), [255; 4], "fond de la carte");
        assert_eq!(
            at(20., 1.),
            Rgba::from(gpui::green()).into_bytes(),
            "bordure"
        );
        assert_eq!(at(0.2, 0.2), [0, 0, 0, 255], "coin arrondi");
        assert_eq!(at(55., 20.), [255, 0, 0, 255], "lien");
        assert_eq!(at(67., 12.), [255; 4], "icône");
        assert_eq!(at(74., 12.), [0, 0, 0, 255], "entre les barres de l'icône");
        assert_eq!(at(75., 35.), [0, 0, 255, 255], "vignette");
    }

    trait Bytes {
        fn into_bytes(self) -> [u8; 4];
    }

    impl Bytes for Rgba {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        fn into_bytes(self) -> [u8; 4] {
            [self.r, self.g, self.b, self.a].map(|part| (part * 255.).round() as u8)
        }
    }

    #[test]
    fn a_title_never_breaks_the_image() {
        let text = Text {
            content: "<b> & \"fin\" \u{1}".into(),
            at: (0., 0.),
            width: 100.,
            size: 13.,
            bold: true,
            mono: false,
            color: gpui::white(),
            align: Align::Left,
        };
        let line = |mono, align| {
            let text = Text {
                mono,
                align,
                ..text.clone()
            };
            Piece::Line(Line {
                text,
                baseline: 12.,
            })
        };
        let lines = [Align::Left, Align::Center, Align::Right].map(|align| line(true, align));
        let lines = lines.into_iter().chain([line(false, Align::Left)]);
        assert_eq!(pixels(&picture(lines.collect())).width(), 240);
    }

    #[test]
    fn a_huge_graph_keeps_a_reasonable_size() {
        assert_eq!(scale(Area::new(0., 0., 800., 400.), 1.), 3.);
        assert_eq!(scale(Area::new(0., 0., 800., 400.), 2.), 4.);
        for (w, h) in [(20_000., 500.), (9_000., 9_000.)] {
            let scale = scale(Area::new(0., 0., w, h), 1.);
            assert!(w * scale <= MAX_SIDE && w * h * scale * scale <= MAX_AREA * 1.001);
        }
    }

    #[test]
    fn the_file_keeps_a_safe_name_and_its_extension() {
        assert_eq!(
            file_name(7, " J8 : l'été / fin "),
            "graphe-7-J8-l-été-fin.png"
        );
        assert_eq!(file_name(7, "../.."), "graphe-7.png");
        let base = tempfile::tempdir().unwrap();
        let chosen = base.path().join("image.PNG");
        assert_eq!(target(chosen.clone()).unwrap(), chosen);
        let chosen = base.path().join("v1.2");
        let path = base.path().join("v1.2.png");
        assert_eq!(target(chosen.clone()).unwrap(), path);
        std::fs::write(&path, "autre").unwrap();
        assert!(target(chosen).is_err(), "jamais remplacé sans accord");
    }
}

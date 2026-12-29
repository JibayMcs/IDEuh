//! Décodage d'une image pour la visionneuse et les textes Markdown. Tout ici est bloquant : hors du fil principal.
//!
//! La carte graphique n'interpole qu'entre pixels voisins : très réduite, une grande image
//! scintillerait. Des moitiés successives sont donc préparées, et la visionneuse dessine la plus
//! petite qui suffit au zoom.

use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui::RenderImage;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{
    AnimationDecoder, ColorType, DynamicImage, Frame, ImageDecoder, ImageError, ImageFormat,
    RgbaImage,
};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;

use crate::ui::i18n::{t, t_with};

/// Au-delà, le fichier n'est pas lu.
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Bornes de décodage, comme celles des miniatures du cœur : une petite image compressée peut
/// annoncer des dimensions énormes.
const MAX_SIDE: u32 = 16384;
const MAX_ALLOC: u64 = 512 * 1024 * 1024;
/// Images d'une animation gardées en mémoire ; au-delà, seule la première est montrée.
const MAX_ANIMATION: usize = 256 * 1024 * 1024;
/// Plus grande texture que toutes les cartes graphiques acceptent.
const MAX_TEXTURE: u32 = 8192;
/// Les moitiés s'arrêtent à cette taille.
const SMALLEST: u32 = 256;
/// Un SVG est dessiné plus grand que sa taille, pour rester net agrandi, dans la limite de
/// `SVG_SIDE` pixels.
const SVG_SCALE: f32 = 4.;
const SVG_SIDE: f32 = 4096.;
/// Les navigateurs ralentissent aussi les images d'animation sans durée.
const DEFAULT_DELAY: Duration = Duration::from_millis(100);

pub fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// Une image prête à dessiner.
pub struct Picture {
    /// Taille réelle, en pixels.
    pub size: (u32, u32),
    /// De la plus grande à la plus petite. Une animation n'en a qu'une.
    pub levels: Vec<Arc<RenderImage>>,
}

impl Picture {
    /// La plus petite version qui a au moins `width` pixels de large.
    pub fn level(&self, width: f32) -> &Arc<RenderImage> {
        #[allow(clippy::cast_precision_loss)]
        let enough = |level: &&Arc<RenderImage>| level.size(0).width.0 as f32 >= width;
        let levels = self.levels.iter().rev();
        levels.clone().find(enough).unwrap_or(&self.levels[0])
    }

    pub fn frames(&self) -> usize {
        self.levels[0].frame_count()
    }

    /// Durée d'une image de l'animation.
    pub fn delay(&self, frame: usize) -> Duration {
        let delay = Duration::from(self.levels[0].delay(frame));
        if delay <= Duration::from_millis(10) {
            DEFAULT_DELAY
        } else {
            delay
        }
    }
}

/// D'où vient l'image.
pub struct Source<'a> {
    pub path: &'a Path,
    /// Contenu à la place de celui du disque (SVG en cours d'édition).
    pub text: Option<&'a str>,
}

type Failure = String;

fn read(source: &Source) -> Result<Vec<u8>, Failure> {
    if let Some(text) = source.text {
        return Ok(text.as_bytes().to_vec());
    }
    let size = std::fs::metadata(source.path)
        .map_err(|e| e.to_string())?
        .len();
    if size > MAX_BYTES {
        let limit = (MAX_BYTES / 1024 / 1024).to_string();
        return Err(t_with("editor.mediaTooLarge", &[("size", &limit)]).into());
    }
    std::fs::read(source.path).map_err(|e| e.to_string())
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::no_limits();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

fn failure(error: ImageError) -> Failure {
    match error {
        ImageError::Limits(_) => {
            let limit = (MAX_ALLOC / 1024 / 1024).to_string();
            t_with("native.media.tooHeavy", &[("size", &limit)]).into()
        }
        error => error.to_string(),
    }
}

/// Première image du fichier, tournée comme l'appareil photo l'indique.
fn still(bytes: &[u8]) -> Result<RgbaImage, Failure> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = limits();
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(failure)?;
    // `into_decoder` ne compte pas l'image produite : la réserver avant de l'allouer, avec la copie
    // que demande la conversion en RGBA.
    limits.reserve(decoder.total_bytes()).map_err(failure)?;
    if decoder.color_type() != ColorType::Rgba8 {
        let (width, height) = decoder.dimensions();
        limits
            .reserve_buffer(width, height, ColorType::Rgba8)
            .map_err(failure)?;
    }
    decoder.set_limits(limits).map_err(failure)?;
    let turned = decoder.orientation().map_err(failure)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(failure)?;
    image.apply_orientation(turned);
    Ok(image.into_rgba8())
}

/// Images d'un GIF ou d'un WebP animé ; `None` s'il n'en a qu'une, ou s'il prendrait trop de
/// mémoire.
fn animation(bytes: &[u8]) -> Option<Vec<Frame>> {
    // Vérifié avant de décoder : chaque image de l'animation en a la taille.
    let small = |(width, height): (u32, u32)| width.max(height) <= MAX_TEXTURE;
    let frames = match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            if !small(decoder.dimensions()) {
                return None;
            }
            decoder.into_frames()
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            if !decoder.has_animation() || !small(decoder.dimensions()) {
                return None;
            }
            decoder.into_frames()
        }
        _ => return None,
    };
    let (mut kept, mut memory) = (Vec::new(), 0);
    // Une image abîmée arrête l'animation : ce qui précède reste.
    for frame in frames.map_while(Result::ok) {
        memory += frame.buffer().as_raw().len();
        if memory > MAX_ANIMATION || !small(frame.buffer().dimensions()) {
            return None;
        }
        kept.push(frame);
    }
    (kept.len() > 1).then_some(kept)
}

/// Moitié d'une image. Les couleurs sont pondérées par l'opacité : celle, invisible, d'un pixel
/// transparent ne déborde pas sur le bord d'une forme.
fn half(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    RgbaImage::from_fn((width / 2).max(1), (height / 2).max(1), |x, y| {
        let mut sums = [0_u32; 4];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let from = ((2 * x + dx).min(width - 1), (2 * y + dy).min(height - 1));
            let pixel = image.get_pixel(from.0, from.1).0;
            let alpha = u32::from(pixel[3]);
            for channel in 0..3 {
                sums[channel] += u32::from(pixel[channel]) * alpha;
            }
            sums[3] += alpha;
        }
        let alpha = sums[3];
        #[allow(clippy::cast_possible_truncation)]
        let color = |sum: u32| (sum + alpha / 2).checked_div(alpha).unwrap_or(0) as u8;
        #[allow(clippy::cast_possible_truncation)]
        let opacity = ((alpha + 2) / 4) as u8;
        image::Rgba([color(sums[0]), color(sums[1]), color(sums[2]), opacity])
    })
}

/// gpui attend des pixels BGRA.
fn swap(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
}

fn levels(mut image: RgbaImage) -> Vec<Arc<RenderImage>> {
    swap(&mut image);
    let mut levels = Vec::new();
    loop {
        let side = image.width().max(image.height());
        let smaller = (side > SMALLEST).then(|| half(&image));
        if side <= MAX_TEXTURE {
            levels.push(Arc::new(RenderImage::new(vec![Frame::new(image)])));
        }
        match smaller {
            Some(next) => image = next,
            None => return levels,
        }
    }
}

/// Options d'un SVG : aucun fichier n'est lu. Un `href` vers un fichier (du projet ou d'un message)
/// n'apporte rien ; une image `data:` embarquée reste, si ses dimensions sont admises.
fn svg_options() -> usvg::Options<'static> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        Arc::new(fonts)
    });
    let data = usvg::ImageHrefResolver::default().resolve_data;
    usvg::Options {
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, bytes, options| {
                fits(&bytes).then(|| data(mime, bytes, options)).flatten()
            }),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

/// Une image embarquée a des dimensions admises : seul son en-tête est lu.
fn fits(bytes: &[u8]) -> bool {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .is_some_and(|(width, height)| width.max(height) <= MAX_SIDE)
}

/// Dessine un SVG à `scale` fois sa taille, sans rien lire hors du document : l'image RGBA, et sa
/// taille réelle.
fn draw_svg(bytes: &[u8], scale: f32) -> Result<(RgbaImage, (u32, u32)), Failure> {
    let tree = usvg::Tree::from_data(bytes, &svg_options()).map_err(|e| e.to_string())?;
    // La taille du document se lit sur un premier rendu.
    let draw = |scale: f32| {
        let svg = tree.size();
        // Au plus `MAX_TEXTURE` de côté, sans déformer le document.
        let max = MAX_TEXTURE as f32;
        let fit = (max / (svg.width() * scale))
            .min(max / (svg.height() * scale))
            .min(1.);
        let (width, height) = (svg.width() * scale * fit, svg.height() * scale * fit);
        let mut pixmap =
            Pixmap::new(width as u32, height as u32).ok_or_else(|| t("native.media.emptySvg"))?;
        let transform = Transform::from_scale(width / svg.width(), height / svg.height());
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let (width, height) = (pixmap.width(), pixmap.height());
        // Pixels RGBA prémultipliés, comme les attend [`levels`].
        RgbaImage::from_raw(width, height, pixmap.take())
            .ok_or_else(|| t("native.media.emptySvg").to_string())
    };
    let natural = draw(1.)?;
    let size = natural.dimensions();
    #[allow(clippy::cast_precision_loss)]
    let side = size.0.max(size.1).max(1) as f32;
    let scale = scale.min(SVG_SIDE / side);
    if scale <= 1. {
        return Ok((natural, size));
    }
    Ok((draw(scale)?, size))
}

pub fn picture(source: &Source) -> Result<Picture, Failure> {
    let bytes = read(source)?;
    if is_svg(source.path) {
        let (image, size) = draw_svg(&bytes, SVG_SCALE)?;
        let levels = levels(image);
        return Ok(Picture { size, levels });
    }
    if let Some(mut frames) = animation(&bytes) {
        for frame in &mut frames {
            swap(frame.buffer_mut());
        }
        return Ok(Picture {
            size: frames[0].buffer().dimensions(),
            levels: vec![Arc::new(RenderImage::new(frames))],
        });
    }
    let image = still(&bytes)?;
    Ok(Picture {
        size: image.dimensions(),
        levels: levels(image),
    })
}

/// Image d'un fichier pour un texte Markdown, voir [`document`].
pub fn file(path: &Path) -> Result<Arc<RenderImage>, Failure> {
    document(&read(&Source { path, text: None })?)
}

/// Image d'un texte Markdown : une seule version, à sa taille réelle, ou réduite à la plus grande
/// texture admise. Le format se lit dans le contenu ; ce qui n'en a pas de connu est un SVG.
pub fn document(bytes: &[u8]) -> Result<Arc<RenderImage>, Failure> {
    if image::guess_format(bytes).is_err() {
        // À la taille réelle : c'est celle à laquelle le Markdown l'affiche.
        let (mut image, _) = draw_svg(bytes, 1.)?;
        swap(&mut image);
        return Ok(Arc::new(RenderImage::new(vec![Frame::new(image)])));
    }
    let mut frames = match animation(bytes) {
        Some(frames) => frames,
        None => {
            let mut image = still(bytes)?;
            while image.width().max(image.height()) > MAX_TEXTURE {
                image = half(&image);
            }
            vec![Frame::new(image)]
        }
    };
    for frame in &mut frames {
        swap(frame.buffer_mut());
    }
    Ok(Arc::new(RenderImage::new(frames)))
}

/// Pixels RGBA à la taille réelle, pour le presse-papiers.
pub fn pixels(source: &Source) -> Result<RgbaImage, Failure> {
    let bytes = read(source)?;
    if is_svg(source.path) {
        return Ok(draw_svg(&bytes, 1.)?.0);
    }
    still(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba};

    fn open(path: &Path) -> Result<Picture, Failure> {
        picture(&Source { path, text: None })
    }

    #[test]
    fn every_announced_format_is_read() {
        let base = tempfile::tempdir().unwrap();
        for name in [
            "a.png", "a.jpg", "a.jpeg", "a.gif", "a.webp", "a.bmp", "a.ico",
        ] {
            let path = base.path().join(name);
            assert_eq!(
                super::super::MediaKind::of(&path),
                super::super::MediaKind::Image
            );
            let format = ImageFormat::from_path(&path).unwrap();
            let image =
                DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 4, Rgba([200, 40, 10, 255])));
            // Le JPEG n'a pas de transparence.
            let image = match format {
                ImageFormat::Jpeg => image.to_rgb8().into(),
                _ => image,
            };
            image.save_with_format(&path, format).unwrap();
            let read = open(&path).unwrap_or_else(|e| panic!("{name} : {e}"));
            assert_eq!(read.size, (8, 4), "{name}");
            let pixel = &read.levels[0].as_bytes(0).unwrap()[..4];
            assert!(pixel[0] < 40 && pixel[2] > 180, "{name}, BGRA : {pixel:?}");
        }
        std::fs::write(base.path().join("b.png"), "pas une image").unwrap();
        assert!(open(&base.path().join("b.png")).is_err());
        assert!(open(&base.path().join("absent.png")).is_err());
    }

    /// En-tête d'un BMP de 24 bits par pixel, sans aucun pixel.
    fn bmp(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"BM".to_vec();
        for value in [54, 0, 54, 40, width, height, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    /// Le fichier n'a pas de pixels : une image dont le décodage commence échoue autrement. Le
    /// message de la borne prouve donc que rien n'a été alloué ni lu.
    #[test]
    fn an_image_over_the_limit_is_refused_before_decoding() {
        let refused = t_with("native.media.tooHeavy", &[("size", "512")]);
        // 768 Mo produits ; puis 412 Mo, mais 549 de plus pour la conversion en RGBA.
        for side in [16000, 12000] {
            let error = still(&bmp(side, side)).unwrap_err();
            assert_eq!(error, refused, "{side}");
            assert_eq!(document(&bmp(side, side)).unwrap_err(), error);
        }
        // Côté trop grand.
        assert_eq!(still(&bmp(MAX_SIDE + 1, 1)).unwrap_err(), refused);
        assert_ne!(still(&bmp(100, 100)).unwrap_err(), refused);
    }

    #[test]
    fn a_document_image_fits_in_a_texture() {
        let mut bytes = Cursor::new(Vec::new());
        let image = RgbaImage::from_pixel(MAX_TEXTURE + 2, 4, Rgba([200, 40, 10, 255]));
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let image = document(bytes.get_ref()).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (4097, 2));
        assert_eq!(image.as_bytes(0).unwrap()[..4], [10, 40, 200, 255]);
    }

    #[test]
    fn an_svg_is_sharp_and_keeps_its_size() {
        let text = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#c8280a"/></svg>"##;
        let source = Source {
            path: Path::new("/nulle/part.SVG"),
            text: Some(text),
        };
        let image = picture(&source).unwrap();
        assert_eq!(image.size, (20, 10));
        assert_eq!(image.levels[0].size(0).width.0, 80);
        let copied = pixels(&source).unwrap();
        assert_eq!(copied.dimensions(), (20, 10));
        assert_eq!(copied.get_pixel(5, 5).0, [200, 40, 10, 255]);
        let broken = Source {
            text: Some("<svg"),
            ..source
        };
        assert!(picture(&broken).is_err());
    }

    #[test]
    fn an_svg_never_reads_the_file_its_href_names() {
        let base = tempfile::tempdir().unwrap();
        let png = base.path().join("rouge.png");
        RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 255]))
            .save(&png)
            .unwrap();
        let text = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10"><image xlink:href="{}" width="20" height="10"/></svg>"##,
            png.display()
        );
        let source = Source {
            path: Path::new("/nulle/part.svg"),
            text: Some(&text),
        };
        let copied = pixels(&source).unwrap();
        assert_eq!(copied.dimensions(), (20, 10));
        // Le fichier rouge n'a pas été lu : rien n'est dessiné au centre.
        assert_eq!(copied.get_pixel(10, 5).0[3], 0);
    }

    #[test]
    fn smaller_versions_serve_small_zooms() {
        let levels = levels(RgbaImage::new(2000, 1000));
        let widths: Vec<i32> = levels.iter().map(|l| l.size(0).width.0).collect();
        assert_eq!(widths, [2000, 1000, 500, 250]);
        let picture = Picture {
            size: (2000, 1000),
            levels,
        };
        let shown = |width| picture.level(width).size(0).width.0;
        assert_eq!([shown(10.), shown(250.), shown(251.)], [250, 250, 500]);
        assert_eq!([shown(1001.), shown(9000.)], [2000, 2000]);
    }

    #[test]
    fn transparent_pixels_do_not_darken_edges() {
        let mut image = RgbaImage::new(2, 2);
        image.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        image.put_pixel(1, 0, Rgba([255, 255, 255, 255]));
        assert_eq!(half(&image).get_pixel(0, 0).0, [255, 255, 255, 128]);
        assert_eq!(half(&RgbaImage::new(1, 5)).dimensions(), (1, 2));
    }

    #[test]
    fn an_animation_keeps_its_frames_and_delays() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("a.gif");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut file);
        for (color, delay) in [(10, 0), (250, 200)] {
            let image = RgbaImage::from_pixel(3, 2, Rgba([color, 0, 0, 255]));
            let delay = Delay::from_numer_denom_ms(delay, 1);
            encoder
                .encode_frame(Frame::from_parts(image, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        let read = open(&path).unwrap();
        assert_eq!((read.frames(), read.size), (2, (3, 2)));
        assert_eq!(read.delay(0), DEFAULT_DELAY);
        assert_eq!(read.delay(1), Duration::from_millis(200));
    }
}

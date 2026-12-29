//! Vignettes des cartes : les miniatures JPEG que le cœur garde en cache, décodées hors du fil
//! d'interface, une seule fois, et seulement quand leur carte est à l'écran.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{App, Context, RenderImage};
use image::{Frame, RgbaImage, imageops};

use super::GraphView;
use super::state::{THUMB_H, THUMB_W};

/// Pixels gardés par pixel de vignette au zoom 1 : nette jusqu'au zoom maximal.
const DENSITY: u32 = 3;
/// Miniatures décodées par lot, l'une après l'autre : la mémoire du décodage reste bornée.
const BATCH: usize = 8;

enum Thumb {
    Loading,
    Ready(Arc<RenderImage>),
    /// Fichier illisible : pas retenté.
    Failed,
}

/// Miniatures par chemin.
#[derive(Default)]
pub struct Thumbs {
    known: HashMap<String, Thumb>,
    loading: bool,
}

impl Thumbs {
    pub fn get(&self, path: &str) -> Option<Arc<RenderImage>> {
        match self.known.get(path) {
            Some(Thumb::Ready(image)) => Some(image.clone()),
            _ => None,
        }
    }

    /// Chargée, en chargement ou illisible : rien à demander.
    pub fn known(&self, path: &str) -> bool {
        self.known.contains_key(path)
    }

    /// Oublie les miniatures des médias supprimés, et leur mémoire graphique.
    pub fn retain(&mut self, paths: &HashSet<&str>, cx: &mut App) {
        self.known.retain(|path, thumb| {
            let kept = paths.contains(path.as_str());
            if let (false, Thumb::Ready(image)) = (kept, &*thumb) {
                cx.drop_image(image.clone(), None);
            }
            kept
        });
    }

    /// La vue disparaît : ses images quittent la mémoire graphique.
    pub fn clear(&mut self, cx: &mut App) {
        self.retain(&HashSet::new(), cx);
    }
}

/// Miniature aux proportions de la vignette, recadrée au centre. Bloquant.
fn load(path: &Path) -> image::ImageResult<Arc<RenderImage>> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (width, height) = (THUMB_W as u32 * DENSITY, THUMB_H as u32 * DENSITY);
    let source = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()?;
    let mut small: RgbaImage = source
        .resize_to_fill(width, height, imageops::FilterType::Triangle)
        .into_rgba8();
    // gpui attend des pixels BGRA.
    for pixel in small.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![Frame::new(small)])))
}

impl GraphView {
    /// Charge les miniatures visibles qui manquent. Un lot à la fois ; la suite est redemandée par
    /// l'image suivante, selon ce qui est alors à l'écran.
    pub(super) fn load_thumbs(&mut self, mut missing: Vec<String>, cx: &mut Context<Self>) {
        if self.thumbs.loading || missing.is_empty() {
            return;
        }
        missing.truncate(BATCH);
        for path in &missing {
            self.thumbs.known.insert(path.clone(), Thumb::Loading);
        }
        self.thumbs.loading = true;
        let work = cx.background_executor().spawn(async move {
            let one = |path: String| {
                let image = load(Path::new(&path));
                if let Err(error) = &image {
                    eprintln!("[ideuh] miniature illisible ({path}) : {error}");
                }
                (path, image.ok())
            };
            missing.into_iter().map(one).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |this, cx| {
                this.thumbs.loading = false;
                for (path, image) in loaded {
                    let thumb = image.map_or(Thumb::Failed, Thumb::Ready);
                    // Un média supprimé entre-temps n'est plus attendu.
                    if let Some(known) = this.thumbs.known.get_mut(&path) {
                        *known = thumb;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumbnail_fills_its_slot() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("capture.jpg");
        let tall = image::RgbImage::from_pixel(64, 256, image::Rgb([200, 40, 10]));
        tall.save(&path).unwrap();
        let image = load(&path).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (150, 114));
        let pixel = &image.as_bytes(0).unwrap()[..4];
        assert!(pixel[0] < 40 && pixel[2] > 180, "BGRA : {pixel:?}");
        std::fs::write(&path, "pas une image").unwrap();
        assert!(load(&path).is_err());
    }
}

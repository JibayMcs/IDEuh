//! Vignettes des cartes : les miniatures JPEG que le cœur garde en cache, décodées hors du fil
//! d'interface, une seule fois, et seulement quand leur carte est à l'écran.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{App, AppContext, Context, RenderImage, Window};
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::media::{MediaItem, graph_media_delete, graph_media_scan};
use image::{Frame, RgbaImage, imageops};

use super::GraphView;
use super::flatten;
use super::state::{THUMB_H, THUMB_W};
use super::tabs::OpenGraph;
use crate::app::commands::OpenFile;
use crate::ui::i18n::t_count;
use crate::ui::media::lightbox::Lightbox;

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
pub(super) fn crop(path: &Path) -> image::ImageResult<RgbaImage> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (width, height) = (THUMB_W as u32 * DENSITY, THUMB_H as u32 * DENSITY);
    let source = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()?;
    Ok(source
        .resize_to_fill(width, height, imageops::FilterType::Triangle)
        .into_rgba8())
}

fn load(path: &Path) -> image::ImageResult<Arc<RenderImage>> {
    let mut small = crop(path)?;
    // gpui attend des pixels BGRA.
    for pixel in small.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![Frame::new(small)])))
}

impl GraphView {
    /// Médias d'un nœud, les plus récents d'abord.
    pub(in crate::ui) fn node_media(&self, node: &str) -> &[MediaItem] {
        self.board.as_ref().map_or(&[], |board| board.media(node))
    }

    /// Une autre instance pilote le projet : rien ne s'efface d'ici.
    pub(in crate::ui) fn is_read_only(&self) -> bool {
        self.board.as_ref().is_none_or(|board| board.read_only())
    }

    pub(in crate::ui) fn thumb(&self, path: &str) -> Option<Arc<RenderImage>> {
        self.thumbs.get(path)
    }

    /// Miniatures demandées hors du canevas.
    pub(in crate::ui) fn want_thumbs(&mut self, mut paths: Vec<String>, cx: &mut Context<Self>) {
        paths.retain(|path| !self.thumbs.known(path));
        self.load_thumbs(paths, cx);
    }

    #[cfg(all(test, unix))]
    pub(in crate::ui) fn lightbox(&self) -> Option<&gpui::Entity<Lightbox>> {
        self.lightbox.as_ref()
    }

    /// Montre un média d'un nœud en grand, par-dessus toute la fenêtre.
    pub(in crate::ui) fn show_media(
        &mut self,
        node: String,
        item: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Demandé depuis la fenêtre à part : la visionneuse couvre celle du projet.
        if window.window_handle() != self.window {
            let (main, view) = (self.window, cx.weak_entity());
            let request = OpenGraph(self.id);
            self.workspace.update(cx, |_, cx| cx.emit(request));
            self.raise(cx);
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, window, cx| {
                    let _ = view.update(cx, |view, cx| view.show_media(node, item, window, cx));
                });
            });
            return;
        }
        let Some((core, _)) = self.project(cx) else {
            return;
        };
        let media = self.node_media(&node).to_vec();
        let Some(rank) = media.iter().position(|m| m.id == item) else {
            return;
        };
        // Le focus d'une visionneuse déjà ouverte n'est pas un endroit où revenir.
        let before = match self.lightbox.take() {
            Some(open) => open.read(cx).before(),
            None => window.focused(cx),
        };
        let view = cx.entity();
        self.lightbox =
            Some(cx.new(|cx| {
                Lightbox::new(core, &view, node.clone(), media, rank, before, window, cx)
            }));
        self.seen(node, cx);
        cx.notify();
    }

    pub(in crate::ui) fn close_lightbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.lightbox.take() {
            let before = open.read(cx).before();
            before.unwrap_or(self.focus.clone()).focus(window, cx);
            cx.notify();
        }
    }

    /// Ouvre un média dans un onglet de l'éditeur.
    pub(in crate::ui) fn open_media(&mut self, path: &str, cx: &mut Context<Self>) {
        let request = OpenFile {
            path: path.into(),
            position: None,
        };
        self.workspace.update(cx, |_, cx| cx.emit(request));
    }

    /// Supprime des médias d'un nœud, leurs fichiers compris. La confirmation est déjà donnée.
    pub(in crate::ui) fn delete_media(
        &mut self,
        node: String,
        ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        // Pour le cœur, une liste vide veut dire « tous ».
        if ids.is_empty() || self.is_read_only() {
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let id = self.id;
        let deleting =
            executor::spawn(
                async move { graph_media_delete(&core, &root, id, Some(node), ids).await },
            );
        cx.spawn(async move |this, cx| {
            let result = flatten(deleting.await);
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.show(Notification::error(error), cx);
                }
                this.reload_media(cx);
            });
        })
        .detach();
    }

    /// Relit les journaux des agents, pour retrouver les médias manqués.
    pub(in crate::ui) fn scan_media(&mut self, cx: &mut Context<Self>) {
        if self.scanning || self.is_read_only() {
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let id = self.id;
        self.scanning = true;
        cx.notify();
        let scan = executor::spawn(async move { graph_media_scan(&core, &root, id).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(scan.await);
            let _ = this.update(cx, |this, cx| {
                this.scanning = false;
                let note = match result {
                    Ok(found) => {
                        let found = i64::try_from(found).unwrap_or(i64::MAX);
                        let text = t_count("orchestrator.media.scanned", found, &[]);
                        Notification::info(text)
                    }
                    Err(error) => Notification::error(error),
                };
                this.show(note, cx);
                this.reload_media(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn is_scanning(&self) -> bool {
        self.scanning
    }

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

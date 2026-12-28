//! Images de test et vignettes.
//!
//! Les PNG de 1024x768 sont écrits au premier lancement dans le cache de l'utilisateur. Chacun est
//! décodé et réduit une seule fois, hors du fil d'interface ; seule la vignette reste en mémoire.
//!
//! La mémoire du décodage est bornée : quelques fils seulement, chacun avec un tampon réutilisé,
//! puis les pages libérées sont rendues au système. Décodées sur les 32 fils de la machine de
//! mesure, les images laissaient environ 200 Mio dans les arènes de glibc (PROTO.md).

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui::RenderImage;
use image::codecs::png::PngDecoder;
use image::{ColorType, Frame, ImageBuffer, ImageDecoder as _, Rgb, RgbImage, RgbaImage, imageops};

pub const SOURCE_W: u32 = 1024;
pub const SOURCE_H: u32 = 768;
/// Taille des vignettes : nette jusqu'au zoom maximal sur un écran à l'échelle 1,5.
pub const THUMB_W: u32 = 192;
pub const THUMB_H: u32 = 144;

/// Dossier des images de test : dans le cache de l'utilisateur (`XDG_CACHE_HOME`, sinon
/// `~/.cache`, sinon `%LOCALAPPDATA%`, sinon le dossier temporaire). Un chemin fixe dans `/tmp`
/// peut être préparé par un autre utilisateur, d'où le cache de l'utilisateur. `measure.py` pose
/// son propre `XDG_CACHE_HOME` pour chaque campagne et le supprime à la fin.
pub fn directory() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    cache.join("ideuh-native").join("graph-images-v1")
}

/// Nombre de fils de décodage, au plus.
pub const WORKERS: usize = 4;

/// Décodeur d'un fil : le tampon de l'image source sert d'une image à la suivante.
#[derive(Default)]
pub struct Loader {
    source: Vec<u8>,
}

impl Loader {
    /// Vignette de l'image `index`, en générant le PNG source s'il manque ou s'il est illisible.
    /// Bloquant : à appeler hors du fil d'interface.
    pub fn load(&mut self, directory: &Path, index: usize) -> Result<Arc<RenderImage>> {
        let path = directory.join(format!("image-{index:04}.png"));
        if self.read(&path).is_err() {
            write(directory, &path, index)?;
            self.read(&path)
                .with_context(|| format!("lecture de {}", path.display()))?;
        }
        let source =
            ImageBuffer::<Rgb<u8>, _>::from_raw(SOURCE_W, SOURCE_H, self.source.as_slice())
                .context("image source tronquée")?;
        let small = imageops::thumbnail(&source, THUMB_W, THUMB_H);
        // gpui attend des pixels BGRA.
        let pixels = small
            .pixels()
            .flat_map(|&Rgb([r, g, b])| [b, g, r, 255])
            .collect();
        let small = RgbaImage::from_raw(THUMB_W, THUMB_H, pixels).context("vignette tronquée")?;
        Ok(Arc::new(RenderImage::new(vec![Frame::new(small)])))
    }

    /// Décode le PNG dans le tampon. Toute autre forme que celle écrite ici est refusée.
    fn read(&mut self, path: &Path) -> Result<()> {
        let decoder = PngDecoder::new(BufReader::new(File::open(path)?))?;
        anyhow::ensure!(
            decoder.dimensions() == (SOURCE_W, SOURCE_H) && decoder.color_type() == ColorType::Rgb8,
            "image de test inattendue"
        );
        self.source
            .resize(usize::try_from(decoder.total_bytes())?, 0);
        decoder.read_image(&mut self.source)?;
        Ok(())
    }
}

/// Écrit l'image de test `index`.
fn write(directory: &Path, path: &Path, index: usize) -> Result<()> {
    std::fs::create_dir_all(directory)
        .with_context(|| format!("création de {}", directory.display()))?;
    // Écriture puis renommage : un autre lancement ne voit jamais un fichier partiel.
    let partial = path.with_extension(format!("{}.part", std::process::id()));
    draw(index)
        .save_with_format(&partial, image::ImageFormat::Png)
        .with_context(|| format!("écriture de {}", partial.display()))?;
    std::fs::rename(&partial, path).with_context(|| format!("renommage vers {}", path.display()))
}

/// Rend au système les pages libérées par le décodage. glibc garde sinon le haut de chaque arène.
/// Sans effet hors de Linux avec glibc.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` n'a pas de précondition et peut être appelée de n'importe quel fil.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Fausse capture d'écran, propre à chaque numéro : dégradé, barre, panneaux et lignes.
fn draw(index: usize) -> RgbImage {
    let seed = (index as u32).wrapping_mul(2_654_435_761);
    let hue = |shift: u32| 60 + ((seed >> shift) % 180) as u8;
    let base = [hue(0), hue(8), hue(16)];
    let mut picture = RgbImage::from_fn(SOURCE_W, SOURCE_H, |x, y| {
        let fade = |c: u8, t: u32| (u32::from(c) * (t + 512) / 1536) as u8;
        Rgb([
            fade(base[0], x),
            fade(base[1], y),
            fade(base[2], (x + y) / 2),
        ])
    });
    let mut block = |x: u32, y: u32, w: u32, h: u32, color: [u8; 3]| {
        for py in y..(y + h).min(SOURCE_H) {
            for px in x..(x + w).min(SOURCE_W) {
                picture.put_pixel(px, py, Rgb(color));
            }
        }
    };
    block(0, 0, SOURCE_W, 56, [30, 31, 34]);
    block(24, 80, 240, 664, [43, 45, 48]);
    block(288, 80, 712, 664, [30, 31, 34]);
    for line in 0..24 {
        let n = seed.rotate_left(line);
        let color = [base[1], base[2], base[0]];
        block(
            320 + n % 80,
            112 + line * 26,
            120 + (n >> 7) % 460,
            12,
            color,
        );
        block(
            48,
            112 + line * 26,
            80 + (n >> 3) % 120,
            10,
            [134, 138, 145],
        );
    }
    // Une pastille de plus en plus à droite : deux vignettes voisines se distinguent.
    block(32 + (index as u32 % 40) * 24, 16, 24, 24, base);
    picture
}

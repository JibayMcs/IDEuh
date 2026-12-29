//! Fichiers qui ne se montrent pas en texte : visionneuse d'images ([`image_view`]) et carte des
//! autres (vidéo, son, PDF, archive…), avec « Ouvrir avec l'application par défaut »
//! ([`file_card`]). L'éditeur les affiche à la place du texte, la visionneuse des médias du graphe
//! ([`lightbox`]) en plein écran.

pub mod decode;
mod file_card;
mod image_view;
pub mod lightbox;
#[cfg(test)]
mod tests;
mod viewport;

use std::path::Path;

use gpui::{
    AnyElement, App, AppContext, Entity, FocusHandle, Focusable, IntoElement, SharedString, Window,
};
use gpui_component::WindowExt;
use gpui_component::button::Button;
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::i18n::dates::full_date_time;
use ideuh_core::platform::Slash;
use ideuh_core::{fs, open};

pub use self::file_card::FileCard;
pub use self::image_view::ImageView;
use super::graph::flatten;
use super::i18n::{lang, t};
use super::icons::IconName;

/// Nature d'un fichier, d'après son extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// Affichée par la visionneuse.
    Image,
    /// Image d'un format que la visionneuse ne lit pas.
    OtherImage,
    Video,
    Audio,
    Pdf,
    Document,
    Archive,
    Font,
    /// Binaire inconnu : rien ne dit qu'une application sait l'ouvrir.
    Unknown,
}

impl MediaKind {
    pub fn of(path: &Path) -> Self {
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        match extension.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" => Self::Image,
            "avif" | "heic" | "heif" | "jxl" | "tif" | "tiff" | "tga" | "psd" | "xcf" | "kra"
            | "icns" => Self::OtherImage,
            "mp4" | "m4v" | "webm" | "ogv" | "mov" | "mkv" | "avi" | "wmv" | "mpg" | "mpeg" => {
                Self::Video
            }
            "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "aac" | "opus" | "wma" | "mid" => {
                Self::Audio
            }
            "pdf" => Self::Pdf,
            "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "epub" => {
                Self::Document
            }
            "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" => Self::Archive,
            "ttf" | "otf" | "ttc" | "woff" | "woff2" => Self::Font,
            _ => Self::Unknown,
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Image | Self::OtherImage => IconName::Image,
            Self::Video => IconName::Film,
            Self::Audio => IconName::Music,
            Self::Pdf | Self::Document => IconName::FileText,
            Self::Archive => IconName::FileArchive,
            Self::Font => IconName::FileType,
            Self::Unknown => IconName::File,
        }
    }

    fn label(self) -> SharedString {
        t(&format!(
            "native.media.kind.{}",
            match self {
                Self::Image | Self::OtherImage => "image",
                Self::Video => "video",
                Self::Audio => "audio",
                Self::Pdf => "pdf",
                Self::Document => "document",
                Self::Archive => "archive",
                Self::Font => "font",
                Self::Unknown => "unknown",
            }
        ))
    }
}

/// Ce fichier est aussi du texte : l'éditeur l'a lu, et peut montrer l'un ou l'autre.
pub fn is_also_text(path: &Path) -> bool {
    decode::is_svg(path) || MediaKind::of(path) == MediaKind::Pdf
}

/// La vue d'un fichier : visionneuse pour une image, carte pour le reste.
#[derive(Clone)]
pub enum MediaView {
    Image(Entity<ImageView>),
    Card(Entity<FileCard>),
}

impl MediaView {
    /// `text` : contenu à montrer à la place de celui du disque (SVG modifié dans l'éditeur).
    pub fn new(core: &Core, path: &Path, text: Option<String>, cx: &mut App) -> Self {
        let (core, path) = (core.clone(), path.to_path_buf());
        if MediaKind::of(&path) == MediaKind::Image {
            Self::Image(cx.new(|cx| ImageView::new(core, path, text, cx)))
        } else {
            Self::Card(cx.new(|cx| FileCard::new(core, path, cx)))
        }
    }

    /// Relit le fichier s'il a changé.
    pub fn reload(&self, text: Option<String>, cx: &mut App) {
        match self {
            Self::Image(view) => view.update(cx, |view, cx| view.reload(text, cx)),
            Self::Card(card) => card.update(cx, |card, cx| card.reload(cx)),
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Image(view) => view.focus_handle(cx),
            Self::Card(card) => card.focus_handle(cx),
        }
    }

    pub fn element(&self) -> AnyElement {
        match self {
            Self::Image(view) => view.clone().into_any_element(),
            Self::Card(card) => card.clone().into_any_element(),
        }
    }
}

/// Taille et date d'un fichier sur le disque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: Option<std::time::SystemTime>,
}

/// Bloquant.
fn stamp(path: &Path) -> std::io::Result<Stamp> {
    let metadata = std::fs::metadata(path)?;
    Ok(Stamp {
        bytes: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Date et heure locales, dans la langue de l'interface.
fn date_time(at: std::time::SystemTime) -> String {
    let at = chrono::DateTime::<chrono::Local>::from(at);
    full_date_time(at.naive_local(), lang())
}

/// Attend une action du système hors du fil principal ; son échec est montré, son succès aussi si
/// `done` est donné.
fn run(
    work: impl FnOnce() -> Result<()> + Send + 'static,
    done: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let work = executor::spawn_blocking(work);
    window
        .spawn(cx, async move |cx| {
            let note = match (flatten(work.await), done) {
                (Ok(()), None) => return,
                (Ok(()), Some(done)) => Notification::info(done),
                (Err(error), _) => Notification::error(error),
            };
            let _ = cx.update(|window, cx| window.push_notification(note, cx));
        })
        .detach();
}

/// Bouton « Ouvrir avec l'application par défaut ».
fn open_button(core: &Core, path: &Path) -> Button {
    let (core, path) = (core.clone(), path.slash());
    Button::new("ouvrir-systeme")
        .icon(IconName::ExternalLink)
        .label(t("native.media.open"))
        .on_click(move |_, window, cx| {
            let (core, path) = (core.clone(), path.clone());
            run(move || open::open_file(&core, &path), None, window, cx);
        })
}

/// Bouton « Afficher dans le gestionnaire de fichiers ».
fn reveal_button(core: &Core, path: &Path) -> Button {
    let (core, path) = (core.clone(), path.slash());
    Button::new("montrer-fichier")
        .icon(IconName::FolderOpen)
        .label(t("native.media.reveal"))
        .on_click(move |_, window, cx| {
            let (core, path) = (core.clone(), path.clone());
            run(move || fs::reveal_path(&core, &path), None, window, cx);
        })
}

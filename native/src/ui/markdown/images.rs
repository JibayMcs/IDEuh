//! Images d'un texte Markdown, à la place du cache de gpui : celui-ci garde chaque image jusqu'à la
//! fin de l'application et ne relit jamais un fichier.
//!
//! [`Images`] borne la mémoire, rend tout (textures comprises) quand il est libéré, et relit une
//! image que la surveillance du disque dit modifiée, créée ou supprimée. Le chemin est vérifié
//! (`guard::check`), lu et décodé hors du fil principal, une image à la fois.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, ElementId, Entity, EntityId, Global, ImageCacheError, ImageSource,
    RenderImage, SharedUri, Subscription, SvgRenderer, Task, WeakEntity, Window,
};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent};
use ideuh_core::guard;
use percent_encoding::percent_decode_str;

use super::links::{Picture, Place};
use crate::app::Workspace;
use crate::ui::media::decode;

/// Images décodées gardées par un cache. Une image seule y tient toujours : `decode` la réduit à la
/// plus grande texture admise.
const BUDGET: usize = 256 * 1024 * 1024;
/// Images suivies, lues ou en échec.
const MAX_ENTRIES: usize = 512;
/// Une image dessinée dans cet intervalle avant la dernière demandée est encore à l'écran.
const RECENT: Duration = Duration::from_secs(1);

type Shown = Result<Arc<RenderImage>, ImageCacheError>;

struct Entry {
    picture: Picture,
    /// Fichier lu, liens symboliques résolus.
    file: Option<PathBuf>,
    /// `None` : jamais lue. L'ancienne reste montrée pendant une relecture.
    shown: Option<Shown>,
    bytes: usize,
    /// À lire à la prochaine demande.
    stale: bool,
    queued: bool,
    /// Pas de place pour elle à côté des autres images à l'écran.
    refused: bool,
    used: Instant,
    /// Vues à redessiner quand l'image change.
    views: HashSet<EntityId>,
}

pub struct Images {
    core: Core,
    entries: HashMap<u64, Entry>,
    queue: VecDeque<u64>,
    reading: Option<Task<()>>,
    budget: usize,
    /// Dernière demande, toutes images confondues.
    latest: Instant,
    _disk: Option<Subscription>,
    _release: Subscription,
}

impl Images {
    pub fn new(core: Core, cx: &mut Context<Self>) -> Self {
        Self {
            core,
            entries: HashMap::new(),
            queue: VecDeque::new(),
            reading: None,
            budget: BUDGET,
            latest: cx.background_executor().now(),
            _disk: None,
            _release: cx.on_release(|this, cx| {
                for (_, entry) in this.entries.drain() {
                    forget(entry.shown, cx);
                }
            }),
        }
    }

    /// Images des textes d'un projet, relues quand ses fichiers changent.
    pub fn of(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(workspace.read(cx).core().clone(), cx);
        this._disk = Some(cx.subscribe(workspace, |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::Project {
                event: ProjectEvent::FsChanged(change),
                ..
            } = event
            {
                this.disk_changed(&change.paths, cx);
            }
        }));
        this
    }

    /// Ces fichiers ou dossiers ont été modifiés, créés ou supprimés : leurs images seront relues
    /// dès qu'elles seront dessinées.
    pub fn disk_changed(&mut self, paths: &[String], cx: &mut Context<Self>) {
        let mut views = HashSet::new();
        for entry in self.entries.values_mut() {
            let Picture::File(asked) = &entry.picture else {
                continue;
            };
            let touched = paths.iter().any(|path| {
                asked.starts_with(path) || entry.file.as_ref().is_some_and(|f| f.starts_with(path))
            });
            if touched {
                entry.stale = true;
                views.extend(entry.views.drain());
            }
        }
        redraw(views, cx);
    }

    /// Image à dessiner maintenant ; `None` tant qu'elle n'est pas lue.
    fn load(
        &mut self,
        key: u64,
        picture: &Picture,
        view: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<Shown> {
        let now = cx.background_executor().now();
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            picture: picture.clone(),
            file: None,
            shown: None,
            bytes: 0,
            stale: true,
            queued: false,
            refused: false,
            used: now,
            views: HashSet::new(),
        });
        if now.saturating_duration_since(entry.used) > RECENT {
            // De retour à l'écran : la place manquait peut-être à cause d'images parties depuis.
            entry.stale |= std::mem::take(&mut entry.refused);
            entry.views.clear();
        }
        entry.used = now;
        entry.views.insert(view);
        self.latest = now;
        let shown = entry.shown.clone();
        if entry.stale && !entry.queued {
            entry.queued = true;
            self.queue.push_back(key);
            self.read_queue(cx);
        }
        shown
    }

    fn read_queue(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            return;
        }
        self.reading = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some((key, picture))) = this.update(cx, |this, _| this.next()) {
                let Ok((core, renderer)) =
                    this.read_with(cx, |this, cx| (this.core.clone(), cx.svg_renderer()))
                else {
                    break;
                };
                let work = cx.background_spawn(async move { read(&core, &picture, &renderer) });
                let (file, shown) = work.await;
                if this
                    .update(cx, |this, cx| this.done(key, file, shown, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Image suivante à lire. Celles qui ont quitté l'écran entre-temps attendront d'y revenir.
    fn next(&mut self) -> Option<(u64, Picture)> {
        while let Some(key) = self.queue.pop_front() {
            let recent = self.latest.checked_sub(RECENT);
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            entry.queued = false;
            if recent.is_none_or(|recent| entry.used >= recent) {
                // Un changement pendant la lecture la redemandera.
                entry.stale = false;
                return Some((key, entry.picture.clone()));
            }
        }
        self.reading = None;
        None
    }

    fn done(&mut self, key: u64, file: Option<PathBuf>, shown: Shown, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        entry.file = file;
        entry.bytes = shown.as_ref().map_or(0, |image| weight(image));
        let old = entry.shown.replace(shown);
        let views = std::mem::take(&mut entry.views);
        forget(old, cx);
        self.trim(key, cx);
        redraw(views, cx);
    }

    /// Fait de la place à l'image `key` : les plus anciennes hors de l'écran partent d'abord. S'il
    /// n'y en a plus, c'est elle qui n'est pas montrée, sans quoi les images à l'écran se
    /// chasseraient l'une l'autre sans fin.
    fn trim(&mut self, key: u64, cx: &mut Context<Self>) {
        loop {
            let bytes: usize = self.entries.values().map(|entry| entry.bytes).sum();
            let heavy = bytes > self.budget;
            if !heavy && self.entries.len() <= MAX_ENTRIES {
                return;
            }
            let latest = self.latest;
            let gone = |(other, entry): &(&u64, &Entry)| {
                **other != key
                    && (!heavy || entry.bytes > 0)
                    && latest.saturating_duration_since(entry.used) > RECENT
            };
            let others = self.entries.iter().filter(gone);
            if let Some(oldest) = others.min_by_key(|(_, entry)| entry.used).map(|(k, _)| *k) {
                forget(self.entries.remove(&oldest).and_then(|e| e.shown), cx);
                continue;
            }
            if let Some(entry) = self
                .entries
                .get_mut(&key)
                .filter(|e| heavy && e.bytes < bytes)
            {
                entry.refused = true;
                entry.bytes = 0;
                let full = failed("pas assez de mémoire pour cette image");
                let refused = entry.shown.replace(full);
                forget(refused, cx);
            }
            return;
        }
    }

    #[cfg(test)]
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
    }

    /// Largeur de l'image d'un fichier, `Err` si elle n'a pas pu être lue, `None` si elle ne l'est
    /// pas encore ou plus.
    #[cfg(test)]
    pub fn width(&self, path: &std::path::Path) -> Option<Result<i32, String>> {
        let mut entries = self.entries.values();
        let entry = entries.find(|e| matches!(&e.picture, Picture::File(file) if file == path))?;
        Some(match entry.shown.as_ref()? {
            Ok(image) => Ok(image.size(0).width.0),
            Err(error) => Err(error.to_string()),
        })
    }

    #[cfg(test)]
    pub fn pictures(&self) -> Vec<Arc<RenderImage>> {
        let shown = self.entries.values().filter_map(|e| e.shown.clone());
        shown.filter_map(Result::ok).collect()
    }
}

/// Source d'une image du texte situé à `place`. Une adresse du web reste telle quelle : elle n'est
/// pas téléchargée.
pub fn source(images: &WeakEntity<Images>, place: &Place, uri: &SharedUri) -> ImageSource {
    let Some(picture) = place.image(uri) else {
        return uri.clone().into();
    };
    let (images, key) = (images.clone(), gpui::hash(&picture));
    ImageSource::from(move |window: &mut Window, cx: &mut App| {
        let view = window.current_view();
        let images = images.upgrade()?;
        images.update(cx, |images, cx| images.load(key, &picture, view, cx))
    })
}

/// Caches des messages, un par projet, tenus par les messages dessinés.
#[derive(Default)]
struct Shared(HashMap<EntityId, WeakEntity<Images>>);

impl Global for Shared {}

struct Held(Entity<Images>);

/// Cache commun aux messages d'un projet, libéré quand plus aucun n'est dessiné.
pub fn shared(
    id: ElementId,
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> WeakEntity<Images> {
    let held = window.use_keyed_state(id, cx, |_, cx| {
        let known = &mut cx.default_global::<Shared>().0;
        known.retain(|_, images| images.upgrade().is_some());
        let found = known.get(&workspace.entity_id()).and_then(|i| i.upgrade());
        Held(found.unwrap_or_else(|| {
            let images = cx.new(|cx| Images::of(workspace, cx));
            let known = &mut cx.default_global::<Shared>().0;
            known.insert(workspace.entity_id(), images.downgrade());
            images
        }))
    });
    held.read(cx).0.downgrade()
}

fn redraw(views: HashSet<EntityId>, cx: &mut App) {
    for view in views {
        cx.notify(view);
    }
}

/// L'image quitte aussi la mémoire graphique.
fn forget(shown: Option<Shown>, cx: &mut App) {
    if let Some(Ok(image)) = shown {
        cx.drop_image(image, None);
    }
}

fn weight(image: &RenderImage) -> usize {
    let frames = 0..image.frame_count();
    frames
        .filter_map(|i| image.as_bytes(i))
        .map(<[u8]>::len)
        .sum()
}

fn failed(reason: impl Into<String>) -> Shown {
    Err(ImageCacheError::Asset(reason.into().into()))
}

/// Lit et décode une image, et dit quel fichier a été lu. Bloquant.
fn read(core: &Core, picture: &Picture, renderer: &SvgRenderer) -> (Option<PathBuf>, Shown) {
    let shown = |result: Result<_, String>| result.or_else(failed);
    match picture {
        // Un document ne fait pas lire hors du projet : le cœur en juge.
        Picture::File(path) => match guard::check(core, path) {
            Ok(file) => {
                // Lire un tube nommé attendrait sans fin.
                let image = match file.is_absolute() && file.is_file() {
                    true => decode::file(&file, renderer),
                    false => Err(format!("{} : fichier introuvable", file.display())),
                };
                (Some(file), shown(image))
            }
            Err(e) => (None, failed(e.to_string())),
        },
        Picture::Data(url) => {
            let image = match data(url) {
                Some(bytes) => decode::document(&bytes, renderer),
                None => Err("adresse data: illisible".into()),
            };
            (None, shown(image))
        }
    }
}

/// Contenu d'une adresse `data:`.
pub(super) fn data(url: &str) -> Option<Vec<u8>> {
    let (head, body) = url.split_once(',')?;
    let body: Vec<u8> = percent_decode_str(body).collect();
    let encoded = head
        .rsplit(';')
        .next()
        .is_some_and(|last| last.trim().eq_ignore_ascii_case("base64"));
    if encoded { base64(&body) } else { Some(body) }
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for &letter in text {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ if letter.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

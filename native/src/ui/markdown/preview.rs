//! Aperçu d'un document Markdown : une liste de blocs, dont seuls ceux à l'écran sont dessinés.
//! Le découpage se fait hors du fil principal, une fois à la fois, et une frappe ne redessine que
//! les blocs qu'elle change.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Pixels, Render, SharedString, Styled,
    Task, Window, canvas, div, list, px,
};
use gpui_component::ActiveTheme;
use gpui_component::input::Rope;
use gpui_component::scroll::Scrollbar;
use gpui_component::text::TextView;

use super::blocks::{self, Document, Kind};
use super::images::{self, Images};
use super::links::{Link, Place};
use super::text_view;

/// Délai entre deux mises à jour pendant la frappe.
const UPDATE_DELAY: Duration = Duration::from_millis(120);
/// Blocs préparés au-dessus et au-dessous de l'écran.
const OVERDRAW: f32 = 400.;

/// Un lien vers autre chose que ce document a été suivi.
#[derive(Debug, Clone, PartialEq)]
pub struct Followed(pub Link);

impl EventEmitter<Followed> for Preview {}

pub struct Preview {
    place: Place,
    /// Libérées avec l'aperçu.
    images: Entity<Images>,
    document: Document,
    /// Identité de chaque bloc à l'écran : elle suit le bloc quand d'autres s'insèrent avant lui.
    ids: Vec<u64>,
    next_id: u64,
    list: ListState,
    /// Hauteurs des blocs déjà vus, et la largeur pour laquelle elles valent.
    heights: HashMap<u64, Pixels>,
    width: Pixels,
    /// Ligne à montrer en haut dès que la hauteur de son bloc est connue.
    wanted: Option<f32>,
    /// Ligne à retrouver dans le texte en cours de découpage.
    carried: Option<f32>,
    /// Texte à découper, pas encore pris par `updating`.
    next: Option<Rope>,
    updating: Option<Task<()>>,
    /// Un texte est en cours de découpage.
    parsing: bool,
    /// Change avec le document.
    revision: usize,
}

impl Preview {
    pub fn new(place: Place, images: Entity<Images>) -> Self {
        Self {
            place,
            images,
            document: Document::default(),
            ids: Vec::new(),
            next_id: 0,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            heights: HashMap::new(),
            width: px(0.),
            wanted: None,
            carried: None,
            next: None,
            updating: None,
            parsing: false,
            revision: 0,
        }
    }

    /// Le document a pu changer de nom : ses chemins relatifs aussi.
    pub fn set_place(&mut self, path: &Path, root: Option<&Path>, cx: &mut Context<Self>) {
        let place = Place::of(path, root);
        if self.place != place {
            self.place = place;
            cx.notify();
        }
    }

    /// Donne un nouveau texte à montrer. Le premier l'est au plus tôt ; ensuite, les frappes
    /// rapprochées sont regroupées.
    pub fn set_text(&mut self, text: Rope, cx: &mut Context<Self>) {
        self.next = Some(text);
        if self.updating.is_some() {
            return;
        }
        let mut wait = self.revision > 0;
        self.updating = Some(cx.spawn(async move |this, cx| {
            loop {
                if wait {
                    cx.background_executor().timer(UPDATE_DELAY).await;
                }
                wait = true;
                let next = this.update(cx, |this, _| {
                    let next = this.next.take();
                    this.parsing = next.is_some();
                    if next.is_none() {
                        this.updating = None;
                    }
                    next
                });
                let Ok(Some(text)) = next else { break };
                let parsing = cx.background_spawn(async move { blocks::parse(&text.to_string()) });
                let document = parsing.await;
                if this.update(cx, |this, cx| this.show(document, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn show(&mut self, document: Document, cx: &mut Context<Self>) {
        let (old, new) = document.changed_from(&self.document);
        let kept = old.len().min(new.len());
        // Les blocs modifiés sur place gardent leur identité et leur place à l'écran ; seuls les
        // autres entrent dans la liste ou en sortent.
        let same = old.start..old.start + kept;
        for id in &self.ids[old.clone()] {
            self.heights.remove(id);
        }
        // La liste a pu être dessinée vide, le temps du découpage : gpui décalerait alors le haut
        // derrière les blocs insérés, et le document s'ouvrirait à sa fin.
        let empty = self.ids.is_empty();
        let first = self.next_id;
        let added = (new.len() - kept) as u64;
        self.next_id += added;
        self.ids.splice(same.end..old.end, first..first + added);
        if same.end < old.end || added > 0 {
            self.list.splice(same.end..old.end, added as usize);
        }
        if !same.is_empty() {
            self.list.remeasure_items(same);
        }
        if empty {
            self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
        self.document = document;
        self.revision += 1;
        self.parsing = false;
        if let Some(line) = self.carried.take_if(|_| self.next.is_none()) {
            self.restore_line(line, cx);
        }
        cx.notify();
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    #[cfg(test)]
    pub fn images(&self) -> &Entity<Images> {
        &self.images
    }

    /// Nombre de blocs dessinés jusqu'ici.
    #[cfg(test)]
    pub fn measured(&self) -> usize {
        self.heights.values().filter(|h| **h > px(0.)).count()
    }

    /// Bloc en haut de l'aperçu, et la part déjà défilée.
    #[cfg(test)]
    pub fn top(&self) -> (usize, Pixels) {
        let top = self.list.logical_scroll_top();
        (top.item_ix, top.offset_in_item)
    }

    pub fn revision(&self) -> usize {
        self.revision
    }

    fn height(&self, index: usize) -> Option<Pixels> {
        let shown = self.list.bounds_for_item(index).map(|b| b.size.height);
        shown.or_else(|| self.heights.get(self.ids.get(index)?).copied())
    }

    /// Ligne de la source (fractionnaire, à partir de 0) en haut de l'aperçu.
    pub fn top_line(&self) -> Option<f32> {
        let top = self.list.logical_scroll_top();
        let height = self.height(top.item_ix)?.max(px(1.));
        self.document
            .line_at(top.item_ix, top.offset_in_item / height)
    }

    /// Tout en haut, sans position en attente.
    pub fn at_start(&self) -> bool {
        let top = self.list.logical_scroll_top();
        let waiting = self.wanted.is_some() || self.carried.is_some();
        !waiting && top.item_ix == 0 && top.offset_in_item == px(0.)
    }

    /// Reprend la lecture à une ligne de la source : comme [`Self::scroll_to_line`], mais tient
    /// aussi compte du texte pas encore découpé et d'une largeur qui change.
    pub fn restore_line(&mut self, line: f32, cx: &mut Context<Self>) {
        self.scroll_to_line(line, cx);
        self.wanted = Some(line);
        self.carried = (self.parsing || self.next.is_some()).then_some(line);
    }

    /// Montre une ligne de la source en haut de l'aperçu.
    pub fn scroll_to_line(&mut self, line: f32, cx: &mut Context<Self>) {
        self.carried = None;
        let Some((index, part)) = self.document.at_line(line) else {
            // Pas encore découpé.
            self.wanted = Some(line);
            return;
        };
        let height = self.height(index);
        // Hauteur inconnue : le haut du bloc d'abord, le reste une fois qu'il est mesuré.
        self.wanted = height.is_none().then_some(line);
        self.list.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: height.unwrap_or_default() * part,
        });
        cx.notify();
    }

    /// Suit un lien du document.
    pub fn follow(&mut self, url: &str, cx: &mut Context<Self>) {
        match self.place.link(url) {
            Some(Link::Anchor(anchor)) => {
                if let Some(index) = self.document.anchor(&anchor.to_lowercase()) {
                    self.wanted = None;
                    self.carried = None;
                    self.list.scroll_to(ListOffset {
                        item_ix: index,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                }
            }
            Some(link) => cx.emit(Followed(link)),
            None => {}
        }
    }

    /// Après le dessin : retient les hauteurs, et finit un défilement qui en attendait une.
    fn drawn(&mut self, width: Pixels, cx: &mut Context<Self>) {
        if self.width != width {
            self.width = width;
            self.heights.clear();
        }
        let top = self.list.logical_scroll_top().item_ix;
        for index in top..self.ids.len() {
            let Some(bounds) = self.list.bounds_for_item(index) else {
                break;
            };
            self.heights.insert(self.ids[index], bounds.size.height);
        }
        if let Some(line) = self.wanted.take_if(|_| !self.ids.is_empty()) {
            let carried = self.carried;
            self.scroll_to_line(line, cx);
            self.carried = carried;
            // Un bloc déjà dessiné sans hauteur n'en aura pas : ne pas insister.
            self.wanted = None;
        }
    }

    fn block(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(block), Some(id)) = (self.document.blocks.get(index), self.ids.get(index)) else {
            return div().into_any_element();
        };
        let above = match block.kind {
            Kind::Heading(1 | 2, _) if index > 0 => px(16.),
            Kind::Heading(..) if index > 0 => px(8.),
            _ if index == 0 => px(18.),
            _ => px(0.),
        };
        let below = match index + 1 == self.ids.len() {
            true => px(80.),
            false => px(12.),
        };
        let (this, place) = (cx.weak_entity(), self.place.clone());
        let images = self.images.downgrade();
        let text: TextView = text_view(("bloc-markdown", *id), block.source.clone())
            .image_source(move |uri| images::source(&images, &place, uri))
            .on_link_click(move |url: &SharedString, event, _, cx| {
                if !event.is_right_click() {
                    let _ = this.update(cx, |this, cx| this.follow(url, cx));
                }
            });
        div()
            .w_full()
            .px(px(28.))
            .pt(above)
            .pb(below)
            .child(text)
            .into_any_element()
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let blocks = cx.processor(|this, index: usize, _, cx| this.block(index, cx));
        let this = cx.weak_entity();
        let after = canvas(
            |_, _, _| (),
            move |bounds, (), _, cx| {
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| this.drawn(bounds.size.width, cx));
                });
            },
        );
        div()
            .id("apercu-markdown")
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(list(self.list.clone(), blocks).size_full())
            .child(after.absolute().top_0().left_0().w_full().h_0())
            .child(Scrollbar::vertical(&self.list))
    }
}

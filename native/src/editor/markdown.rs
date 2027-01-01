//! Fichiers Markdown : source, aperçu à côté de la source ou aperçu seul. L'aperçu lui-même est
//! dans `ui/markdown`.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    ParentElement, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{EditorState, RopeExt};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex};

use super::area::EditorView;
use super::linked::{self, Link, Linked, Sides};
use crate::ui::commands::{MarkdownPreview, MarkdownSource, MarkdownSplit};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::markdown::{
    self, Followed, Mode, Preview, images::Images, is_markdown, links::Place,
};

pub(super) use super::linked::Leader;

/// Aperçu d'un onglet, créé la première fois qu'il est montré.
pub(super) struct Pane {
    pub preview: Entity<Preview>,
    /// Le texte a changé depuis le dernier envoi à l'aperçu.
    pub stale: bool,
    link: Link,
    _followed: Subscription,
}

impl Pane {
    /// `leader` mène, et l'autre côté le rejoint aussitôt.
    pub fn restart(&mut self, leader: Leader) {
        self.link.restart(leader);
    }
}

impl Linked for EditorView {
    fn sides(&mut self) -> Option<Sides<'_>> {
        let id = self.tabs.active()?.id;
        let data = &mut self.tabs.get_mut(id)?.data;
        let pane = data.markdown.as_mut()?;
        Some((&mut pane.link, data.state.clone(), pane.preview.clone()))
    }

    fn presentation(&self, cx: &App) -> Mode {
        self.markdown_mode(cx)
    }

    fn line_height(&self, _: &App) -> f32 {
        self.options.line_height
    }

    fn position_asked(&self) -> bool {
        let tab = self.tabs.active();
        tab.is_some_and(|tab| tab.data.reveal.is_some())
    }
}

impl EditorView {
    /// Présentation du fichier affiché ; `Source` pour tout autre fichier que du Markdown.
    pub fn markdown_mode(&self, cx: &App) -> Mode {
        let markdown = self.active_state().is_some() && self.path().is_some_and(is_markdown);
        match markdown {
            true => markdown::mode(cx),
            false => Mode::Source,
        }
    }

    /// Éditeur dessiné : aucun quand l'aperçu est seul.
    pub(super) fn drawn_state(&self, cx: &App) -> Option<&Entity<EditorState>> {
        let hidden = self.markdown_mode(cx) == Mode::Preview;
        self.active_state().filter(|_| !hidden)
    }

    /// Aperçu du fichier affiché, s'il a été montré.
    #[cfg(test)]
    pub fn preview(&self) -> Option<&Entity<Preview>> {
        self.tabs
            .active()?
            .data
            .markdown
            .as_ref()
            .map(|pane| &pane.preview)
    }

    fn set_markdown_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        markdown::set_mode(mode, &self.core, cx);
    }

    /// Le mode a changé. Le focus ne reste pas à un éditeur qui n'est plus dessiné, et y revient
    /// avec lui.
    pub(super) fn markdown_mode_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .active_state()
            .map(|state| state.read(cx).focus_handle(cx));
        let text = text.is_some_and(|text| text.is_focused(window));
        if text || self.focus.contains_focused(window, cx) {
            self.focus_active(window, cx);
        }
        // La position de lecture suit au prochain dessin, voir `linked::carry_line`.
        cx.notify();
    }

    /// Donne la main à un côté. L'autre ne bouge qu'à partir du premier défilement.
    pub(super) fn lead(&mut self, leader: Leader, cx: &App) {
        linked::lead(self, leader, cx);
    }

    /// Avant le dessin : l'aperçu montré reçoit le dernier texte, et la position de lecture suit un
    /// changement de présentation.
    pub(super) fn feed_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.markdown_mode(cx);
        if mode == Mode::Source {
            linked::carry_line(self, window, cx);
            return;
        }
        let workspace = self.workspace.clone();
        let root = self.workspace.read(cx).root().map(Path::to_path_buf);
        let id = self.tabs.active().map(|tab| tab.id);
        let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) else {
            return;
        };
        let pane = tab.data.markdown.get_or_insert_with(|| {
            let images = cx.new(|cx| Images::of(&workspace, cx));
            let place = Place::of(&tab.path, root.as_deref());
            let preview = cx.new(|_| Preview::new(place, images));
            let followed = |this: &mut Self,
                            _: &Entity<Preview>,
                            Followed(link): &Followed,
                            window: &mut Window,
                            cx: &mut Context<Self>| {
                markdown::open(link, &this.workspace.clone(), window, cx);
            };
            Pane {
                _followed: cx.subscribe_in(&preview, window, followed),
                preview,
                stale: true,
                link: Link::new(Mode::Source),
            }
        });
        let text = std::mem::take(&mut pane.stale).then(|| tab.data.state.read(cx).text().clone());
        pane.preview.update(cx, |preview, cx| {
            preview.set_place(&tab.path, root.as_deref(), cx);
            if let Some(text) = text {
                preview.set_text(text, cx);
            }
        });
        linked::carry_line(self, window, cx);
    }

    /// L'aperçu est seul : une position demandée s'y montre, faute d'éditeur dessiné.
    pub(super) fn reveal_in_preview(&mut self, cx: &mut Context<Self>) {
        let id = self.tabs.active().map(|tab| tab.id);
        let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) else {
            return;
        };
        let (Some(range), Some(pane)) = (tab.data.reveal.take(), &tab.data.markdown) else {
            return;
        };
        let line = tab
            .data
            .state
            .read(cx)
            .text()
            .offset_to_point(range.start)
            .row;
        pane.preview
            .update(cx, |preview, cx| preview.scroll_to_line(line as f32, cx));
    }

    /// La bascule Source, Côte à côte, Aperçu de l'en-tête d'un fichier Markdown.
    pub(super) fn mode_switch(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.active_state()?;
        self.path().filter(|path| is_markdown(path))?;
        let choose = |this: &mut Self, mode, window: &mut Window, cx: &mut Context<Self>| {
            this.set_markdown_mode(mode, cx);
            this.focus_active(window, cx);
        };
        Some(mode_buttons(markdown::mode(cx), choose, cx))
    }

    /// Commandes de palette, proposées sur un fichier Markdown seulement.
    pub(super) fn mode_actions<E: InteractiveElement + FluentBuilder>(
        &self,
        view: E,
        cx: &mut Context<Self>,
    ) -> E {
        let markdown = self.active_state().is_some() && self.path().is_some_and(is_markdown);
        view.when(markdown, |view| {
            view.on_action(cx.listener(|this, _: &MarkdownSource, _, cx| {
                this.set_markdown_mode(Mode::Source, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownSplit, _, cx| {
                this.set_markdown_mode(Mode::Split, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownPreview, _, cx| {
                this.set_markdown_mode(Mode::Preview, cx);
            }))
        })
    }

    /// Le texte et son aperçu, selon le mode.
    pub(super) fn with_preview(
        &self,
        text: impl FnOnce(&mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self
            .tabs
            .active()
            .and_then(|tab| tab.data.markdown.as_ref());
        let preview = pane.map(|pane| pane.preview.clone());
        match (self.markdown_mode(cx), preview) {
            (Mode::Source, _) | (_, None) => text(cx),
            (Mode::Preview, Some(preview)) => preview.into_any_element(),
            (Mode::Split, Some(preview)) => {
                let half = || div().flex_1().min_w_0().h_full();
                let border = cx.theme().border;
                h_flex()
                    .relative()
                    .size_full()
                    .child(half().child(text(cx)))
                    .child(half().border_l_1().border_color(border).child(preview))
                    // Dessiné en dernier : les deux côtés sont alors à leur place de cette image.
                    .child(linked::scroll_link(cx))
                    .into_any_element()
            }
        }
    }
}

/// La bascule Source, Côte à côte, Aperçu : celle de l'éditeur et de la page Skills.
pub fn mode_buttons<V: 'static>(
    current: Mode,
    choose: fn(&mut V, Mode, &mut Window, &mut Context<V>),
    cx: &mut Context<V>,
) -> impl IntoElement + use<V> {
    let modes = [
        (Mode::Source, "markdown-source", IconName::CodeXml, "source"),
        (Mode::Split, "markdown-split", IconName::Columns2, "split"),
        (Mode::Preview, "markdown-preview", IconName::Eye, "preview"),
    ];
    let buttons = modes.map(|(mode, id, icon, key)| {
        let button = Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .label(t(&format!("editor.markdown.{key}Label")))
            .selected(mode == current)
            .tooltip(t(&format!("editor.markdown.{key}")))
            .on_click(cx.listener(move |this, _, window, cx| choose(this, mode, window, cx)));
        div().debug_selector(move || id.to_string()).child(button)
    });
    h_flex().flex_none().gap_0p5().children(buttons)
}

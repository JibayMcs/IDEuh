//! Dessin de la page : les avis, la liste par origine, puis le skill choisi.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
    relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::skills::{SkillEntry, SkillOrigin, header};

use super::{Disk, GROUPS, Open, SkillsPage, group};
use crate::app;
use crate::editor::linked::{self, Leader};
use crate::editor::mode_buttons;
use crate::theme;
use crate::ui::commands::{
    MarkdownPreview, MarkdownSource, MarkdownSplit, SaveFile, ShowPluginSettings,
};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::markdown::Mode;
use crate::ui::style::{SPACE_LG, SPACE_SM, SPACE_XS};

/// Largeur de la liste, et celle qu'elle prend dans une petite fenêtre.
const LIST: f32 = 280.;
const NARROW_LIST: f32 = 210.;
const NARROW: f32 = 1100.;

/// Petit repère d'une ligne : une icône et son mot.
fn mark(icon: IconName, text: SharedString, color: Hsla) -> impl IntoElement {
    h_flex()
        .flex_none()
        .gap_1()
        .text_xs()
        .text_color(color)
        .child(Icon::new(icon).xsmall())
        .child(text)
}

/// Bandeau : une phrase et, au besoin, ses boutons.
fn banner(icon: IconName, text: SharedString, color: Hsla, buttons: Vec<Button>) -> AnyElement {
    h_flex()
        .flex_none()
        .flex_wrap()
        .gap(SPACE_SM)
        .px(SPACE_LG)
        .py(SPACE_XS)
        .text_sm()
        .child(Icon::new(icon).small().text_color(color))
        .child(div().flex_1().min_w(px(180.)).child(text))
        .children(buttons)
        .into_any_element()
}

fn centered(text: SharedString, color: Hsla) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .text_color(color)
        .child(text)
        .into_any_element()
}

fn loading() -> AnyElement {
    h_flex()
        .size_full()
        .justify_center()
        .gap(SPACE_SM)
        .child(Spinner::new())
        .child(t("native.skills.loading"))
        .into_any_element()
}

fn origin_label(origin: &SkillOrigin) -> SharedString {
    match origin {
        SkillOrigin::Plugin { name } => t_with("native.skills.origin.plugin", &[("name", name)]),
        other => t(&format!("native.skills.group.{}", GROUPS[group(other)])),
    }
}

impl SkillsPage {
    fn notices(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, border) = (theme.muted_foreground, theme.warning, theme.border);
        let enabled = app::state(cx)
            .read(cx)
            .core()
            .settings
            .get()
            .plugins
            .claude_enabled;
        let disabled = (!enabled).then(|| {
            let activate = Button::new("activer-le-plugin")
                .small()
                .outline()
                .label(t("native.skills.enablePlugin"))
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(ShowPluginSettings), cx);
                });
            banner(
                IconName::TriangleAlert,
                t("native.skills.pluginDisabled"),
                warning,
                vec![activate],
            )
        });
        v_flex()
            .flex_none()
            .border_b_1()
            .border_color(border)
            .child(banner(
                IconName::Info,
                t("native.skills.newConversations"),
                muted,
                Vec::new(),
            ))
            .children(disabled)
            .into_any_element()
    }

    fn row(
        &self,
        index: usize,
        entry: &SkillEntry,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, danger, info) = (
            theme.muted_foreground,
            theme.warning,
            theme.danger,
            theme.info,
        );
        let hover = theme.muted;
        let roles = theme::roles(cx);
        let ring = match focused && index == self.cursor {
            true => theme::color(roles.focus),
            false => gpui::transparent_black(),
        };
        let selected = self
            .open
            .as_ref()
            .is_some_and(|open| open.entry.id == entry.id);
        let mut marks = Vec::new();
        let mut add = |shown: bool, icon, key: &str, color| {
            if shown {
                marks.push(mark(icon, t(&format!("native.skills.mark.{key}")), color));
            }
        };
        add(entry.modified, IconName::Pencil, "modified", info);
        add(entry.update_available, IconName::ArrowUp, "update", warning);
        add(!entry.editable, IconName::LockKeyhole, "readonly", muted);
        add(
            entry.error.is_some(),
            IconName::TriangleAlert,
            "error",
            danger,
        );
        add(
            entry.duplicates_shipped,
            IconName::Copy,
            "duplicate",
            warning,
        );
        let id = entry.id.clone();
        let selector = format!("skill-{}", entry.id);
        v_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .gap_0p5()
            .px(SPACE_SM)
            .py(SPACE_XS)
            .mx(SPACE_XS)
            .rounded(theme.radius)
            .border_2()
            .border_color(ring)
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .when(selected, |row| row.bg(theme::color(roles.selection)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cursor = index;
                this.select(id.clone(), window, cx);
            }))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(entry.description.clone()),
            )
            .when(!marks.is_empty(), |row| {
                row.child(h_flex().flex_wrap().gap(SPACE_SM).children(marks))
            })
            .into_any_element()
    }

    fn list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown(cx);
        let count = shown.len();
        if count == 0 {
            return;
        }
        let cursor = self.cursor.min(count - 1);
        let chosen = shown[cursor].id.clone();
        let next = match event.keystroke.key.as_str() {
            "up" => cursor.saturating_sub(1),
            "down" => (cursor + 1).min(count - 1),
            "home" => 0,
            "end" => count - 1,
            "enter" | "space" => {
                cx.stop_propagation();
                self.select(chosen, window, cx);
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.cursor = next;
        // Les titres de groupe comptent parmi les enfants de la liste.
        let groups = match self.search.read(cx).value().trim().is_empty() {
            true => group(&self.shown(cx)[next].origin) + 1,
            false => {
                let shown = self.shown(cx);
                let mut groups: Vec<_> = shown[..=next].iter().map(|e| group(&e.origin)).collect();
                groups.dedup();
                groups.len()
            }
        };
        self.scroll.scroll_to_item(next + groups);
        cx.notify();
    }

    fn list(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let width = match window.viewport_size().width < px(NARROW) {
            true => NARROW_LIST,
            false => LIST,
        };
        let focused = self.list_focus.is_focused(window);
        let content: AnyElement = match &self.entries {
            None => loading(),
            Some(Err(e)) => centered(t_with("native.skills.listFailed", &[("error", e)]), danger),
            Some(Ok(_)) => {
                let shown: Vec<SkillEntry> = self.shown(cx).into_iter().cloned().collect();
                let searching = !self.search.read(cx).value().trim().is_empty();
                let mut children = Vec::new();
                let mut index = 0;
                for (at, key) in GROUPS.iter().enumerate() {
                    let entries = shown.iter().filter(|e| group(&e.origin) == at);
                    let entries: Vec<_> = entries.collect();
                    if searching && entries.is_empty() {
                        continue;
                    }
                    children.push(
                        div()
                            .px(SPACE_LG)
                            .pt(SPACE_SM)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(t(&format!("native.skills.group.{key}")))
                            .when(entries.is_empty(), |title| {
                                title.child(
                                    div()
                                        .font_weight(FontWeight::NORMAL)
                                        .child(t("native.skills.none")),
                                )
                            })
                            .into_any_element(),
                    );
                    for entry in entries {
                        children.push(self.row(index, entry, focused, cx));
                        index += 1;
                    }
                }
                if searching && shown.is_empty() {
                    children.push(centered(t("native.skills.noMatch"), muted));
                }
                v_flex()
                    .id("liste-des-skills")
                    .debug_selector(|| "liste-des-skills".into())
                    .track_focus(&self.list_focus)
                    .on_key_down(cx.listener(Self::list_key))
                    .size_full()
                    .gap_0p5()
                    .pb(SPACE_SM)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(children)
                    .into_any_element()
            }
        };
        v_flex()
            .flex_none()
            .w(px(width))
            .h_full()
            .border_r_1()
            .border_color(border)
            .child(
                div().flex_none().p(SPACE_SM).child(
                    Input::new(&self.search)
                        .small()
                        .prefix(Icon::new(IconName::Search)),
                ),
            )
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn toolbar(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let entry = &open.entry;
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let save = entry.editable.then(|| {
            Button::new("enregistrer-le-skill")
                .debug_selector(|| "enregistrer-le-skill".into())
                .small()
                .primary()
                .label(t("common.actions.save"))
                .loading(self.saving)
                .disabled(!open.dirty || self.saving)
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
        });
        let unsaved = open
            .dirty
            .then(|| mark(IconName::CircleDot, t("native.skills.unsaved"), warning));
        let revert = (entry.origin == SkillOrigin::Ideuh && entry.revertible).then(|| {
            Button::new("revenir-a-la-version-livree")
                .debug_selector(|| "revenir-a-la-version-livree".into())
                .small()
                .outline()
                .icon(IconName::Undo2)
                .label(t("native.skills.revert.button"))
                .disabled(self.saving)
                .on_click(cx.listener(|this, _, window, cx| this.ask_revert(window, cx)))
        });
        let compare = entry.update_available.then(|| {
            Button::new("lire-la-version-livree")
                .debug_selector(|| "lire-la-version-livree".into())
                .small()
                .outline()
                .icon(IconName::Columns2)
                .label(t("native.skills.shipped.button"))
                .selected(open.shipped.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.toggle_shipped(window, cx)))
        });
        // Lecture seule (lien vers un plugin) : rien à garder dans un fichier qu'on ne peut pas écrire.
        let keep = (entry.update_available && entry.editable).then(|| {
            Button::new("garder-ma-version")
                .debug_selector(|| "garder-ma-version".into())
                .small()
                .outline()
                .icon(IconName::Check)
                .label(t("native.skills.shipped.keep"))
                .disabled(self.saving)
                .on_click(cx.listener(|this, _, window, cx| this.keep_shipped_base(window, cx)))
        });
        v_flex()
            .flex_none()
            .px(SPACE_LG)
            .py(SPACE_SM)
            .gap(SPACE_XS)
            .child(
                h_flex()
                    .gap(SPACE_SM)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .text_color(muted)
                            .child(origin_label(&entry.origin)),
                    ),
            )
            .children(
                entry
                    .path
                    .clone()
                    .map(|path| div().truncate().text_xs().text_color(muted).child(path)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(SPACE_SM)
                    .child(mode_buttons(self.mode, Self::set_mode, cx))
                    .child(div().flex_1())
                    .children(unsaved)
                    .children(compare)
                    .children(keep)
                    .children(revert)
                    .children(save),
            )
            .into_any_element()
    }

    fn banners(&self, open: &Open, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, warning, danger) = (theme.muted_foreground, theme.warning, theme.danger);
        let entry = &open.entry;
        let mut banners = Vec::new();
        let button = |id: &'static str, key: &str| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .outline()
                .label(t(key))
        };
        match open.disk {
            Some(Disk::Changed(_)) => {
                let reload = button("recharger-le-skill", "native.skills.disk.reload")
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)));
                let keep = button("garder-mon-texte", "native.skills.disk.keep")
                    .on_click(cx.listener(|this, _, _, cx| this.keep(cx)));
                banners.push(banner(
                    IconName::TriangleAlert,
                    t("native.skills.disk.changed"),
                    warning,
                    vec![reload, keep],
                ));
            }
            Some(Disk::Gone) => {
                let discard = button("abandonner-le-texte", "native.skills.disk.discard")
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)));
                banners.push(banner(
                    IconName::TriangleAlert,
                    t("native.skills.disk.gone"),
                    danger,
                    vec![discard],
                ));
            }
            None => {}
        }
        if let Some(error) = &entry.error {
            let text = t_with("native.skills.fileError", &[("error", error)]);
            banners.push(banner(IconName::TriangleAlert, text, danger, Vec::new()));
        }
        if !entry.editable {
            let text = match &entry.origin {
                SkillOrigin::Plugin { name } => {
                    t_with("native.skills.readonly.plugin", &[("name", name)])
                }
                SkillOrigin::Project => t("native.skills.readonly.project"),
                _ => t("native.skills.readonly.other"),
            };
            banners.push(banner(IconName::LockKeyhole, text, muted, Vec::new()));
        }
        if entry.duplicates_shipped {
            let text = t("native.skills.duplicate");
            banners.push(banner(IconName::Copy, text, warning, Vec::new()));
        }
        if entry.update_available {
            let text = t("native.skills.shipped.available");
            banners.push(banner(IconName::ArrowUp, text, warning, Vec::new()));
        }
        banners
    }

    /// L'en-tête du fichier, présenté au-dessus de l'aperçu.
    fn front_matter(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let value = open.text.state.read(cx).value();
        let header = header(&value);
        let field = |key: &str, value: Option<String>| {
            h_flex()
                // Sans cela, la hauteur limitée du cadre écrase la ligne au lieu de la faire défiler.
                .flex_none()
                .items_start()
                .gap(SPACE_SM)
                .child(
                    div()
                        .flex_none()
                        .w(px(90.))
                        .text_color(muted)
                        .child(t(&format!("native.skills.header.{key}"))),
                )
                .child(match value {
                    Some(value) => div().flex_1().min_w_0().child(value),
                    None => div()
                        .flex_1()
                        .text_color(warning)
                        .child(t("native.skills.header.missing")),
                })
        };
        v_flex()
            // Un identifiant par skill : le défilement de l'un n'est pas repris par le suivant.
            .id(SharedString::from(format!("en-tete-{}", open.entry.id)))
            .debug_selector(|| "en-tete-du-skill".into())
            .flex_none()
            // La hauteur suit le texte, sans prendre plus de la moitié de l'aperçu.
            .max_h(relative(0.5))
            .overflow_y_scroll()
            .m(SPACE_SM)
            .p(SPACE_SM)
            .gap(SPACE_XS)
            .rounded(theme.radius)
            .bg(theme.muted)
            .text_sm()
            .child(field("name", header.name))
            .child(field("description", header.description))
            .into_any_element()
    }

    /// Le texte du skill selon la présentation, et la version livrée à côté quand elle est lue.
    fn content(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let editor = self.editor.read(cx);
        let source = editor
            .surface(&open.text.state)
            .readonly(!open.entry.editable);
        let shipped = open
            .shipped
            .as_ref()
            .map(|side| editor.surface(&side.state).readonly(true));
        // Une frappe rend la main à la source, comme dans l'éditeur.
        let source = div()
            .size_full()
            .capture_key_down(cx.listener(|this, _, _, cx| linked::lead(this, Leader::Source, cx)))
            .child(source);
        let half = || div().flex_1().min_w_0().h_full();
        let preview = |this: &Self, cx: &mut Context<Self>| {
            v_flex()
                .size_full()
                .child(this.front_matter(open, cx))
                .child(div().flex_1().min_h_0().child(open.preview.clone()))
        };
        let mine = match self.mode {
            Mode::Source => source.into_any_element(),
            Mode::Preview => preview(self, cx).into_any_element(),
            Mode::Split => h_flex()
                .debug_selector(|| "defilement-lie".into())
                .relative()
                .size_full()
                .child(half().child(source))
                .child(
                    half()
                        .border_l_1()
                        .border_color(border)
                        .child(preview(self, cx)),
                )
                // Dessiné en dernier : les deux côtés sont alors à leur place de cette image.
                .child(linked::scroll_link(cx))
                .into_any_element(),
        };
        let Some(shipped) = shipped else {
            return mine;
        };
        let title = |key: &str| {
            div()
                .flex_none()
                .px(SPACE_LG)
                .py(SPACE_XS)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .border_b_1()
                .border_color(border)
                .child(t(key))
        };
        let column = |key: &str, content: AnyElement| {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(title(key))
                .child(div().flex_1().min_h_0().child(content))
        };
        h_flex()
            .size_full()
            .child(column("native.skills.shipped.mine", mine))
            .child(
                column("native.skills.shipped.theirs", shipped.into_any_element())
                    .debug_selector(|| "version-livree".into())
                    .border_l_1()
                    .border_color(border),
            )
            .into_any_element()
    }

    fn detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        if self.loading.is_some() {
            return loading();
        }
        if let Some(error) = &self.failed {
            return centered(
                t_with("native.skills.readFailed", &[("error", error)]),
                danger,
            );
        }
        let Some(open) = &self.open else {
            return centered(t("native.skills.choose"), muted);
        };
        v_flex()
            .size_full()
            .child(self.toolbar(open, cx))
            .children(self.banners(open, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(self.content(open, cx)),
            )
            .into_any_element()
    }
}

impl Render for SkillsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        linked::carry_line(self, window, cx);
        let notices = self.notices(cx);
        let list = self.list(window, cx);
        let detail = self.detail(cx);
        v_flex()
            .id("page-skills")
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &MarkdownSource, window, cx| {
                this.set_mode(Mode::Source, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownSplit, window, cx| {
                this.set_mode(Mode::Split, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownPreview, window, cx| {
                this.set_mode(Mode::Preview, window, cx);
            }))
            // Sort de l'éditeur, qui garde Tab pour l'indentation.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.list_focus.focus(window, cx);
            }))
            .child(notices)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(list)
                    .child(div().flex_1().min_w_0().h_full().child(detail)),
            )
    }
}

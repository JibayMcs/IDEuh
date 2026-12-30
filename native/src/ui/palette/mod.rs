//! Palette de commandes (Ctrl+Maj+P), recherche de fichier (Ctrl+P) et de symbole (Ctrl+T), plan du
//! fichier (Ctrl+F12) : une
//! liste filtrée par la saisie, au clavier ou à la souris. Une nouvelle à chaque ouverture ; ce
//! qu'on y choisit est émis, [`tools::Tools`] s'en charge.

mod icons;
mod offer;
mod project;
#[cfg(test)]
mod tests;
pub mod tools;

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    Action, App, AppContext, Context, Entity, EventEmitter, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, StyledText, Subscription, Task, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::index::{self, Symbol, SymbolHit};
use ideuh_core::platform::Slash;

use super::i18n::t;
use super::icons::IconName;
use super::symbols::{IndexIndicator, kind_icon, outline_filter};
use crate::app::commands::fuzzy::fuzzy_search;
use crate::app::commands::{self, Command, OpenFile};

/// Fichiers proposés au plus, comme la version Tauri.
const FILES: usize = 50;
const SYMBOLS: usize = 100;
/// Fichiers récents proposés sans saisie.
const RECENT_FILES: usize = 20;

/// Commande proposée, avec son titre et son raccourci au moment de l'ouverture.
pub struct Entry {
    command: &'static Command,
    category: SharedString,
    title: SharedString,
    shortcut: Option<SharedString>,
}

impl Entry {
    /// `title` : celui du moment (voir [`offer`]).
    pub fn new(command: &'static Command, title: SharedString, shortcut: Option<&String>) -> Self {
        Self {
            command,
            category: t(command.category.key()),
            title,
            shortcut: shortcut.map(|s| s.clone().into()),
        }
    }

    /// Cette commande est celle qu'un historique nomme : par son identifiant, ou à la façon de la
    /// version Tauri.
    fn is_named(&self, name: &str) -> bool {
        self.command.id == name || format!("{}: {}", self.category, self.title) == name
    }
}

pub enum Mode {
    Commands {
        entries: Vec<Entry>,
        /// Dernières commandes lancées, la plus récente en tête.
        recent: Vec<String>,
    },
    Files {
        core: Core,
        root: PathBuf,
        /// Derniers fichiers ouverts par ici, le plus récent en tête.
        recent: Vec<String>,
    },
    Symbols {
        core: Core,
        root: PathBuf,
        /// État de l'index, au pied de la liste.
        index: Entity<IndexIndicator>,
    },
    /// Plan du fichier ouvert, d'après son texte (enregistré ou non).
    Outline { path: PathBuf, text: String },
}

enum Item {
    Command(usize),
    File {
        path: String,
        positions: Vec<usize>,
    },
    Symbol(SymbolHit),
    /// Rang dans le plan du fichier.
    Outline(usize),
}

pub enum PickerEvent {
    Dismiss,
    Run {
        id: &'static str,
        action: Box<dyn Action>,
    },
    Open(OpenFile),
}

pub struct Picker {
    mode: Mode,
    input: Entity<InputState>,
    /// Tous les fichiers du projet, une fois listés.
    files: Option<Arc<Vec<String>>>,
    /// Plan du fichier, une fois analysé.
    outline: Option<Vec<Symbol>>,
    /// L'index était en cours à son dernier état connu.
    indexing: bool,
    _index: Option<Subscription>,
    items: Vec<Item>,
    selected: usize,
    scroll: ScrollHandle,
    /// Texte à la place d'une liste vide.
    hint: SharedString,
    loading: Option<Task<()>>,
    _input: Subscription,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    pub fn new(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(match mode {
            Mode::Commands { .. } => "palette.placeholder",
            Mode::Files { .. } => "palette.quickOpen.placeholder",
            Mode::Symbols { .. } => "symbols.placeholder",
            Mode::Outline { .. } => "native.symbols.outlinePlaceholder",
        });
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.refresh(cx),
            InputEvent::PressEnter { .. } => this.accept(this.selected, cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        // Indexation finie pendant que la liste est ouverte : la recherche est refaite.
        let index = match &mode {
            Mode::Symbols { index, .. } => Some(cx.observe(index, |this: &mut Self, index, cx| {
                let indexing = index.read(cx).status().is_some_and(|s| s.indexing);
                if std::mem::replace(&mut this.indexing, indexing) && !indexing {
                    this.refresh(cx);
                }
                cx.notify();
            })),
            _ => None,
        };
        let mut this = Self {
            mode,
            input,
            files: None,
            outline: None,
            indexing: false,
            _index: index,
            items: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            hint: SharedString::default(),
            loading: None,
            _input: subscription,
        };
        this.list_files(cx);
        this.parse_outline(cx);
        this.refresh(cx);
        this
    }

    fn list_files(&mut self, cx: &mut Context<Self>) {
        let Mode::Files { core, root, .. } = &self.mode else {
            return;
        };
        let (core, root) = (core.clone(), root.slash());
        let listing =
            executor::spawn(async move { ideuh_core::fs::list_files(&core, &root).await });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let listed = listing.await;
            let _ = this.update(cx, |this, cx| {
                let files = listed.ok().and_then(Result::ok).unwrap_or_default();
                this.files = Some(Arc::new(files));
                this.refresh(cx);
            });
        }));
    }

    fn parse_outline(&mut self, cx: &mut Context<Self>) {
        let Mode::Outline { path, text } = &self.mode else {
            return;
        };
        let parsing = executor::spawn(index::index_outline(path.slash(), text.clone()));
        self.loading = Some(cx.spawn(async move |this, cx| {
            let parsed = parsing.await;
            let _ = this.update(cx, |this, cx| {
                this.outline = Some(parsed.ok().and_then(Result::ok).unwrap_or_default());
                this.refresh(cx);
            });
        }));
    }

    /// Recalcule la liste d'après la saisie.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        match &self.mode {
            Mode::Commands { entries, recent } => {
                let texts: Vec<(&str, &str, &str)> = entries
                    .iter()
                    .map(|e| (e.command.id, e.category.as_ref(), e.title.as_ref()))
                    .collect();
                let named = |name: &String| entries.iter().find(|e| e.is_named(name));
                let recent: Vec<&str> = recent
                    .iter()
                    .filter_map(|name| Some(named(name)?.command.id))
                    .collect();
                let found = commands::filter(&texts, &query, &recent);
                self.items = found.into_iter().map(Item::Command).collect();
                self.hint = t("palette.empty");
            }
            Mode::Files { recent, .. } => {
                let item = |path: &str, positions| Item::File {
                    path: path.to_string(),
                    positions,
                };
                self.items = if query.is_empty() {
                    recent
                        .iter()
                        .take(RECENT_FILES)
                        .map(|path| item(path, Vec::new()))
                        .collect()
                } else {
                    let files = self.files.as_deref().map_or(&[][..], Vec::as_slice);
                    fuzzy_search(files, &query, FILES)
                        .into_iter()
                        .map(|m| item(m.path, m.positions))
                        .collect()
                };
                self.hint = t(match self.files {
                    None => "palette.quickOpen.indexing",
                    Some(_) => "palette.quickOpen.empty",
                });
            }
            Mode::Outline { .. } => {
                let found = self.outline.as_deref().map(|s| outline_filter(s, &query));
                self.items = found
                    .unwrap_or_default()
                    .into_iter()
                    .map(Item::Outline)
                    .collect();
                self.hint = t(match self.outline {
                    None => "native.symbols.parsing",
                    Some(_) => "symbols.hint.none",
                });
            }
            Mode::Symbols { core, root, .. } => {
                if query.is_empty() {
                    self.loading = None;
                    self.items.clear();
                    self.hint = t("symbols.hint.typeName");
                } else {
                    let (core, root) = (core.clone(), root.slash());
                    self.search_symbols(core, root, query, cx);
                }
            }
        }
        self.select(0, cx);
    }

    /// L'ancienne liste reste affichée jusqu'à la réponse ; une nouvelle frappe remplace la
    /// demande en cours.
    fn search_symbols(&mut self, core: Core, root: String, query: String, cx: &mut Context<Self>) {
        self.hint = t("symbols.hint.searching");
        let search = executor::spawn(async move {
            index::index_search(&core, &root, query, Some(SYMBOLS)).await
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let found = search.await;
            let _ = this.update(cx, |this, cx| {
                let (items, hint) = match found {
                    Ok(Ok(hits)) => (hits, t("symbols.hint.none")),
                    Ok(Err(e)) => (Vec::new(), e.to_string().into()),
                    Err(e) => (Vec::new(), e.to_string().into()),
                };
                this.items = items.into_iter().map(Item::Symbol).collect();
                this.hint = hint;
                this.select(0, cx);
            });
        }));
    }

    /// Ce que la liste propose.
    fn title(&self) -> SharedString {
        t(match self.mode {
            Mode::Commands { .. } => "palette.title.commands",
            Mode::Files { .. } => "palette.title.files",
            Mode::Symbols { .. } => "palette.cmd.findSymbol",
            Mode::Outline { .. } => "palette.title.outline",
        })
    }

    /// Libellés proposés, dans l'ordre.
    #[cfg(test)]
    pub fn labels(&self) -> Vec<String> {
        let label = |item: &Item| match (&self.mode, item) {
            (Mode::Commands { entries, .. }, &Item::Command(e)) => entries[e].command.id.into(),
            (_, Item::File { path, .. }) => path.clone(),
            (_, Item::Symbol(hit)) => hit.symbol.name.to_string(),
            (_, &Item::Outline(i)) => self
                .outline
                .iter()
                .flatten()
                .nth(i)
                .map_or_else(String::new, |symbol| symbol.name.to_string()),
            _ => String::new(),
        };
        self.items.iter().map(label).collect()
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.scroll_to_item(index);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.items.len() as isize;
        if count > 0 {
            let next = (self.selected as isize + delta).rem_euclid(count);
            self.select(next as usize, cx);
        }
    }

    fn accept(&mut self, index: usize, cx: &mut Context<Self>) {
        let event = match (&self.mode, self.items.get(index)) {
            (Mode::Commands { entries, .. }, Some(&Item::Command(entry))) => {
                let command = entries[entry].command;
                PickerEvent::Run {
                    id: command.id,
                    action: command.action(),
                }
            }
            (Mode::Files { root, .. }, Some(Item::File { path, .. })) => {
                PickerEvent::Open(OpenFile {
                    path: root.join(path),
                    position: None,
                })
            }
            (_, Some(Item::Symbol(hit))) => PickerEvent::Open(OpenFile {
                path: PathBuf::from(&hit.path),
                position: Some((hit.symbol.line, hit.symbol.col)),
            }),
            (Mode::Outline { path, .. }, Some(&Item::Outline(i))) => {
                let Some(symbol) = self.outline.as_ref().and_then(|s| s.get(i)) else {
                    return;
                };
                PickerEvent::Open(OpenFile {
                    path: path.clone(),
                    position: Some((symbol.line, symbol.col)),
                })
            }
            _ => return,
        };
        cx.emit(event);
    }

    fn row(&self, item: &Item, cx: &App) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        let row = h_flex()
            .flex_none()
            .w_full()
            .gap_2()
            .px_3()
            .py_1()
            .overflow_hidden();
        match (&self.mode, item) {
            (Mode::Commands { entries, .. }, &Item::Command(entry)) => {
                let entry = &entries[entry];
                row.child(Icon::new(icons::of(entry.command)).text_color(muted))
                    .child(div().text_color(muted).child(entry.category.clone()))
                    .child(div().flex_1().child(entry.title.clone()))
                    .children(entry.shortcut.clone().map(|keys| {
                        div()
                            .px_1()
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_xs()
                            .text_color(muted)
                            .child(keys)
                    }))
            }
            (_, Item::File { path, positions }) => {
                let name_start = path.rfind('/').map_or(0, |i| i + 1);
                let directory = &path[..name_start.saturating_sub(1)];
                row.child(Icon::new(IconName::File).text_color(muted))
                    .child(highlighted(path, name_start..path.len(), positions))
                    .child(div().text_color(muted).child(highlighted(
                        path,
                        0..directory.len(),
                        positions,
                    )))
            }
            (Mode::Outline { .. }, &Item::Outline(i)) => {
                let symbols = self.outline.as_deref().unwrap_or_default();
                let Some(symbol) = symbols.get(i) else {
                    return row;
                };
                // Les membres sont décalés sous leur conteneur.
                row.when(symbol.container.is_some(), |row| row.pl_8())
                    .child(Icon::new(kind_icon(symbol.kind)).text_color(muted))
                    .child(div().flex_1().child(symbol.name.to_string()))
                    .child(div().text_color(muted).child(symbol.line.to_string()))
            }
            (Mode::Symbols { root, .. }, Item::Symbol(hit)) => {
                let path = hit.path.strip_prefix(&root.slash()).unwrap_or(&hit.path);
                let place = format!("{}:{}", path.trim_start_matches('/'), hit.symbol.line);
                row.child(Icon::new(kind_icon(hit.symbol.kind)).text_color(muted))
                    .child(div().child(hit.symbol.name.to_string()))
                    .children(
                        hit.symbol
                            .container
                            .as_ref()
                            .map(|c| div().text_color(muted).child(c.to_string())),
                    )
                    .child(div().flex_1().text_color(muted).child(place))
            }
            _ => row,
        }
    }
}

/// La partie `range` d'un chemin, les caractères trouvés en gras.
fn highlighted(path: &str, range: Range<usize>, positions: &[usize]) -> StyledText {
    let text = path[range.clone()].to_string();
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for &at in positions.iter().filter(|&at| range.contains(at)) {
        let start = at - range.start;
        let end = start + text[start..].chars().next().map_or(0, char::len_utf8);
        match runs.last_mut() {
            Some((last, _)) if last.end == start => last.end = end,
            _ => runs.push((start..end, bold)),
        }
    }
    StyledText::new(text).with_highlights(runs)
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (selection, muted) = (theme.accent, theme.muted_foreground);
        let recents = matches!(self.mode, Mode::Files { .. })
            && self.input.read(cx).value().trim().is_empty()
            && !self.items.is_empty();
        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                self.row(item, cx)
                    .id(("choix", index))
                    .cursor_pointer()
                    .hover(|row| row.bg(selection.opacity(0.5)))
                    .map_selected(index == self.selected, selection)
                    .on_click(cx.listener(move |this, _, _, cx| this.accept(index, cx)))
            })
            .collect();
        let empty = rows.is_empty();
        let footer = match &self.mode {
            Mode::Symbols { index, .. } => Some(index.read(cx).text()),
            _ => None,
        };
        v_flex()
            .w(px(640.))
            .max_w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_lg()
            // Un clic dans la liste ne la referme pas.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Avant le champ de saisie, qui ne ferait rien d'utile de ces touches.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.step(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.step(1, cx);
            }))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(PickerEvent::Dismiss);
            }))
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().font_semibold().child(self.title()))
                    .child(
                        Button::new("fermer-palette")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(t("common.actions.close"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismiss))),
                    ),
            )
            .child(div().p_2().child(Input::new(&self.input)))
            .children(recents.then(|| {
                div()
                    .px_3()
                    .text_xs()
                    .text_color(muted)
                    .child(t("palette.quickOpen.recent"))
            }))
            .children(empty.then(|| {
                div()
                    .px_3()
                    .pb_2()
                    .text_color(muted)
                    .child(self.hint.clone())
            }))
            .child(
                v_flex()
                    .id("choix")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
            .children(footer.filter(|text| !text.is_empty()).map(|text| {
                div()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(muted)
                    .child(text)
            }))
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(muted)
                    .child(key_hint("palette.footer.enter", "palette.footer.open"))
                    .child(key_hint("palette.footer.escape", "palette.footer.close")),
            )
    }
}

/// Une touche et ce qu'elle fait, au pied de la liste.
fn key_hint(key: &str, label: &str) -> impl IntoElement + use<> {
    h_flex()
        .gap_2()
        .child(Kbd::label(t(key)).outline())
        .child(t(label))
}

/// Fond de la ligne choisie.
trait Selected: Styled + Sized {
    fn map_selected(self, selected: bool, color: gpui::Hsla) -> Self {
        if selected { self.bg(color) } else { self }
    }
}

impl<T: Styled> Selected for T {}

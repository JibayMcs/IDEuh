//! Commandes slash proposées à la saisie, comme la version Tauri : celles de l'utilisateur, du
//! projet et des plugins, puis les intégrées, filtrées au clavier. Le choix est tapé dans la
//! session, sans le valider.

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    div,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use ideuh_core::claude_cli::{self, CustomCommand};
use ideuh_core::core::{Core, executor};
use ideuh_core::slash;

use crate::ui::i18n::{lang, t, t_with};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Entry {
    /// Nom sans la barre oblique.
    pub name: String,
    pub args: String,
    pub description: SharedString,
    pub section: SharedString,
}

impl Entry {
    /// Ce qui est tapé dans la session : l'espace attend les arguments.
    pub fn text(&self) -> String {
        let space = if self.args.is_empty() { "" } else { " " };
        format!("/{}{space}", self.name)
    }
}

pub(super) enum SlashEvent {
    Chosen(String),
    Dismiss,
}

pub(super) struct SlashSheet {
    input: Entity<InputState>,
    builtin: Vec<Entry>,
    custom: Vec<Entry>,
    /// Commandes affichées, dans l'ordre.
    shown: Vec<Entry>,
    selected: usize,
    scroll: ScrollHandle,
    /// Titre de la conversation qui recevra la commande ; `None` : consultation seule.
    target: Option<SharedString>,
    _input: Subscription,
}

impl EventEmitter<SlashEvent> for SlashSheet {}

impl SlashSheet {
    /// Une nouvelle à chaque ouverture : un skill ajouté entre-temps apparaît.
    pub fn new(
        core: Core,
        root: String,
        target: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("slash.ui.filter")));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.refresh(cx),
            InputEvent::PressEnter { .. } => this.accept(this.selected, cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let reading =
            executor::spawn(async move { claude_cli::project_commands(&core, &root).await });
        cx.spawn(async move |this, cx| {
            let found = reading.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.custom = found.into_iter().map(custom).collect();
                this.refresh(cx);
            });
        })
        .detach();
        let mut this = Self {
            input,
            builtin: builtin(),
            custom: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            target,
            _input: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value();
        self.shown = filter(&self.custom, &self.builtin, &query);
        self.select(0, cx);
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.scroll_to_item(index);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.shown.len() as isize;
        if count > 0 {
            let next = (self.selected as isize + delta).rem_euclid(count);
            self.select(next as usize, cx);
        }
    }

    fn accept(&mut self, index: usize, cx: &mut Context<Self>) {
        if let (Some(entry), Some(_)) = (self.shown.get(index), &self.target) {
            cx.emit(SlashEvent::Chosen(entry.text()));
        }
    }

    #[cfg(all(test, unix))]
    pub fn names(&self) -> Vec<&str> {
        self.shown.iter().map(|e| e.name.as_str()).collect()
    }
}

/// Commandes intégrées, dans la langue courante.
fn builtin() -> Vec<Entry> {
    let lang = lang();
    let groups = slash::catalog().groups.iter();
    groups
        .flat_map(|group| {
            let section = t(&format!("slash.categories.{}", group.category));
            group.commands.iter().map(move |command| Entry {
                name: command.name.clone(),
                args: slash::localize_args(&command.args, lang),
                description: t(&format!("slash.commands.{}", command.name)),
                section: section.clone(),
            })
        })
        .collect()
}

fn custom(command: CustomCommand) -> Entry {
    let source = match command.source.as_str() {
        "utilisateur" => t("slash.sources.user"),
        "projet" => t("slash.sources.project"),
        other => match other.strip_prefix("plugin ") {
            Some(name) => t_with("slash.sources.plugin", &[("name", name)]),
            None => other.to_string().into(),
        },
    };
    Entry {
        name: command.name,
        args: command.argument_hint.unwrap_or_default(),
        description: command.description.into(),
        section: format!("{} : {source}", t("slash.ui.mine")).into(),
    }
}

/// Minuscules sans accents, pour chercher « resume » dans « Résume ».
fn fold(text: &str) -> String {
    let plain = |c| match c {
        'à' | 'â' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'î' | 'ï' => 'i',
        'ô' | 'ö' => 'o',
        'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        other => other,
    };
    text.to_lowercase().chars().map(plain).collect()
}

/// Les siennes d'abord ; dans chaque groupe, les noms qui commencent par la saisie avant ceux
/// trouvés ailleurs.
fn filter(custom: &[Entry], builtin: &[Entry], query: &str) -> Vec<Entry> {
    let query = fold(query.trim().trim_start_matches('/'));
    let matches = |entry: &&Entry| {
        fold(&entry.name).contains(&query) || fold(&entry.description).contains(&query)
    };
    let late = |entry: &Entry| !fold(&entry.name).starts_with(&query);
    let mut shown: Vec<Entry> = custom.iter().filter(matches).cloned().collect();
    shown.sort_by_key(late);
    // Les intégrées restent groupées par catégorie.
    for group in builtin.chunk_by(|a, b| a.section == b.section) {
        let mut found: Vec<Entry> = group.iter().filter(matches).cloned().collect();
        found.sort_by_key(late);
        shown.append(&mut found);
    }
    shown
}

impl Render for SlashSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (selection, muted) = (theme.accent, theme.muted_foreground);
        let target = match &self.target {
            Some(title) => t_with("slash.ui.target", &[("title", title)]),
            None => t("slash.ui.noTarget"),
        };
        // Les titres de section s'intercalent : la sélection défile d'après la position réelle.
        let mut rows = Vec::new();
        let mut section = None;
        for (index, entry) in self.shown.iter().enumerate() {
            let title = (section != Some(&entry.section)).then(|| entry.section.clone());
            section = Some(&entry.section);
            let row = v_flex()
                .id(("commande", index))
                .px_2()
                .py_1()
                .cursor_pointer()
                .when(index == self.selected, |row| row.bg(selection))
                .hover(|row| row.bg(selection.opacity(0.5)))
                .on_click(cx.listener(move |this, _, _, cx| this.accept(index, cx)))
                .child(
                    h_flex().gap_2().child(format!("/{}", entry.name)).child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(muted)
                            .child(entry.args.clone()),
                    ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(entry.description.clone()),
                );
            rows.push(
                v_flex()
                    .children(
                        title.map(|title| {
                            div().px_2().pt_2().text_xs().text_color(muted).child(title)
                        }),
                    )
                    .child(row),
            );
        }
        let empty = rows.is_empty();
        let catalog = slash::catalog();
        let source = [
            ("version", catalog.version.as_str()),
            ("url", catalog.url.as_str()),
        ];
        v_flex()
            .size_full()
            .min_h_0()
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
                cx.emit(SlashEvent::Dismiss);
            }))
            .child(div().px_2().child(Input::new(&self.input)))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .child(target),
            )
            .child(
                v_flex()
                    .id("commandes-slash")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .when(empty, |list| {
                        list.child(div().px_2().text_color(muted).child(t("slash.ui.empty")))
                    }),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .child(t_with("slash.ui.footer", &source)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, args: &str, description: &str, section: &str) -> Entry {
        Entry {
            name: name.into(),
            args: args.into(),
            description: description.to_string().into(),
            section: section.to_string().into(),
        }
    }

    #[test]
    fn filters_and_orders_the_commands() {
        let custom = [entry("deploy", "", "Déploie", "Vos commandes")];
        let builtin = [
            entry("add-dir", "<chemin>", "Résume un dossier", "A"),
            entry("resume", "[session]", "Reprendre", "A"),
        ];
        let names = |query| {
            let shown = filter(&custom, &builtin, query);
            shown.into_iter().map(|e| e.name).collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["deploy", "add-dir", "resume"]);
        // Sans accents ; le nom passe avant la description.
        assert_eq!(names("/resume"), ["resume", "add-dir"]);
        assert_eq!(names("deploie"), ["deploy"]);
        assert_eq!(builtin[1].text(), "/resume ");
        assert_eq!(custom[0].text(), "/deploy");
    }

    #[test]
    fn every_builtin_command_is_listed() {
        assert_eq!(
            builtin().len(),
            slash::catalog()
                .groups
                .iter()
                .map(|g| g.commands.len())
                .sum::<usize>()
        );
    }
}

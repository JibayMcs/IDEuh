//! Panneau des conversations d'un projet : la liste (état, jauge de contexte, poids), nouvelle
//! conversation, reprise dans le volet terminal, renommage, suppression, passation, commandes
//! slash, fichiers modifiés, aperçu au survol, relance et mentions de fichiers.
//!
//! Tout vient du cœur (`ideuh_core::conversations`, à travers le trait `Assistant`) : aucun
//! assistant n'est distingué ici. Une session s'ouvre par [`crate::app::terminals`].

mod actions;
mod files;
pub mod mention;
mod panel;
mod preview;
mod relaunch;
mod row;
mod session;
mod slash;
#[cfg(test)]
mod tests;
mod usage;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, WeakEntity, Window, div, px, size,
};
use gpui_component::button::{Button, ButtonVariants, DropdownButton};
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, VirtualListScrollHandle, h_flex, v_flex,
    v_virtual_list,
};
use ideuh_core::assistants::{self, AssistantId};
use ideuh_core::conversations::{self, Conversation, SessionStatus};
use ideuh_core::core::{CoreEvent, ProjectEvent, executor};
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::handoff::{self, Activity};
use ideuh_core::hooks::HookEvent;

use self::files::{FILE_HEIGHT, Files, Line};
use self::mention::Mention;
use self::preview::Preview;
use self::relaunch::Launched;
use self::row::ROW_HEIGHT;
use self::slash::SlashSheet;
use self::usage::Meters;
use super::commands::Shortcuts;
use super::git::changes::ChangesView;
use super::handoff::HandoffBoard;
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::terminal::SessionPrepared;
use crate::app::terminals::SessionShown;
use crate::app::{self, Workspace};

/// Le projet a au moins une conversation à montrer ; émis une fois.
pub struct Found;

pub struct ConversationsView {
    workspace: Entity<Workspace>,
    list: Vec<Conversation>,
    /// La liste a été lue au moins une fois.
    loaded: bool,
    /// [`Found`] a été émis.
    found: bool,
    /// Dernière lecture en échec.
    error: Option<SharedString>,
    /// Lecture en cours ; `true` : à relancer à son arrivée.
    reading: Option<bool>,
    /// Sessions ouvertes dans un terminal d'IDEuh, tous projets confondus.
    open: HashMap<String, Option<Activity>>,
    /// État des sessions ouvertes, d'après leurs hooks.
    statuses: HashMap<String, SessionStatus>,
    /// Depuis quand chaque session est vue ouverte.
    opened_at: HashMap<String, Instant>,
    /// Conversations en cours d'ouverture ou de suppression.
    busy: HashSet<String>,
    /// Parmi elles, celles dont le cœur prépare la commande : l'ancien terminal d'une relance est
    /// encore ouvert.
    preparing: HashSet<String>,
    /// Comment les sessions ouvertes d'ici ont été lancées.
    launches: HashMap<String, Launched>,
    /// Mentions à taper dans les sessions qui s'ouvrent.
    pending: HashMap<String, String>,
    /// Mentions destinées à la conversation en cours de création.
    creating: Option<String>,
    /// Sélection multiple, quand elle est active.
    selection: Option<HashSet<String>>,
    renaming: Option<String>,
    /// Dernière session ouverte ou montrée, d'ici ou du volet terminal.
    active: Option<String>,
    /// Titres des sessions montrées par le volet terminal, dont celles des tâches.
    titles: HashMap<String, SharedString>,
    /// Conversations dont les fichiers modifiés sont dépliés.
    expanded: HashSet<String>,
    files: HashMap<String, Files>,
    /// Le panneau des modifications filtre sur les fichiers d'une conversation.
    followed: bool,
    changes: Option<WeakEntity<ChangesView>>,
    preview: Entity<Preview>,
    handoffs: HandoffBoard,
    /// Liste des commandes slash, quand elle est ouverte à la place des conversations.
    slash: Option<(Entity<SlashSheet>, Subscription)>,
    input: Entity<InputState>,
    meters: Entity<Meters>,
    focus: FocusHandle,
    scroll: VirtualListScrollHandle,
    _subscriptions: [Subscription; 7],
}

impl ConversationsView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let state = app::state(cx);
        let subscriptions = [
            cx.observe(&workspace, |this, _, cx| {
                if !this.loaded && this.reading.is_none() {
                    this.reload(cx);
                }
            }),
            // Seulement les événements de ce projet : la portée est déjà respectée.
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &CoreEvent, window, cx| {
                    let CoreEvent::Project { event, .. } = event else {
                        return;
                    };
                    match event {
                        ProjectEvent::ConversationsChanged => this.reload(cx),
                        // Aussi annoncé quand un terminal s'ouvre ou se ferme.
                        ProjectEvent::HandoffChanged(status) => {
                            this.handoffs.update(status.clone());
                            this.refresh_open(cx);
                        }
                        // La passation est écrite : la nouvelle conversation s'ouvre, le cœur lui
                        // envoie ensuite la commande de reprise.
                        ProjectEvent::HandoffResume { session_id } => {
                            this.open(session_id.clone(), window, cx)
                        }
                        ProjectEvent::HandoffFailed(failure) => {
                            this.handoff_failed(failure, window, cx)
                        }
                        _ => {}
                    }
                },
            ),
            // Les hooks ne disent pas de quel projet ils viennent.
            cx.subscribe(&state, |this, _, event: &CoreEvent, cx| match event {
                CoreEvent::ClaudeHook(hook) => this.hooked(hook, cx),
                // Assistants déclarés, langue, fenêtre de contexte.
                CoreEvent::SettingsChanged(_) => this.reload(cx),
                _ => {}
            }),
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_rename(window, cx);
                }
            }),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, mention: &Mention, window, cx| this.mention(mention, window, cx),
            ),
            cx.subscribe(&workspace, |this, _, event: &SessionPrepared, cx| {
                this.prepared(event, cx)
            }),
            cx.subscribe(&workspace, |this, _, shown: &SessionShown, cx| {
                this.active = Some(shown.session.clone());
                this.titles
                    .insert(shown.session.clone(), shown.title.clone());
                this.refresh_files(cx);
                cx.notify();
            }),
        ];
        let preview = Preview::new(workspace.clone(), cx);
        let meters = Meters::shared(cx);
        let mut this = Self {
            workspace,
            list: Vec::new(),
            loaded: false,
            found: false,
            error: None,
            reading: None,
            open: HashMap::new(),
            statuses: HashMap::new(),
            opened_at: HashMap::new(),
            busy: HashSet::new(),
            preparing: HashSet::new(),
            launches: HashMap::new(),
            pending: HashMap::new(),
            creating: None,
            selection: None,
            renaming: None,
            active: None,
            titles: HashMap::new(),
            expanded: HashSet::new(),
            files: HashMap::new(),
            followed: false,
            changes: None,
            preview,
            handoffs: HandoffBoard::default(),
            slash: None,
            input,
            meters,
            focus: cx.focus_handle(),
            scroll: VirtualListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    /// Relit la liste. Une seule lecture à la fois : elle parcourt les transcripts, et la
    /// surveillance parle à chaque message d'une session.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.reading {
            *again = true;
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.reading = Some(false);
        let reading =
            executor::spawn(async move { conversations::conversations(&core, &root).await });
        cx.spawn(async move |this, cx| {
            let result = match reading.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                let again = this.reading.take() == Some(true);
                this.loaded = true;
                match result {
                    Ok(list) => {
                        this.list = list;
                        this.error = None;
                        this.refresh_files(cx);
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                this.refresh_open(cx);
                if again {
                    this.reload(cx);
                }
            });
        })
        .detach();
    }

    /// Relit au cœur les sessions ouvertes.
    fn refresh_open(&mut self, cx: &mut Context<Self>) {
        self.open = handoff::open_sessions(self.workspace.read(cx).core());
        let open = &self.open;
        self.statuses.retain(|id, _| open.contains_key(id));
        // Terminal ouvert : la ligne n'est plus occupée.
        let preparing = &self.preparing;
        self.busy
            .retain(|id| !open.contains_key(id) || preparing.contains(id));
        let busy = &self.busy;
        self.launches
            .retain(|id, _| open.contains_key(id) || busy.contains(id));
        // La session montrée n'a pas forcément encore son terminal.
        let active = self.active.as_deref();
        self.titles
            .retain(|id, _| open.contains_key(id) || active == Some(id.as_str()));
        let now = cx.background_executor().now();
        self.opened_at.retain(|id, _| open.contains_key(id));
        for id in open.keys() {
            self.opened_at.entry(id.clone()).or_insert(now);
        }
        self.pending
            .retain(|id, _| open.contains_key(id) || busy.contains(id));
        if let Some(selection) = &mut self.selection {
            let list = &self.list;
            selection.retain(|id| !open.contains_key(id) && list.iter().any(|c| c.id == *id));
        }
        self.settle(cx);
        if !self.found && !self.visible().is_empty() {
            self.found = true;
            cx.emit(Found);
        }
        cx.notify();
    }

    fn hooked(&mut self, hook: &HookEvent, cx: &mut Context<Self>) {
        // Les agents des graphes passent aussi par ces hooks, sans terminal.
        if !handoff::open_sessions(self.workspace.read(cx).core()).contains_key(&hook.session_id) {
            return;
        }
        let previous = self.statuses.remove(&hook.session_id);
        if let Some(status) = SessionStatus::after(previous, hook) {
            self.statuses.insert(hook.session_id.clone(), status);
        }
        self.refresh_open(cx);
    }

    /// Conversations affichées : celles jamais utilisées sont masquées, sauf ouvertes.
    fn visible(&self) -> Vec<&Conversation> {
        let shown = |c: &&Conversation| {
            !c.empty || self.open.contains_key(&c.id) || self.busy.contains(&c.id)
        };
        self.list.iter().filter(shown).collect()
    }

    /// Une conversation de ce projet est ouverte (ou s'ouvre).
    fn has_session(&self) -> bool {
        let live = |c: &Conversation| self.open.contains_key(&c.id) || self.busy.contains(&c.id);
        self.list.iter().any(live)
    }

    /// Ce que ses sessions ouvertes signalent : une réponse attendue, sinon du travail en cours.
    pub fn activity(&self) -> GraphTabState {
        let open = self
            .list
            .iter()
            .filter_map(|c| self.open.get(&c.id)?.as_ref());
        open.fold(GraphTabState::None, |found, activity| match activity {
            Activity::Waiting => GraphTabState::Decision,
            Activity::Working if found == GraphTabState::None => GraphTabState::Running,
            _ => found,
        })
    }

    fn toggle_selected(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.open.contains_key(id) || self.busy.contains(id) {
            return;
        }
        let selection = self.selection.get_or_insert_default();
        if !selection.remove(id) {
            selection.insert(id.to_string());
        }
        cx.notify();
    }

    /// Identifiants sélectionnés, dans l'ordre de la liste.
    fn selected(&self) -> Vec<String> {
        let selected =
            |c: &&Conversation| self.selection.as_ref().is_some_and(|s| s.contains(&c.id));
        self.list
            .iter()
            .filter(selected)
            .map(|c| c.id.clone())
            .collect()
    }

    // -----------------------------------------------------------------------
    // Dessin
    // -----------------------------------------------------------------------

    fn toolbar(
        &self,
        engines: &[(AssistantId, String)],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let core = self.workspace.read(cx).core();
        let favorite = core.settings.get().assistants.conversations;
        let favorite = favorite.assistant().conversation_engine().assistant();
        let hint = t_with(
            "native.conversations.new_default",
            &[("name", favorite.name())],
        );
        let hint = Shortcuts::now(cx).hint(hint, "claude.new");
        let view = cx.weak_entity();
        let choices: Vec<_> = engines.to_vec();
        let selected = self.selected();
        let count = selected.len().to_string();
        let selecting = self.selection.is_some();
        let (handoff, slash) = self.session_buttons(cx);
        h_flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                DropdownButton::new("nouvelle-conversation")
                    .small()
                    .button(
                        Button::new("creer-conversation")
                            .icon(IconName::Plus)
                            .label(t("claude.newConversation"))
                            .tooltip(hint)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create(None, window, cx)),
                            ),
                    )
                    .menu_accessibility_label(t("native.conversations.new_other"))
                    .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                        let menu = menu.label(t("native.conversations.new_other"));
                        choices.iter().fold(menu, |menu, (id, name)| {
                            let (view, id) = (view.clone(), *id);
                            let item =
                                PopupMenuItem::new(name.clone()).checked(id == favorite.id());
                            menu.item(item.on_click(move |_, window, cx| {
                                let _ =
                                    view.update(cx, |this, cx| this.create(Some(id), window, cx));
                            }))
                        })
                    }),
            )
            .child(div().flex_1())
            .child(handoff)
            .child(slash)
            .when(selecting, |bar| {
                bar.child(
                    Button::new("supprimer-selection")
                        .small()
                        .danger()
                        .icon(IconName::Trash)
                        .label(t_with(
                            "native.conversations.delete_selected",
                            &[("count", &count)],
                        ))
                        .disabled(selected.is_empty())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_delete(selected.clone(), window, cx)
                        })),
                )
            })
            .child(
                Button::new("selectionner")
                    .small()
                    .ghost()
                    .icon(IconName::ListChecks)
                    .selected(selecting)
                    .tooltip(t("native.conversations.select"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selection = match this.selection {
                            Some(_) => None,
                            None => Some(HashSet::new()),
                        };
                        cx.notify();
                    })),
            )
    }

    /// Aucune session ouverte : la dernière conversation à reprendre. En commencer une se demande
    /// au même endroit que toujours, dans la barre juste au-dessus.
    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let latest = self
            .visible()
            .first()
            .map(|c| (c.id.clone(), c.title.clone()));
        v_flex()
            .items_center()
            .gap_2()
            .p_3()
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("native.conversations.no_session")),
            )
            .children(latest.map(|(id, title)| {
                Button::new("reprendre-derniere")
                    .small()
                    .max_w_full()
                    .label(t_with("claude.empty.resume", &[("title", &title)]))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.open(id.clone(), window, cx)),
                    )
            }))
    }
}

impl Render for ConversationsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let registry = &self.workspace.read(cx).core().assistants;
        let engines = assistants::for_conversations(registry);
        let ready = self.project(cx).is_some();
        let lines = self.lines().into_iter().map(|line| match line {
            Line::Conversation(_) => size(px(0.), px(ROW_HEIGHT)),
            Line::File(..) | Line::Note(_) => size(px(0.), px(FILE_HEIGHT)),
        });
        let lines = Rc::new(lines.collect::<Vec<_>>());
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let list = v_virtual_list(cx.entity(), "conversations", lines, |this, range, _, cx| {
            let (visible, lines) = (this.visible(), this.lines());
            let shown = lines.get(range).unwrap_or_default().iter();
            shown
                .map(|line| match line {
                    Line::Conversation(index) => this.row(visible[*index], cx),
                    Line::File(id, index) => this.file_line(id, *index, cx),
                    Line::Note(id) => this.note_line(id, cx),
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full();
        v_flex()
            .id("panneau-conversations")
            .track_focus(&self.focus)
            // Échap dans la saisie d'un titre, que le champ laisse remonter.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.renaming = None;
                this.focus.focus(window, cx);
                cx.notify();
            }))
            .size_full()
            .text_sm()
            .when(ready, |panel| {
                panel
                    .child(self.toolbar(&engines, cx))
                    .when(self.loaded && !self.has_session(), |panel| {
                        panel.child(self.welcome(cx))
                    })
            })
            .children(self.outdated_banner(cx))
            .children(self.handoff_banners(cx))
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .map(|panel| match &self.slash {
                Some((sheet, _)) => panel.child(div().flex_1().min_h_0().child(sheet.clone())),
                None => panel.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(list)
                        .child(Scrollbar::vertical(&self.scroll))
                        .when(!self.loaded, |body| {
                            body.child(
                                h_flex()
                                    .absolute()
                                    .top_0()
                                    .gap_2()
                                    .p_2()
                                    .text_color(muted)
                                    .child(Spinner::new().small())
                                    .child(t("native.conversations.loading")),
                            )
                        }),
                ),
            })
            .child(
                div()
                    .border_t_1()
                    .border_color(border)
                    .child(self.meters.clone()),
            )
    }
}

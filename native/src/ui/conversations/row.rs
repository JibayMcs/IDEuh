//! Une ligne de la liste : état, titre, assistant, date, branche, jauge de contexte et poids.

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, StyleRefinement, Styled, WeakEntity, Window, div, px,
    relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::hover_card::HoverCard;
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, Size, h_flex, v_flex};
use ideuh_core::context::{ContextLevel, ContextUsage, short_tokens};
use ideuh_core::conversations::Conversation;
use ideuh_core::handoff::Activity;
use ideuh_core::i18n::dates::relative_time;

use super::ConversationsView;
use crate::ui::i18n::{byte_size, lang, t, t_with};
use crate::ui::icons::IconName;
use crate::ui::motion;
use crate::ui::terminal::tabs::bypass_icon;

/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation.
pub(super) const ROW_HEIGHT: f32 = 48.;

/// État affiché d'une conversation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum State {
    Closed,
    /// Lancée, son assistant n'a encore rien annoncé (ou elle s'ouvre, ou s'en va).
    Starting,
    Ready,
    Working,
    Waiting,
    Done,
}

impl ConversationsView {
    pub(super) fn state_of(&self, id: &str) -> State {
        if self.busy.contains(id) {
            return State::Starting;
        }
        let Some(known) = self.open.get(id) else {
            return State::Closed;
        };
        let status = self.statuses.get(id);
        match (status.map(|s| s.activity).or(*known), status) {
            (None, _) => State::Starting,
            (Some(Activity::Working), _) => State::Working,
            (Some(Activity::Waiting), _) => State::Waiting,
            (Some(Activity::Idle), Some(status)) if status.done => State::Done,
            (Some(Activity::Idle), _) => State::Ready,
        }
    }

    /// Pastille d'état, avec son explication.
    fn state_icon(&self, conversation: &Conversation, cx: &Context<Self>) -> impl IntoElement {
        let id = &conversation.id;
        let assistant = conversation.engine.assistant();
        let name = [("name", assistant.name())];
        let theme = cx.theme();
        let icon = |icon: IconName, color| {
            Icon::new(icon)
                .xsmall()
                .text_color(color)
                .into_any_element()
        };
        let spinner =
            |color| motion::icon(IconName::LoaderCircle, color, Size::XSmall).into_any_element();
        let muted = theme.muted_foreground;
        let (icon, text) = match self.state_of(id) {
            State::Closed => (
                icon(IconName::Circle, muted),
                t("native.conversations.activity.closed"),
            ),
            State::Starting => (spinner(muted), t("native.conversations.activity.starting")),
            State::Ready => (
                icon(IconName::CircleDot, theme.primary),
                t_with("native.conversations.activity.ready", &name),
            ),
            State::Working => (
                spinner(theme.primary),
                t_with("native.conversations.activity.working", &name),
            ),
            State::Waiting => {
                let asked = self.statuses.get(id).and_then(|s| s.message.clone());
                let waiting = t_with("native.conversations.activity.waiting", &name);
                (
                    icon(IconName::CircleQuestionMark, theme.warning),
                    asked.map_or(waiting, SharedString::from),
                )
            }
            State::Done => (
                icon(IconName::CircleCheck, theme.success),
                t_with("native.conversations.activity.done", &name),
            ),
        };
        div()
            .id(SharedString::from(format!("etat-{id}")))
            .w_4()
            .flex_none()
            .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            .child(icon)
    }

    pub(super) fn row(&self, conversation: &Conversation, cx: &Context<Self>) -> AnyElement {
        let id = conversation.id.clone();
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let open = self.open.contains_key(&id);
        let locked = open || self.busy.contains(&id);
        let selected = self.selection.as_ref().map(|s| s.contains(&id));
        let element_id = |name: &str| SharedString::from(format!("{name}-{id}"));

        let title = if self.renaming.as_ref() == Some(&id) {
            Input::new(&self.input).xsmall().into_any_element()
        } else {
            let title = conversation.title.clone();
            // L'aperçu au survol donne déjà le titre entier.
            let mut hint = match conversation.has_transcript {
                true => Vec::new(),
                false => vec![title.clone()],
            };
            if !conversation.tracked {
                hint.push(t("claude.conversations.external").into());
            }
            let hint = SharedString::from(hint.join("\n"));
            div()
                .id(element_id("titre"))
                .truncate()
                .when(!hint.is_empty(), |line| {
                    line.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                })
                .child(title)
                .into_any_element()
        };
        let meta = h_flex()
            .gap_2()
            .text_xs()
            .text_color(muted)
            .overflow_hidden()
            .whitespace_nowrap()
            .children(
                self.is_bypass(&id)
                    .then(|| bypass_icon(element_id("bypass").into(), cx)),
            )
            .child(conversation.engine.assistant().name().to_string())
            .child(relative_time(conversation.last_activity, lang()))
            .children(
                conversation
                    .context
                    .as_ref()
                    .map(|usage| gauge(element_id("jauge"), usage, cx)),
            )
            .when(conversation.disk_bytes > 0, |meta| {
                meta.child(
                    div()
                        .id(element_id("poids"))
                        .tooltip(|window, cx| {
                            Tooltip::new(t("claude.conversations.weight")).build(window, cx)
                        })
                        .child(byte_size(conversation.disk_bytes)),
                )
            })
            .children(
                conversation
                    .branch
                    .clone()
                    .map(|branch| div().min_w_0().truncate().child(branch)),
            );

        let check = selected.map(|checked| {
            let id = id.clone();
            Checkbox::new(element_id("choix"))
                .checked(checked)
                .disabled(locked)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_selected(&id, cx);
                }))
        });
        let trash = {
            let id = id.clone();
            Button::new(element_id("supprimer"))
                .ghost()
                .xsmall()
                .icon(IconName::Trash)
                .disabled(locked)
                .tooltip(t(if locked {
                    "native.conversations.delete_open"
                } else {
                    "native.conversations.delete"
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.confirm_delete(vec![id.clone()], window, cx);
                }))
        };
        let (clicked, menu_id) = (id.clone(), id.clone());
        let blocked = self.handoff_blocked(&id);
        let view = cx.weak_entity();
        let row = h_flex()
            .id(element_id("conversation"))
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_2()
            .px_2()
            .cursor_pointer()
            .when(selected == Some(true), |row| row.bg(theme.list_active))
            .hover(move |row| row.bg(hover))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if this.renaming.as_ref() == Some(&clicked) {
                        return;
                    }
                    // Ctrl (Cmd sous macOS) commence une sélection.
                    if this.selection.is_some() || event.modifiers().secondary(cx) {
                        this.toggle_selected(&clicked, cx);
                    } else {
                        this.open(clicked.clone(), window, cx);
                    }
                }),
            )
            .children(check)
            .child(self.files_button(conversation, cx))
            .child(self.state_icon(conversation, cx))
            .child(v_flex().flex_1().min_w_0().child(title).child(meta))
            .when(selected.is_none(), |row| row.child(trash))
            .context_menu(move |menu, _, _| {
                row_menu(menu, &view, &menu_id, open, locked, blocked.as_ref())
            });
        // Rien à montrer d'une conversation sans message, ni pendant la saisie de son titre.
        if !conversation.has_transcript || self.renaming.as_ref() == Some(&id) {
            return row.into_any_element();
        }
        let (view, preview) = (cx.weak_entity(), self.preview.clone());
        let shown = id.clone();
        HoverCard::new(element_id("apercu"))
            // Le volet est à droite : la carte s'ouvre à côté, sans couvrir les autres lignes.
            .anchor(Anchor::RightCenter)
            .trigger_style(StyleRefinement::default().w_full())
            .trigger(row)
            .on_open_change(move |open, _, cx| {
                if *open {
                    let _ = view.update(cx, |this, cx| this.show_preview(&id, cx));
                }
            })
            .content(move |_, _, cx| {
                let ready = preview.read(cx).shows(&shown);
                div().children(ready.then(|| preview.clone()))
            })
            .into_any_element()
    }
}

/// Barre du contexte au dernier tour ; avertissement puis alerte avant le compactage automatique.
fn gauge(
    id: SharedString,
    usage: &ContextUsage,
    cx: &Context<ConversationsView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let level = usage.level();
    let color = match level {
        ContextLevel::Ok => theme.muted_foreground,
        ContextLevel::Warn => theme.warning,
        ContextLevel::Alert => theme.danger,
    };
    let used = short_tokens(usage.tokens, lang());
    let window = short_tokens(usage.window, lang());
    let mut hint = t_with(
        "claude.conversations.context",
        &[("used", &used), ("window", &window)],
    )
    .to_string();
    let advice = match level {
        _ if usage.overflow => Some("claude.conversations.contextOverflow"),
        ContextLevel::Ok => None,
        ContextLevel::Warn => Some("claude.conversations.contextHintWarn"),
        ContextLevel::Alert => Some("claude.conversations.contextHintAlert"),
    };
    if let Some(advice) = advice {
        hint = format!("{hint} : {}", t(advice));
    }
    h_flex()
        .id(id)
        .gap_1()
        .flex_none()
        .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        .child(
            div()
                .w(px(36.))
                .h(px(4.))
                .rounded_full()
                .overflow_hidden()
                .bg(theme.border)
                .child(
                    div()
                        .h_full()
                        .w(relative(usage.percent() as f32 / 100.))
                        .bg(color),
                ),
        )
        .when(level != ContextLevel::Ok, |gauge| {
            gauge.child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(color),
            )
        })
        .child(used)
}

/// Élément de menu qui agit sur la conversation `id`.
fn item(
    label: &str,
    view: &WeakEntity<ConversationsView>,
    id: &str,
    action: impl Fn(&mut ConversationsView, String, &mut Window, &mut Context<ConversationsView>)
    + 'static,
) -> PopupMenuItem {
    let (view, id) = (view.clone(), id.to_string());
    PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
        let _ = view.update(cx, |this, cx| action(this, id.clone(), window, cx));
    })
}

fn row_menu(
    menu: PopupMenu,
    view: &WeakEntity<ConversationsView>,
    id: &str,
    open: bool,
    locked: bool,
    blocked: Option<&SharedString>,
) -> PopupMenu {
    let resume = if open {
        "native.conversations.show"
    } else {
        "native.conversations.resume"
    };
    menu.item(item(resume, view, id, |this, id, window, cx| {
        this.open(id, window, cx)
    }))
    .when(open, |menu| {
        let handoff = item("claude.handoff.label", view, id, |this, id, _, cx| {
            this.start_handoff(&id, cx)
        });
        match blocked {
            None => menu.item(handoff),
            // La raison du blocage reste lisible sous l'action désactivée.
            Some(reason) => menu.item(handoff.disabled(true)).label(reason.clone()),
        }
        .item(item(
            "menu.claude.relaunch",
            view,
            id,
            |this, id, window, cx| this.relaunch(vec![id], window, cx),
        ))
    })
    .item(item(
        "native.conversations.rename",
        view,
        id,
        |this, id, window, cx| this.start_rename(&id, window, cx),
    ))
    .item(item("menu.claude.copyId", view, id, |_, id, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(id));
    }))
    .separator()
    .item(item(
        "native.conversations.hide",
        view,
        id,
        |this, id, window, cx| this.hide(id, window, cx),
    ))
    .item(
        item(
            "native.conversations.delete",
            view,
            id,
            |this, id, window, cx| this.confirm_delete(vec![id], window, cx),
        )
        .danger()
        .disabled(locked),
    )
}

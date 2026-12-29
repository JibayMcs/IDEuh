//! La session visée par les actions du panneau : passation (`ideuh_core::handoff`) et commandes
//! slash.

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Selectable, Sizable, WindowExt};
use ideuh_core::conversations::Conversation;
use ideuh_core::handoff::{self, HandoffFailure};

use super::ConversationsView;
use super::slash::{SlashEvent, SlashSheet};
use crate::app::terminals::TerminalRequest;
use crate::ui::handoff::{banner, failure_message};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

impl ConversationsView {
    /// Conversation visée : la dernière ouverte ou montrée d'ici, sinon la seule ouverte.
    pub fn target(&self) -> Option<String> {
        let open = |id: &&str| self.open.contains_key(*id);
        if let Some(active) = self.active.as_deref().filter(open) {
            return Some(active.to_string());
        }
        let mut ids = self.list.iter().map(|c| c.id.as_str()).filter(open);
        let only = ids.next()?;
        ids.next().is_none().then(|| only.to_string())
    }

    /// Session ouverte qui accepte les commandes slash, pour les vues hors du panneau.
    pub(in crate::ui) fn command_session(&self) -> Option<String> {
        let id = self.target()?;
        let without = |c: &Conversation| c.id == id && !c.slash_commands;
        (!self.list.iter().any(without)).then_some(id)
    }

    /// Pourquoi la passation de `id` est impossible maintenant ; `None` : elle peut démarrer.
    pub fn handoff_blocked(&self, id: &str) -> Option<SharedString> {
        self.handoffs.blocked(id)
    }

    pub fn start_handoff(&mut self, id: &str, cx: &mut Context<Self>) {
        self.active = Some(id.to_string());
        handoff::start(self.workspace.read(cx).core(), id);
        // La commande se suit dans le terminal de la session.
        self.request(
            TerminalRequest::Show {
                session: id.to_string(),
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn cancel_handoff(&mut self, id: &str, cx: &mut Context<Self>) {
        handoff::cancel(self.workspace.read(cx).core(), id);
    }

    pub(super) fn handoff_failed(
        &mut self,
        failure: &HandoffFailure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let note = Notification::error(failure_message(failure));
        window.push_notification(note, cx);
    }

    /// Ouvre ou referme la liste des commandes slash.
    pub(super) fn toggle_slash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.slash.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        // Le cœur dit quelles conversations ont des commandes slash (capacité de leur assistant).
        let target = self.target().filter(|id| {
            let without = |c: &Conversation| c.id == *id && !c.slash_commands;
            !self.list.iter().any(without)
        });
        let title = target.as_deref().map(|id| self.title_of(id));
        let sheet = cx.new(|cx| SlashSheet::new(core, root, title, window, cx));
        let subscription = cx.subscribe_in(
            &sheet,
            window,
            move |this, _, event: &SlashEvent, window, cx| {
                if let (SlashEvent::Chosen(text), Some(id)) = (event, &target) {
                    this.insert_command(id, text, cx);
                }
                this.toggle_slash(window, cx);
            },
        );
        self.slash = Some((sheet, subscription));
        cx.notify();
    }

    /// Écrit `/compact` dans la session visée, à valider par l'utilisateur.
    pub fn compact(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.command_session() {
            self.insert_command(&id, "/compact", cx);
        }
    }

    /// Écrit `text` dans le terminal de la session, sans le valider, et le montre.
    pub(in crate::ui) fn insert_command(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        if handoff::insert(self.workspace.read(cx).core(), id, text) {
            self.request(
                TerminalRequest::Show {
                    session: id.to_string(),
                },
                cx,
            );
        }
    }

    /// Boutons de la barre : passation de la session visée, et commandes slash.
    pub(super) fn session_buttons(
        &self,
        cx: &mut Context<Self>,
    ) -> (impl IntoElement + use<>, impl IntoElement + use<>) {
        let target = self.target();
        let blocked = match &target {
            Some(id) => self.handoff_blocked(id),
            None => Some(t("native.conversations.handoff_no_session")),
        };
        let disabled = blocked.is_some();
        let hint = blocked.unwrap_or_else(|| t("claude.handoff.title"));
        // L'explication est portée par l'enveloppe : un bouton désactivé ne la montrerait pas.
        let handoff = div()
            .id("passation-explication")
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(
                Button::new("passation")
                    .small()
                    .ghost()
                    .icon(IconName::ArrowRightLeft)
                    .label(t("claude.handoff.label"))
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(id) = &target {
                            this.start_handoff(id, cx);
                        }
                    })),
            );
        let slash = Button::new("commandes-slash")
            .small()
            .ghost()
            .icon(IconName::SquareSlash)
            .selected(self.slash.is_some())
            .tooltip(t("slash.ui.button"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_slash(window, cx)));
        (handoff, slash)
    }

    /// Un bandeau par passation en cours dans ce projet.
    pub(super) fn handoff_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let running = self.list.iter().filter(|c| self.handoffs.running(&c.id));
        running
            .map(|c| {
                let id = c.id.clone();
                let cancel = cx.listener(move |this, _, _, cx| this.cancel_handoff(&id, cx));
                banner(&c.id, c.title.clone().into(), cancel, cx)
            })
            .collect()
    }
}

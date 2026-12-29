//! Actions du panneau : nouvelle conversation, reprise, renommage, masquage et suppression. Le
//! travail est fait par le cœur, hors du fil principal.

use std::time::Duration;

use gpui::{
    Context, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt, h_flex};
use ideuh_core::assistants::AssistantId;
use ideuh_core::conversations::{self, Conversation, Deletion};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::handoff;
use ideuh_core::platform::Slash;

use super::ConversationsView;
use super::relaunch::Launched;
use crate::app;
use crate::app::terminals::{TerminalCommand, TerminalRequest};
use crate::ui::i18n::{t, t_count, t_with};

/// Au-delà, une session lancée dont le terminal ne s'est pas ouvert peut l'être à nouveau.
const OPENING: Duration = Duration::from_secs(10);

impl ConversationsView {
    /// Cœur et racine du projet ; `None` tant qu'il n'est pas prêt.
    pub(super) fn project(&self, cx: &Context<Self>) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == crate::app::Status::Ready;
        let root = workspace.root().filter(|_| ready)?.slash();
        Some((workspace.core().clone(), root))
    }

    /// Nouvelle conversation, avec l'assistant des réglages si `engine` est absent. Celui qu'on
    /// choisit y est retenu : ce sera celui de la prochaine.
    pub fn create(
        &mut self,
        engine: Option<AssistantId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work =
            executor::spawn(async move { conversations::create(&core, &root, None, engine).await });
        self.run(work, window, cx, move |this, id, window, cx| {
            if let Some(engine) = engine {
                this.prefer(engine, cx);
            }
            this.open(id, window, cx)
        });
    }

    fn prefer(&self, engine: AssistantId, cx: &Context<Self>) {
        let state = app::state(cx).read(cx);
        if state.core().settings.get().assistants.conversations != engine {
            state.update_settings(move |s| s.assistants.conversations = engine);
        }
    }

    /// Montre le terminal de la conversation ; fermée, elle est reprise dans un nouveau.
    pub fn open(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, _)) = self.project(cx) else {
            return;
        };
        if self.busy.contains(&id) {
            return;
        }
        // Demandé au cœur, et non à la dernière lecture : relancer une session ouverte la couperait
        // de son terminal.
        self.active = Some(id.clone());
        if handoff::open_sessions(&core).contains_key(&id) {
            self.request(TerminalRequest::Show { session: id }, cx);
            return;
        }
        self.launch(id, false, window, cx);
    }

    /// Lance la session dans un terminal ; `replace` : à la place de celui où elle tourne.
    pub(super) fn launch(
        &mut self,
        id: String,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.busy.insert(id.clone());
        self.preparing.insert(id.clone());
        cx.notify();
        // Les réglages lus par le cœur : changés entre-temps, le bandeau le dira.
        let settings = core.settings.get();
        let (cwd, session) = (root.clone(), id.clone());
        let work =
            executor::spawn(async move { conversations::launch(&core, &root, session).await });
        let failed = id.clone();
        self.run_or(
            work,
            window,
            cx,
            move |this, spec, _, cx| {
                let at = cx.background_executor().now();
                let launched = Launched::new(at, spec.bypass, &settings);
                this.preparing.remove(&id);
                this.opening(&id, launched, cx);
                let command = TerminalCommand {
                    title: this.title_of(&id),
                    session: Some(id.clone()),
                    program: spec.program,
                    args: spec.args,
                    cwd,
                    env: spec.env,
                    bypass: spec.bypass,
                    replace,
                };
                this.request(TerminalRequest::Run(command), cx);
                this.reload(cx);
            },
            move |this| this.abandoned(&failed),
        );
    }

    /// La session s'ouvre avec ces options. L'ouverture de son terminal est annoncée par le cœur,
    /// qui libère la ligne ; sans elle, la ligne se libère après un délai.
    pub(super) fn opening(&mut self, id: &str, launched: Launched, cx: &mut Context<Self>) {
        let (id, at) = (id.to_string(), launched.at);
        self.launches.insert(id.clone(), launched);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPENING).await;
            let _ = this.update(cx, |this, cx| {
                // Ouverte, ou relancée depuis : rien à défaire.
                let same = this.launches.get(&id).is_some_and(|l| l.at == at);
                if same && this.busy.contains(&id) && !this.preparing.contains(&id) {
                    this.launches.remove(&id);
                    this.abandoned(&id);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Le terminal d'une session ne s'est pas ouvert.
    fn abandoned(&mut self, id: &str) {
        self.busy.remove(id);
        self.preparing.remove(id);
        self.pending.remove(id);
    }

    pub(super) fn request(&self, request: TerminalRequest, cx: &mut Context<Self>) {
        self.workspace.update(cx, |_, cx| cx.emit(request));
    }

    pub(super) fn title_of(&self, id: &str) -> SharedString {
        match self.list.iter().find(|c| c.id == id) {
            Some(conversation) => conversation.title.clone().into(),
            // Session d'une tâche : son onglet a donné son titre.
            None => match self.titles.get(id) {
                Some(title) => title.clone(),
                None => t("claude.newConversation"),
            },
        }
    }

    // -----------------------------------------------------------------------
    // Renommage et masquage
    // -----------------------------------------------------------------------

    pub(super) fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title_of(id);
        self.renaming = Some(id.to_string());
        self.input.update(cx, |input, cx| {
            input.set_value(title.clone(), window, cx);
            input.set_selected_range(0..title.len(), cx);
        });
        // Après la fermeture du menu contextuel, qui rend le focus à qui l'avait.
        cx.defer_in(window, |this, window, cx| {
            this.input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.notify();
    }

    pub(super) fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.input.read(cx).value().trim().to_string();
        let Some(id) = self.renaming.take() else {
            return;
        };
        cx.notify();
        if title != self.title_of(&id).as_ref() {
            self.rename(id, title, window, cx);
        }
    }

    pub fn rename(
        &mut self,
        id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work =
            executor::spawn(async move { conversations::rename(&core, &root, id, title).await });
        self.run(work, window, cx, |this, (), _, cx| this.reload(cx));
    }

    pub(super) fn hide(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = executor::spawn(async move { conversations::hide(&core, &root, id).await });
        self.run(work, window, cx, |this, (), _, cx| this.reload(cx));
    }

    // -----------------------------------------------------------------------
    // Suppression
    // -----------------------------------------------------------------------

    /// Demande confirmation, en citant chaque conversation, puis supprime.
    pub fn confirm_delete(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        let titles: Vec<SharedString> = ids.iter().map(|id| self.title_of(id)).collect();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let muted = cx.theme().muted_foreground;
            let count = i64::try_from(ids.len()).unwrap_or(i64::MAX);
            let (view, ids) = (view.clone(), ids.clone());
            alert
                .title(t_count("native.conversations.delete_title", count, &[]))
                .description(t("native.conversations.delete_message"))
                .child(
                    div()
                        .id("conversations-a-supprimer")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .text_sm()
                        .children(titles.iter().map(|title| {
                            h_flex().child(div().truncate().text_color(muted).child(title.clone()))
                        })),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t("native.conversations.delete_accept"))
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text(t("common.actions.cancel")),
                )
                .confirm()
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.delete(ids.clone(), window, cx));
                    true
                })
        });
    }

    /// Supprime sans rien demander : l'utilisateur a confirmé.
    pub(super) fn delete(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.busy.extend(ids.iter().cloned());
        cx.notify();
        let (done, failed) = (ids.clone(), ids.clone());
        let work = executor::spawn(async move { conversations::delete(&core, &root, ids).await });
        self.run_or(
            work,
            window,
            cx,
            move |this, deletion, window, cx| {
                this.busy.retain(|id| !done.contains(id));
                this.deleted(&deletion, window, cx);
            },
            move |this| this.busy.retain(|id| !failed.contains(id)),
        );
    }

    fn deleted(&mut self, deletion: &Deletion, window: &mut Window, cx: &mut Context<Self>) {
        for refusal in &deletion.refused {
            let title = self.title_of(&refusal.id);
            let values = [("title", title.as_ref()), ("reason", &refusal.reason)];
            let note = t_with("native.conversations.refused", &values);
            window.push_notification(Notification::warning(note), cx);
        }
        if !deletion.deleted.is_empty() {
            let count = i64::try_from(deletion.deleted.len()).unwrap_or(i64::MAX);
            let note = t_count("native.conversations.deleted", count, &[]);
            window.push_notification(Notification::success(note), cx);
        }
        let gone = |c: &Conversation| deletion.deleted.contains(&c.id);
        self.list.retain(|c| !gone(c));
        self.selection = None;
        self.reload(cx);
    }

    /// Attend un travail du cœur ; son échec est montré en notification.
    fn run<T: Send + 'static, E: std::fmt::Display + 'static>(
        &mut self,
        work: impl Future<Output = std::result::Result<Result<T>, E>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.run_or(work, window, cx, done, |_| {});
    }

    /// [`Self::run`], avec ce qu'il faut défaire après un échec.
    pub(super) fn run_or<T: Send + 'static, E: std::fmt::Display + 'static>(
        &mut self,
        work: impl Future<Output = std::result::Result<Result<T>, E>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = match work.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(value) => done(this, value, window, cx),
                Err(message) => {
                    failed(this);
                    window.push_notification(Notification::error(message), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

//! Rendu des `window.prompt` de gpui (dont les confirmations du cœur, voir `app::host`), à la
//! place de sa boîte de repli : mêmes surfaces que les boîtes `close` et `ask`.
//!
//! Le niveau de la question dit ce qu'on risque : [`PromptLevel::Info`] ne perd rien, l'accord est
//! le bouton principal et Entrée le donne ; tout autre niveau perd quelque chose, l'accord est
//! rouge et le focus s'ouvre sur l'annulation. Échap annule toujours, Tab circule entre les
//! boutons, et le focus revient ensuite d'où il venait.

use gpui::{
    App, AppContext, Context, EventEmitter, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, PromptButton, PromptHandle, PromptLevel,
    PromptResponse, Render, RenderablePromptHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, h_flex, v_flex};

/// Ce qui avait le focus avant la première boîte : une question posée par-dessus une autre la
/// remplace, et le focus ne doit pas revenir à la boîte disparue.
#[derive(Default)]
struct Origin(Option<FocusHandle>);

impl Global for Origin {}

/// À appeler une fois : gpui dessine ensuite toutes ses questions avec [`ConfirmPrompt`].
pub fn init(cx: &mut App) {
    cx.set_global(Origin::default());
    cx.set_prompt_builder(build);
}

fn build(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    actions: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    if !window.has_active_prompt() {
        let focused = window.focused(cx);
        cx.global_mut::<Origin>().0 = focused;
    } else if let Some(origin) = cx.global::<Origin>().0.clone() {
        window.focus(&origin, cx);
    }
    let destructive = !matches!(level, PromptLevel::Info);
    let view = cx.new(|cx| ConfirmPrompt::new(destructive, message, detail, actions, cx));
    handle.with_view(view, window, cx)
}

struct Choice {
    /// Rang de la réponse chez l'appelant.
    index: usize,
    button: PromptButton,
    focus: FocusHandle,
}

pub struct ConfirmPrompt {
    title: SharedString,
    detail: Option<SharedString>,
    destructive: bool,
    /// Dans l'ordre affiché : l'annulation à gauche, l'accord tout à droite.
    choices: Vec<Choice>,
    /// Rang affiché du bouton qui a le focus à l'ouverture.
    initial: usize,
    /// Réponse d'Échap.
    dismiss: usize,
    /// Focus d'une question sans bouton.
    focus: FocusHandle,
}

impl ConfirmPrompt {
    fn new(
        destructive: bool,
        message: &str,
        detail: Option<&str>,
        actions: &[PromptButton],
        cx: &mut Context<Self>,
    ) -> Self {
        let mut choices: Vec<Choice> = actions
            .iter()
            .enumerate()
            .map(|(index, button)| Choice {
                index,
                button: button.clone(),
                focus: cx.focus_handle(),
            })
            .collect();
        choices.sort_by_key(|choice| match choice.button {
            PromptButton::Cancel(_) => 0,
            PromptButton::Other(_) => 1,
            PromptButton::Ok(_) => 2,
        });
        // Sans bouton d'annulation, la dernière réponse en tient lieu.
        let dismiss = actions
            .iter()
            .position(PromptButton::is_cancel)
            .unwrap_or(actions.len().saturating_sub(1));
        let initial = choices
            .iter()
            .position(|choice| {
                if destructive {
                    choice.index == dismiss
                } else {
                    matches!(choice.button, PromptButton::Ok(_))
                }
            })
            .unwrap_or(0);
        Self {
            title: message.to_string().into(),
            detail: detail
                .filter(|detail| !detail.is_empty())
                .map(|detail| detail.to_string().into()),
            destructive,
            choices,
            initial,
            dismiss,
            focus: cx.focus_handle(),
        }
    }

    fn focused(&self, window: &Window) -> Option<usize> {
        self.choices.iter().position(|c| c.focus.is_focused(window))
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(PromptResponse(self.dismiss)),
            "tab" => {
                let count = self.choices.len();
                if count > 0 {
                    let step = if modifiers.shift { count - 1 } else { 1 };
                    let next = (self.focused(window).unwrap_or(self.initial) + step) % count;
                    window.focus(&self.choices[next].focus, cx);
                    cx.notify();
                }
            }
            "enter" | "space" => {
                // La touche encore enfoncée qui a ouvert la boîte n'y répond pas.
                if !event.is_held
                    && !modifiers.modified()
                    && let Some(at) = self.focused(window)
                {
                    cx.emit(PromptResponse(self.choices[at].index));
                }
            }
            _ => return,
        }
        // Les boutons ne voient pas ces touches : une seule réponse, donnée ici.
        cx.stop_propagation();
        window.prevent_default();
    }
}

impl EventEmitter<PromptResponse> for ConfirmPrompt {}

impl Focusable for ConfirmPrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        match self.choices.get(self.initial) {
            Some(choice) => choice.focus.clone(),
            None => self.focus.clone(),
        }
    }
}

impl Render for ConfirmPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Rien derrière la boîte ne doit lui prendre le clavier.
        if self.focused(window).is_none() && !self.focus.is_focused(window) {
            let focus = self.focus_handle(cx);
            window.focus(&focus, cx);
        }
        let buttons: Vec<_> = self
            .choices
            .iter()
            .map(|choice| {
                let index = choice.index;
                let button = Button::new(("reponse", index))
                    .label(choice.button.label().clone())
                    .track_focus(&choice.focus)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(index))));
                let button = match choice.button {
                    PromptButton::Ok(_) if self.destructive => button.danger(),
                    PromptButton::Ok(_) => button.primary(),
                    _ => button,
                };
                div()
                    .debug_selector(move || format!("reponse-{index}"))
                    .child(button)
            })
            .collect();
        let theme = cx.theme();
        let card = v_flex()
            .w(px(560.))
            .gap_4()
            .p_5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(div().text_lg().child(self.title.clone()))
            .children(self.detail.clone().map(|detail| {
                div()
                    .id("detail-confirmation")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_sm()
                    .child(detail)
            }))
            .child(h_flex().justify_end().flex_wrap().gap_2().children(buttons));
        div()
            .size_full()
            .absolute()
            .inset_0()
            // Rien derrière la boîte ne reçoit la souris.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.5))
            // Hors de `Root` : la police et la couleur du texte sont à poser ici.
            .font_family(theme.font_family.clone())
            .text_size(theme.font_size)
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_down))
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use ideuh_core::core::Confirm;

    use super::*;
    use crate::app::host::{WindowRequest, serve};
    use crate::i18n::t;

    /// La vue sous la boîte, qui a le focus avant la question.
    struct Behind(FocusHandle);

    impl Render for Behind {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().track_focus(&self.0)
        }
    }

    fn window(cx: &mut TestAppContext) -> (FocusHandle, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            init(cx);
        });
        let (view, cx) = cx.add_window_view(|_, cx| Behind(cx.focus_handle()));
        let focus = view.read_with(cx, |view, _| view.0.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        (focus, cx)
    }

    /// Sort d'une question : pas encore de réponse, abandonnée, ou le rang choisi.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Answer {
        Waiting,
        Dropped,
        Chosen(usize),
    }

    fn ask(level: PromptLevel, cx: &mut VisualTestContext) -> Rc<Cell<Answer>> {
        let buttons = [PromptButton::ok("Oui"), PromptButton::cancel("Non")];
        let answer = Rc::new(Cell::new(Answer::Waiting));
        let told = answer.clone();
        cx.update(|window, cx| {
            let asked = window.prompt(level, "Titre", Some("Détail"), &buttons, cx);
            cx.spawn(async move |_| {
                told.set(asked.await.map_or(Answer::Dropped, Answer::Chosen));
            })
            .detach();
        });
        cx.run_until_parked();
        answer
    }

    /// Sort de la question après `keys`.
    fn keys(level: PromptLevel, keys: &str, cx: &mut VisualTestContext) -> Answer {
        let answer = ask(level, cx);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        answer.get()
    }

    #[gpui::test]
    fn escape_cancels_and_focus_returns(cx: &mut TestAppContext) {
        let (focus, cx) = window(cx);
        for level in [PromptLevel::Critical, PromptLevel::Info] {
            assert_eq!(keys(level, "escape", cx), Answer::Chosen(1));
            assert!(cx.update(|window, _| !window.has_active_prompt() && focus.is_focused(window)));
        }
        // Même le focus posé sur l'accord.
        assert_eq!(
            keys(PromptLevel::Critical, "tab escape", cx),
            Answer::Chosen(1)
        );
    }

    #[gpui::test]
    fn enter_destroys_nothing_by_default(cx: &mut TestAppContext) {
        let (_, cx) = window(cx);
        assert_eq!(keys(PromptLevel::Critical, "enter", cx), Answer::Chosen(1));
        assert_eq!(keys(PromptLevel::Warning, "space", cx), Answer::Chosen(1));
        assert_eq!(keys(PromptLevel::Info, "enter", cx), Answer::Chosen(0));
    }

    #[gpui::test]
    fn tab_stays_in_the_box(cx: &mut TestAppContext) {
        let (_, cx) = window(cx);
        assert_eq!(
            keys(PromptLevel::Critical, "tab enter", cx),
            Answer::Chosen(0)
        );
        assert_eq!(
            keys(PromptLevel::Critical, "shift-tab enter", cx),
            Answer::Chosen(0)
        );
        assert_eq!(
            keys(PromptLevel::Critical, "tab tab enter", cx),
            Answer::Chosen(1)
        );
    }

    #[gpui::test]
    fn each_button_gives_its_answer(cx: &mut TestAppContext) {
        let (focus, cx) = window(cx);
        for (selector, index) in [("reponse-0", 0), ("reponse-1", 1)] {
            let answer = ask(PromptLevel::Critical, cx);
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(answer.get(), Answer::Chosen(index));
            assert!(cx.update(|window, _| focus.is_focused(window)));
        }
    }

    #[gpui::test]
    fn a_replaced_question_is_unanswered(cx: &mut TestAppContext) {
        let (focus, cx) = window(cx);
        let first = ask(PromptLevel::Critical, cx);
        assert_eq!(keys(PromptLevel::Critical, "escape", cx), Answer::Chosen(1));
        assert_eq!(first.get(), Answer::Dropped);
        assert!(cx.update(|window, _| focus.is_focused(window)));
    }

    /// Le chemin du cœur : seul `true` accorde, et Entrée n'accorde que ce qui ne perd rien.
    #[gpui::test]
    fn the_core_gets_its_answer(cx: &mut TestAppContext) {
        let (_, cx) = window(cx);
        let safe = t("debug.install.ok").to_string();
        let lossy = t("common.actions.delete").to_string();
        for (accept, pressed, agreed) in [
            (&safe, "enter", true),
            (&safe, "escape", false),
            (&lossy, "enter", false),
            (&lossy, "tab enter", true),
        ] {
            let (reply, answer) = std::sync::mpsc::channel();
            let request = Confirm {
                title: "T".into(),
                message: "M".into(),
                accept: accept.clone(),
                cancel: "Non".into(),
            };
            cx.update(|window, cx| {
                let window = Some(window.window_handle());
                // Hors de la mise à jour de la fenêtre, que `serve` refait.
                cx.defer(move |cx| serve(WindowRequest::Confirm { request, reply }, window, cx));
            });
            cx.run_until_parked();
            cx.simulate_keystrokes(pressed);
            cx.run_until_parked();
            assert_eq!(answer.try_recv(), Ok(agreed), "{accept} {pressed}");
        }
    }
}

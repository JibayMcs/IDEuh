//! Champ saisi au clavier, avec la valeur enregistrée qu'il montre : tant que le texte n'en diffère
//! pas, rien n'est à enregistrer.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, SharedString, Subscription, Window,
    px,
};
use gpui_component::Sizable;
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};

enum Control {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>, u16),
}

pub(super) struct TextField {
    control: Control,
    synced: String,
}

impl TextField {
    pub fn line(
        value: String,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value.clone())
        });
        Self {
            control: Control::Line(state),
            synced: value,
        }
    }

    pub fn area(
        value: String,
        rows: u16,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value.clone())
        });
        Self {
            control: Control::Area(state, rows),
            synced: value,
        }
    }

    /// Appelle `commit` à la sortie du champ et, sur une seule ligne, à Entrée.
    pub fn on_commit<V: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<V>,
        commit: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> Subscription {
        match &self.control {
            Control::Line(state) => {
                cx.subscribe_in(state, window, move |this, _, event, window, cx| {
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        commit(this, window, cx);
                    }
                })
            }
            Control::Area(state, _) => {
                cx.subscribe_in(state, window, move |this, _, event, window, cx| {
                    if matches!(event, InputEvent::Blur) {
                        commit(this, window, cx);
                    }
                })
            }
        }
    }

    pub fn typed(&self, cx: &App) -> String {
        let value = match &self.control {
            Control::Line(state) => state.read(cx).value(),
            Control::Area(state, _) => state.read(cx).value(),
        };
        value.trim().to_string()
    }

    /// Le texte saisi, s'il diffère de la valeur enregistrée.
    pub fn changed(&self, cx: &App) -> Option<String> {
        let typed = self.typed(cx);
        (typed != self.synced.trim()).then_some(typed)
    }

    /// Montre une valeur, à la place de ce qui est saisi.
    pub fn show(&mut self, value: String, window: &mut Window, cx: &mut App) {
        self.synced = value.clone();
        match &self.control {
            Control::Line(state) => {
                state.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            Control::Area(state, _) => {
                state.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
    }

    /// Suit la valeur enregistrée. Inchangée, elle n'écrase pas une saisie en cours.
    pub fn sync(&mut self, value: String, window: &mut Window, cx: &mut App) {
        if value != self.synced {
            self.show(value, window, cx);
        }
    }

    /// Le texte saisi part à l'enregistrement : il n'est plus à proposer.
    pub fn sent(&mut self, cx: &App) {
        self.synced = self.typed(cx);
    }

    pub fn element(&self) -> AnyElement {
        match &self.control {
            Control::Line(state) => Input::new(state).small().into_any_element(),
            Control::Area(state, rows) => Textarea::new(state)
                .small()
                .h(px(f32::from(*rows) * 20. + 12.))
                .into_any_element(),
        }
    }

    /// Saisie simulée.
    #[cfg(test)]
    pub fn type_in(&self, text: &str, window: &mut Window, cx: &mut App) {
        let text = text.to_string();
        match &self.control {
            Control::Line(state) => {
                state.update(cx, |state, cx| state.set_value(text, window, cx));
            }
            Control::Area(state, _) => {
                state.update(cx, |state, cx| state.set_value(text, window, cx));
            }
        }
    }
}

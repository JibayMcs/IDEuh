//! Choix d'un modèle : ceux que l'assistant propose, ou un autre à saisir.

use std::rc::Rc;

use gpui::{App, AppContext, IntoElement, ParentElement, SharedString, Window};
use gpui_component::button::Button;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::{Sizable, WindowExt};

use crate::ui::i18n::t;

/// Ce que change le modèle choisi.
pub(super) type Set = Rc<dyn Fn(String, &mut App)>;

/// Bouton d'un choix de modèle.
#[derive(IntoElement)]
pub struct ModelMenu {
    button: Button,
    title: SharedString,
    models: Vec<String>,
    current: String,
    set: Set,
}

/// Modèles proposés, le courant compris.
fn listed(mut models: Vec<String>, current: &str, with_default: bool) -> Vec<String> {
    models.retain(|model| !model.is_empty());
    if with_default {
        models.insert(0, String::new());
    }
    if !models.iter().any(|model| model == current) {
        models.push(current.to_string());
    }
    models
}

/// `with_default` : propose aussi le modèle par défaut de l'assistant (modèle vide).
pub fn model_menu(
    id: &'static str,
    title: SharedString,
    models: Vec<String>,
    current: &str,
    with_default: bool,
    set: impl Fn(String, &mut App) + 'static,
) -> ModelMenu {
    let models = listed(models, current, with_default);
    ModelMenu {
        button: Button::new(id).xsmall().outline().label(name(current)),
        title,
        models,
        current: current.to_string(),
        set: Rc::new(set),
    }
}

impl ModelMenu {
    pub fn tooltip(mut self, hint: SharedString) -> Self {
        self.button = self.button.tooltip(hint);
        self
    }
}

fn name(model: &str) -> SharedString {
    match model {
        "" => t("orchestrator.executor.defaultModel"),
        model => model.to_string().into(),
    }
}

impl gpui::RenderOnce for ModelMenu {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            button,
            title,
            models,
            current,
            set,
        } = self;
        button.dropdown_menu(move |menu, _, _| {
            menu_entries(menu, &title, &models, &current, set.clone())
        })
    }
}

/// Entrées d'un choix de modèle dans un menu déjà là, comme celui de la barre d'un graphe.
pub(super) fn model_entries(
    menu: PopupMenu,
    title: &SharedString,
    models: &[String],
    current: &str,
    set: Set,
) -> PopupMenu {
    let models = listed(models.to_vec(), current, true);
    menu_entries(menu, title, &models, current, set)
}

fn menu_entries(
    menu: PopupMenu,
    title: &SharedString,
    models: &[String],
    current: &str,
    set: Set,
) -> PopupMenu {
    let menu = models.iter().fold(menu, |menu, model| {
        let (set, chosen) = (set.clone(), model.clone());
        menu.item(
            PopupMenuItem::new(name(model))
                .checked(model == current)
                .on_click(move |_, _, cx| set(chosen.clone(), cx)),
        )
    });
    let (title, current) = (title.clone(), current.to_string());
    menu.separator()
        .item(
            PopupMenuItem::new(t("common.choice.other")).on_click(move |_, window, cx| {
                ask_model(title.clone(), current.clone(), set.clone(), window, cx);
            }),
        )
}

/// Saisie d'un modèle que l'assistant ne propose pas.
fn ask_model(title: SharedString, current: String, set: Set, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t("orchestrator.executor.defaultModel"))
            .default_value(current)
    });
    let field = input.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (set, typed) = (set.clone(), field.clone());
        alert
            .title(title.clone())
            .child(Input::new(&field))
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t("common.actions.save"))
                    .cancel_text(t("common.actions.cancel")),
            )
            .confirm()
            .on_ok(move |_, _, cx| {
                set(typed.read(cx).value().trim().to_string(), cx);
                true
            })
    });
    window.defer(cx, move |window, cx| {
        input.update(cx, |input, cx| input.focus(window, cx));
    });
}

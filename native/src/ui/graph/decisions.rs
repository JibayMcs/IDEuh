//! Liste filtrable des décisions en attente, par-dessus le canevas ; Échap la ferme et rend le
//! focus à ce qui l'avait.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, ScrollHandle, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputState, MoveDown, MoveUp};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::orchestrator::GraphNode;

use super::header::waiting;
use super::{GraphView, kind_key, one_line};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::state_style;
use crate::ui::style::{SPACE_LG, SPACE_MD, SPACE_SM};

const WIDTH: f32 = 360.;

pub struct Aside {
    open: bool,
    /// Ce qui avait le focus à l'ouverture.
    back: Option<FocusHandle>,
    /// Filtre des décisions.
    pub filter: Entity<InputState>,
    /// Décision choisie au clavier, parmi celles qui passent le filtre.
    picked: usize,
    scroll: ScrollHandle,
}

impl Aside {
    pub fn new(window: &mut Window, cx: &mut Context<GraphView>) -> Self {
        Self {
            open: false,
            back: None,
            filter: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t("native.graph.decisionsFilter"))
            }),
            picked: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Se referme sans toucher au focus : il va ailleurs.
    pub fn dismiss(&mut self) {
        self.open = false;
        self.back = None;
    }
}

/// Tous les mots du filtre sont dans l'un des textes, sans tenir compte de la casse.
fn matches(filter: &str, texts: &[&str]) -> bool {
    let texts: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
    let filter = filter.to_lowercase();
    let mut words = filter.split_whitespace();
    words.all(|word| texts.iter().any(|text| text.contains(word)))
}

impl GraphView {
    // -----------------------------------------------------------------------
    // Ouverture et clavier
    // -----------------------------------------------------------------------

    pub(super) fn toggle_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.aside.open {
            self.close_aside(window, cx);
            return;
        }
        self.aside.back = window.focused(cx);
        self.aside.open = true;
        self.aside.picked = 0;
        self.aside.filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn close_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.aside.back.take();
        self.aside.dismiss();
        back.unwrap_or_else(|| self.focus.clone()).focus(window, cx);
        cx.notify();
    }

    /// Le filtre a changé : le choix repart du début.
    pub(super) fn filtered(&mut self, cx: &mut Context<Self>) {
        self.aside.picked = 0;
        cx.notify();
    }

    /// Décisions qui passent le filtre.
    fn listed(&self, cx: &gpui::App) -> Vec<&GraphNode> {
        let filter = self.aside.filter.read(cx).value();
        let nodes = self.board.as_ref().map(waiting).unwrap_or_default();
        let keep = |node: &&GraphNode| {
            let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
            let message = node.message.as_deref().unwrap_or_default();
            matches(&filter, &[&node.id, &node.title, &kind, message])
        };
        nodes.into_iter().filter(keep).collect()
    }

    fn step_decision(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.listed(cx).len();
        if count > 0 {
            let picked = self.aside.picked.min(count - 1);
            self.aside.picked = (picked + if down { 1 } else { count - 1 }) % count;
            self.aside.scroll.scroll_to_item(self.aside.picked);
            cx.notify();
        }
    }

    /// Entrée dans le filtre : va au nœud choisi.
    pub(super) fn accept_decision(&mut self, cx: &mut Context<Self>) {
        let listed = self.listed(cx);
        let picked = listed.get(self.aside.picked).or(listed.last());
        if let Some(id) = picked.map(|node| node.id.clone()) {
            self.reveal(&id, cx);
        }
    }

    // -----------------------------------------------------------------------
    // Affichage
    // -----------------------------------------------------------------------

    pub(super) fn aside(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.board.as_ref().filter(|_| self.aside.open)?;
        let body = self.decisions(cx);
        let theme = cx.theme();
        // La place du canevas au dernier dessin : le panneau n'en déborde pas.
        let room = (self.area.size.height - SPACE_LG).max(px(160.));
        Some(
            v_flex()
                .id("panneau-graphe")
                .debug_selector(|| "panneau-graphe".into())
                .absolute()
                .top(SPACE_SM)
                .right(SPACE_SM)
                .w(px(WIDTH))
                .max_w_full()
                .max_h(room)
                .occlude()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_lg()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "escape" && !key.modifiers.modified() {
                        cx.stop_propagation();
                        this.close_aside(window, cx);
                    }
                }))
                // Avant le champ du filtre, qui garderait ces touches.
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_aside(window, cx);
                }))
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.step_decision(false, cx);
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.step_decision(true, cx);
                }))
                .child(
                    h_flex()
                        .flex_none()
                        .justify_between()
                        .px(SPACE_LG)
                        .py(SPACE_SM)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(t("native.graph.decisions")),
                        )
                        .child(
                            Button::new("fermer-panneau-graphe")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .tooltip(t("common.actions.close"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_aside(window, cx);
                                })),
                        ),
                )
                .child(body)
                .into_any_element(),
        )
    }

    fn decisions(&self, cx: &mut Context<Self>) -> AnyElement {
        let listed = self.listed(cx);
        let picked = self.aside.picked.min(listed.len().saturating_sub(1));
        let theme = cx.theme();
        let (accent, muted) = (theme.accent, theme.muted_foreground);
        let empty = listed.is_empty().then(|| {
            let none = div().px(SPACE_LG).pb(SPACE_MD).text_color(muted);
            none.child(t("native.graph.decisionsNone"))
        });
        let rows = listed.into_iter().enumerate().map(|(index, node)| {
            let state = state_style::node_of(node.kind, node.state);
            let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
            let title = one_line(&node.title);
            let title = if title.is_empty() {
                kind.clone()
            } else {
                title
            };
            let id = node.id.clone();
            v_flex()
                .id(("decision", index))
                .px(SPACE_LG)
                .py(SPACE_SM)
                .cursor_pointer()
                .hover(|row| row.bg(accent.opacity(0.5)))
                .when(index == picked, |row| row.bg(accent))
                .child(
                    h_flex()
                        .gap(SPACE_SM)
                        .child(state.mark(gpui_component::Size::Small, cx))
                        .child(div().flex_1().min_w_0().truncate().child(title)),
                )
                .child(div().truncate().text_xs().text_color(muted).child(format!(
                    "{} · {kind} · {}",
                    node.id,
                    state.label()
                )))
                .on_click(cx.listener(move |this, _, _, cx| this.reveal(&id, cx)))
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .min_h_0()
            .child(
                div()
                    .flex_none()
                    .px(SPACE_LG)
                    .py(SPACE_SM)
                    .child(Input::new(&self.aside.filter)),
            )
            .children(empty)
            .child(
                v_flex()
                    .id("liste-decisions")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.aside.scroll)
                    .children(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn the_filter_looks_for_every_word() {
        let texts = ["n12", "Qualité des résultats", "validation"];
        for filter in ["", "  ", "qualité", "RÉSULTATS validation", "n12"] {
            assert!(matches(filter, &texts), "{filter}");
        }
        assert!(!matches("qualité tests", &texts));
    }
}

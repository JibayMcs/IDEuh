//! Nœuds du graphe affiché, dans le panneau Tâches : une liste qui se parcourt au clavier et amène
//! le canevas sur le nœud choisi.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Role, ScrollStrategy, SharedString, StatefulInteractiveElement,
    Styled, UniformListScrollHandle, Window, div, rems, uniform_list,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, h_flex};
use ideuh_core::orchestrator::{NodeKind, NodeState};

use super::{Section, TasksView};
use crate::theme::{self, color};
use crate::ui::graph::GraphView;
use crate::ui::i18n::t;
use crate::ui::state_style;

/// Hauteur d'une ligne, et lignes montrées par page au clavier.
const ROW: f32 = 2.;
const SHOWN: usize = 12;
/// Lignes gardées même quand le volet manque de place : les sections suivantes restent à portée
/// de défilement.
const FLOOR: f32 = 4.;

/// Ce que la liste montre : redessinée seulement quand cela change.
#[derive(Debug, Default, Clone, PartialEq)]
struct Key {
    graph: i64,
    version: u64,
    selected: Option<String>,
}

#[derive(Clone)]
struct Node {
    id: String,
    title: SharedString,
    kind: NodeKind,
    state: NodeState,
}

pub struct Nodes {
    key: Option<Key>,
    list: Vec<Node>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

impl Nodes {
    pub fn new(cx: &mut App) -> Self {
        Self {
            key: None,
            list: Vec::new(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn current(&self) -> Option<usize> {
        let selected = self.key.as_ref()?.selected.as_ref()?;
        self.list.iter().position(|node| node.id == *selected)
    }
}

/// Ligne atteinte par une touche, depuis la ligne `current` d'une liste de `count` lignes.
fn reached(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        "down" => Some(current.map_or(0, |row| (row + 1).min(last))),
        "up" => Some(current.map_or(last, |row| row.saturating_sub(1))),
        "home" => Some(0),
        "end" => Some(last),
        "pagedown" => Some(current.map_or(0, |row| (row + SHOWN - 1).min(last))),
        "pageup" => Some(current.map_or(0, |row| row.saturating_sub(SHOWN - 1))),
        _ => None,
    }
}

impl TasksView {
    fn shown_graph(&self, cx: &App) -> Option<Entity<GraphView>> {
        self.center.read(cx).active().cloned()
    }

    /// Le graphe affiché, ses nœuds ou sa sélection ont pu changer. Le canevas s'annonce à chaque
    /// image d'un geste : rien n'est refait tant que la liste est la même.
    pub(super) fn follow_nodes(&mut self, cx: &mut Context<Self>) {
        let graph = self.shown_graph(cx);
        let board = graph.as_ref().and_then(|graph| {
            let graph = graph.read(cx);
            Some((graph.id(), graph.board()?))
        });
        let key = board.map(|(graph, board)| Key {
            graph,
            version: board.version(),
            selected: match board.selected() {
                [id] => Some(id.clone()),
                _ => None,
            },
        });
        if key == self.nodes.key {
            return;
        }
        let same = |a: &Option<Key>, b: &Option<Key>| {
            let content = |key: &Option<Key>| key.as_ref().map(|key| (key.graph, key.version));
            content(a) == content(b)
        };
        if !same(&key, &self.nodes.key) {
            let nodes = board.iter().flat_map(|(_, board)| &board.graph().nodes);
            let list = nodes.map(|node| Node {
                id: node.id.clone(),
                title: match node.title.trim() {
                    "" => node.id.clone().into(),
                    title => title.to_string().into(),
                },
                kind: node.kind,
                state: node.state,
            });
            self.nodes.list = list.collect();
        }
        self.nodes.key = key;
        if let Some(row) = self.nodes.current() {
            self.nodes
                .scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn nodes_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = event.keystroke.modifiers;
        let Some(graph) = self.shown_graph(cx) else {
            return;
        };
        if keys.control || keys.alt || keys.platform || keys.shift {
            return;
        }
        let current = self.nodes.current();
        let key = event.keystroke.key.as_str();
        if let Some(row) = reached(key, current, self.nodes.list.len()) {
            let id = self.nodes.list[row].id.clone();
            graph.update(cx, |graph, cx| graph.walk_to(&id, cx));
        } else if let ("enter", Some(row)) = (key, current) {
            // Lu de près, et le clavier passe au canevas.
            let id = self.nodes.list[row].id.clone();
            graph.update(cx, |graph, cx| graph.read_node(&id, cx));
            graph.focus_handle(cx).focus(window, cx);
        } else if key == "escape" && current.is_some() {
            graph.update(cx, |graph, cx| graph.deselect(cx));
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// Une touche reçue par la liste, et ses titres.
    #[cfg(all(test, unix))]
    pub(in crate::ui) fn press_in_nodes(
        &mut self,
        key: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<SharedString> {
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        self.nodes_key(&event, window, cx);
        self.nodes.list.iter().map(|n| n.title.clone()).collect()
    }

    /// Section « Nœuds » ; rien quand aucun graphe n'est affiché.
    pub(super) fn nodes(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let count = self.nodes.list.len();
        if self.nodes.key.is_none() || count == 0 {
            return Vec::new();
        }
        let total = SharedString::from(count.to_string());
        let title = t("native.graphView.nodes");
        let heading = self.heading(
            "section-noeuds",
            Section::Nodes,
            title.clone(),
            None,
            Some(total),
            cx,
        );
        let mut out = vec![heading.into_any_element()];
        if !self.is_open(Section::Nodes) {
            return out;
        }
        let focused = self.nodes.focus.is_focused(window);
        let rows = uniform_list(
            "noeuds",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| this.node_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        );
        let ring = if focused {
            color(theme::roles(cx).focus)
        } else {
            gpui::transparent_black()
        };
        out.push(
            div()
                .id("liste-noeuds")
                .role(Role::ListBox)
                .aria_label(title)
                .track_focus(&self.nodes.focus)
                .tab_index(0)
                .on_key_down(cx.listener(Self::nodes_key))
                .mx_1()
                // La bordure prend sa place même invisible : la liste ne bouge pas.
                .border_1()
                .border_color(ring)
                .rounded(cx.theme().radius)
                // Toute la hauteur libre du volet ; au-delà, la liste défile.
                .flex_1()
                .min_h(rems(ROW * FLOOR))
                .child(
                    div()
                        .size_full()
                        .child(rows.size_full().track_scroll(&self.nodes.scroll)),
                )
                .into_any_element(),
        );
        out
    }

    fn node_row(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let node = self.nodes.list.get(row)?.clone();
        let selected = self.nodes.current() == Some(row);
        let state = state_style::node_of(node.kind, node.state);
        let label = state.label();
        let roles = theme::roles(cx);
        let hover = color(roles.hover);
        let hint = SharedString::from(format!("{} · {label} · {}", node.title, node.id));
        let id = node.id;
        Some(
            h_flex()
                .id(("noeud", row))
                .role(Role::ListBoxOption)
                .aria_label(hint.clone())
                .aria_selected(selected)
                .aria_position_in_set(row + 1)
                .aria_size_of_set(self.nodes.list.len())
                .h(rems(ROW))
                .w_full()
                .gap_2()
                .px_2()
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .map(|line| {
                    if selected {
                        line.bg(color(roles.selection))
                            .text_color(color(roles.focus))
                    } else {
                        line.hover(move |line| line.bg(hover))
                    }
                })
                .child(state.mark(gpui_component::Size::Small, cx))
                .child(div().min_w_0().truncate().child(node.title))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.nodes.focus.clone().focus(window, cx);
                    if let Some(graph) = this.shown_graph(cx) {
                        graph.update(cx, |graph, cx| graph.read_node(&id, cx));
                    }
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_walk_through_the_rows_without_leaving_them() {
        assert_eq!(reached("down", None, 3), Some(0));
        assert_eq!(reached("up", None, 3), Some(2));
        assert_eq!(reached("down", Some(0), 3), Some(1));
        assert_eq!(reached("down", Some(2), 3), Some(2));
        assert_eq!(reached("up", Some(0), 3), Some(0));
        assert_eq!(reached("end", Some(0), 200), Some(199));
        assert_eq!(reached("home", Some(150), 200), Some(0));
        assert_eq!(reached("pagedown", Some(195), 200), Some(199));
        assert_eq!(reached("pageup", Some(4), 200), Some(0));
        assert_eq!(reached("x", Some(1), 3), None);
        assert_eq!(reached("down", None, 0), None, "aucun nœud");
    }
}

//! Champs d'un nœud « Extinction du PC » : heure facultative, attente de la fusion, aide.

use chrono::{Local, NaiveDateTime};
use gpui::prelude::FluentBuilder;
use gpui::{Context, ParentElement, Styled, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::graph_model::edit::EditNode;
use ideuh_core::orchestrator::NodeKind;
use ideuh_core::power::{self, PowerOff};

use super::{Field, NodeForm, Pick, labelled};
use crate::ui::i18n::{lang, t, t_with};

/// Ce que dit la saisie de l'heure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtStatus {
    /// Rien saisi : pas d'heure.
    Empty,
    /// Lue et à venir : l'extinction aura lieu à cette heure.
    Understood(NaiveDateTime),
    Unreadable,
    Past,
}

pub fn at_status(text: &str, now: NaiveDateTime) -> AtStatus {
    let text = text.trim();
    if text.is_empty() {
        return AtStatus::Empty;
    }
    match power::parse_at(text, now) {
        None => AtStatus::Unreadable,
        Some(at) if at <= now => AtStatus::Past,
        Some(at) => AtStatus::Understood(at),
    }
}

/// Saisie de l'heure : vide ôte l'heure, une heure lue et à venir la pose. Sinon rien ne change,
/// l'heure précédente reste.
pub fn write_at(node: &mut EditNode, text: &str, now: NaiveDateTime) {
    match at_status(text, now) {
        AtStatus::Empty => node.task.power_off.at = None,
        AtStatus::Understood(at) => node.task.power_off.at = Some(at),
        AtStatus::Unreadable | AtStatus::Past => {}
    }
}

/// L'heure telle qu'elle se rouvre dans le champ.
pub fn at_text(node: &EditNode) -> String {
    node.task
        .power_off
        .at
        .map(|at| power::format_at(at, lang()))
        .unwrap_or_default()
}

/// Changement de type. Vers une extinction, un nœud sans lien ni heure part après la fusion, pour
/// rester valide. Vers un autre type, l'extinction est remise à zéro.
pub fn kind_changed(node: &mut EditNode) {
    if node.task.kind == NodeKind::Shutdown {
        let bare = node.task.depends.is_empty() && node.task.power_off.at.is_none();
        if bare {
            node.task.power_off.after_merge = true;
        }
    } else {
        node.task.power_off = PowerOff::default();
    }
}

impl NodeForm {
    /// Champs propres à l'extinction, après l'objectif.
    pub(super) fn shutdown_fields(
        &self,
        node: &EditNode,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        let now = Local::now().naive_local();
        let typed = self
            .inputs
            .iter()
            .find(|(field, _)| *field == Field::At)
            .map(|(_, input)| input.read(cx).value())
            .unwrap_or_default();
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let note = match at_status(&typed, now) {
            AtStatus::Empty => None,
            AtStatus::Understood(at) => {
                let date = power::format_at(at, lang());
                let text = t_with(
                    "orchestrator.form.shutdown.understood",
                    &[("date", date.as_str())],
                );
                Some(div().text_xs().text_color(muted).child(text))
            }
            AtStatus::Unreadable => Some(
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(t("orchestrator.form.shutdown.unreadable")),
            ),
            AtStatus::Past => Some(
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(t("orchestrator.form.shutdown.past")),
            ),
        };
        let at = v_flex()
            .gap_1()
            .children(self.input(Field::At))
            .children(note);

        let wait = node.task.power_off.after_merge;
        let shown = if wait {
            t("orchestrator.form.shutdown.mergeWait")
        } else {
            t("orchestrator.form.shutdown.mergeSkip")
        };
        let options = vec![
            (
                t("orchestrator.form.shutdown.mergeWait"),
                Pick::AfterMerge(true),
            ),
            (
                t("orchestrator.form.shutdown.mergeSkip"),
                Pick::AfterMerge(false),
            ),
        ];
        let merge = Self::menu("form-fusion", shown, None, options, cx);

        let open = self.help_open;
        let toggle = Button::new("form-aide-extinction")
            .ghost()
            .xsmall()
            .label(t(if open {
                "orchestrator.form.shutdown.helpLess"
            } else {
                "orchestrator.form.shutdown.helpMore"
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.help_open = !this.help_open;
                cx.notify();
            }));
        let help = v_flex()
            .gap_1()
            .text_xs()
            .text_color(muted)
            .child(t("orchestrator.form.shutdown.help"))
            .when(open, |help| {
                help.child(t("orchestrator.form.shutdown.helpDetail"))
            })
            .child(h_flex().child(toggle));
        vec![
            labelled(t("orchestrator.form.shutdown.at"), at, None, cx),
            labelled(t("orchestrator.form.shutdown.merge"), merge, None, cx),
            help,
        ]
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use ideuh_core::graph_model::edit::blank_node;

    use super::*;
    use crate::ui::node::form::apply_pick;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 31)
            .unwrap()
            .and_hms_opt(22, 0, 0)
            .unwrap()
    }

    fn at(text: &str) -> NaiveDateTime {
        power::parse_at(text, now()).unwrap()
    }

    fn shutdown() -> EditNode {
        blank_node(NodeKind::Shutdown, "off", "Nuit", None, "")
    }

    #[test]
    fn a_readable_time_is_saved() {
        let mut node = shutdown();
        write_at(&mut node, "23:30", now());
        assert_eq!(node.task.power_off.at, Some(at("23:30")));
        write_at(&mut node, "31/12/2026 23:45", now());
        assert_eq!(
            node.task.power_off.at,
            NaiveDate::from_ymd_opt(2026, 12, 31).and_then(|d| d.and_hms_opt(23, 45, 0))
        );
        write_at(&mut node, "2026-12-31 23:50", now());
        assert_eq!(
            node.task.power_off.at,
            NaiveDate::from_ymd_opt(2026, 12, 31).and_then(|d| d.and_hms_opt(23, 50, 0))
        );
    }

    #[test]
    fn an_unreadable_or_past_time_keeps_the_previous_one() {
        let mut node = shutdown();
        write_at(&mut node, "23:30", now());
        let kept = node.task.power_off.at;
        for text in ["ce soir", "25:00", "31/12/2026 10:00"] {
            write_at(&mut node, text, now());
            assert_eq!(node.task.power_off.at, kept, "{text}");
        }
        assert_eq!(at_status("ce soir", now()), AtStatus::Unreadable);
        assert_eq!(at_status("31/12/2026 10:00", now()), AtStatus::Past);
        assert!(matches!(at_status("23:30", now()), AtStatus::Understood(_)));
    }

    #[test]
    fn an_empty_field_clears_the_time() {
        let mut node = shutdown();
        write_at(&mut node, "23:30", now());
        write_at(&mut node, "   ", now());
        assert_eq!(node.task.power_off.at, None);
        assert_eq!(at_status("  ", now()), AtStatus::Empty);
    }

    #[test]
    fn changing_the_kind_both_ways() {
        let mut node = blank_node(NodeKind::Agent, "a", "A", None, "");
        apply_pick(&Pick::Kind(NodeKind::Shutdown), &mut node);
        assert!(
            node.task.power_off.after_merge,
            "sans lien ni heure : après la fusion"
        );

        apply_pick(&Pick::Kind(NodeKind::Agent), &mut node);
        node.task.depends = vec!["b".into()];
        apply_pick(&Pick::Kind(NodeKind::Shutdown), &mut node);
        assert!(
            !node.task.power_off.after_merge,
            "un lien : pas de fusion posée"
        );

        let mut timed = shutdown();
        timed.task.kind = NodeKind::Agent;
        timed.task.power_off = PowerOff {
            at: Some(at("23:30")),
            after_merge: false,
        };
        apply_pick(&Pick::Kind(NodeKind::Shutdown), &mut timed);
        assert!(
            !timed.task.power_off.after_merge,
            "une heure : pas de fusion posée"
        );

        apply_pick(&Pick::Kind(NodeKind::Human), &mut timed);
        assert!(timed.task.power_off.is_default());
        apply_pick(&Pick::AfterMerge(true), &mut timed);
        assert!(timed.task.power_off.after_merge);
    }
}

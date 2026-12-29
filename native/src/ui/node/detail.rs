//! Onglet « Détail » : la décision attendue (points de relecture numérotés, consigne, actions),
//! puis la description du nœud.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, Textarea};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::orchestrator::{LockMode, NodeKind, NodeState};
use ideuh_core::reviewer::Severity;

use super::actions::{ActionNode, NodeActionId, TalkMode, decision_actions, has_report, talk_mode};
use super::fix::{FindingChoice, FixMode, fix_mode};
use super::{NodeData, NodePanel};
use crate::ui::i18n::{t, t_with};

/// Aide de la décision, selon le type de nœud.
fn help(data: &NodeData) -> Option<&'static str> {
    let node = &data.node;
    Some(match (node.state, node.kind) {
        (NodeState::Failed, _) => "orchestrator.help.failed",
        (NodeState::Blocked, NodeKind::Review)
            if node.review.as_ref().is_some_and(|r| !r.findings.is_empty()) =>
        {
            "orchestrator.help.review"
        }
        (NodeState::Blocked, NodeKind::Check | NodeKind::Test | NodeKind::Shell) => {
            "orchestrator.help.check"
        }
        (NodeState::Blocked, NodeKind::Agent) => "orchestrator.help.agent",
        (NodeState::Blocked, NodeKind::Approval) => "orchestrator.help.approval",
        (NodeState::Blocked, NodeKind::Human) => "orchestrator.help.human",
        (NodeState::Blocked, _) => "orchestrator.help.other",
        _ => return None,
    })
}

fn section(title: SharedString, cx: &Context<NodePanel>) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(muted).child(title))
}

fn list<'a>(
    key: &str,
    items: impl ExactSizeIterator<Item = &'a String>,
    cx: &Context<NodePanel>,
) -> Option<gpui::Div> {
    (items.len() > 0).then(|| {
        let title = format!("{} ({})", t(key), items.len());
        section(title.into(), cx).children(items.map(|item| div().child(item.clone())))
    })
}

impl NodePanel {
    pub(super) fn detail(&mut self, data: &NodeData, cx: &mut Context<Self>) -> AnyElement {
        let node = &data.node;
        let goal_open = self.goal_open;
        let goal = node.goal.clone();
        let copied = goal.clone();
        let copy = Button::new("copier-consigne")
            .ghost()
            .xsmall()
            .label(t("orchestrator.detail.copyGoal"))
            .on_click(cx.listener(move |_, _, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                let note = Notification::info(t("orchestrator.detail.goalCopied"));
                window.push_notification(note, cx);
            }));
        let goal = (!goal.is_empty()).then(|| {
            section(t("orchestrator.detail.goal"), cx)
                .child(
                    div()
                        .id("consigne")
                        .cursor_pointer()
                        .when(!goal_open, |goal| goal.line_clamp(6))
                        .child(SharedString::from(goal))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goal_open = !this.goal_open;
                            cx.notify();
                        })),
                )
                .child(h_flex().child(copy))
        });
        let text = |key: &str, value: &Option<String>| {
            let value = value.clone().filter(|v| !v.trim().is_empty())?;
            let family = cx.theme().mono_font_family.clone();
            Some(
                section(t(key), cx).child(
                    div()
                        .text_xs()
                        .font_family(family)
                        .child(SharedString::from(value)),
                ),
            )
        };
        let command = text("orchestrator.detail.command", &node.command);
        let output = text("orchestrator.detail.output", &node.output);
        let dismissed = (node.kind == NodeKind::Review && !data.dismissed.is_empty()).then(|| {
            section(t("orchestrator.panel.dismissed"), cx).children(data.dismissed.iter().map(
                |d| {
                    let values = [
                        ("title", d.title.as_str()),
                        ("file", &d.file),
                        ("reason", d.reason.trim()),
                    ];
                    let key = if d.reason.trim().is_empty() {
                        "native.node.dismissed"
                    } else {
                        "native.node.dismissedReason"
                    };
                    div().child(t_with(key, &values))
                },
            ))
        });
        let locks: Vec<String> = node
            .locks
            .iter()
            .map(|lock| {
                let mode = match lock.mode {
                    LockMode::Exclusive => "exclusive",
                    LockMode::Shared => "shared",
                };
                format!(
                    "{} · {}",
                    lock.pattern,
                    t(&format!("orchestrator.lock.{mode}"))
                )
            })
            .collect();
        v_flex()
            .id("detail-noeud")
            .size_full()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .children(self.decision(data, cx))
            .children(goal)
            .children(command)
            .children(output)
            .children(dismissed)
            .children(list(
                "orchestrator.detail.acceptance",
                node.acceptance.iter(),
                cx,
            ))
            .children(list("orchestrator.detail.checks", node.checks.iter(), cx))
            .children(list("orchestrator.detail.depends", node.depends.iter(), cx))
            .children(list("orchestrator.detail.paths", node.paths.iter(), cx))
            .children(list(
                "orchestrator.detail.readOnlyPaths",
                node.read_only_paths.iter(),
                cx,
            ))
            .children(list("orchestrator.detail.locks", locks.iter(), cx))
            .into_any_element()
    }

    /// Points de la relecture : corriger, écarter (avec une raison) ou laisser.
    fn findings(&self, data: &NodeData, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let findings = data.node.review.as_ref().map(|r| r.findings.clone());
        let findings = findings.unwrap_or_default();
        findings
            .into_iter()
            .enumerate()
            .map(|(index, finding)| {
                let picked = self.choices.picked.get(index).copied();
                let theme = cx.theme();
                let (severity, color) = match finding.severity {
                    Severity::Blocker => ("native.node.severity.blocker", theme.danger),
                    Severity::Major => ("native.node.severity.major", theme.warning),
                    Severity::Minor => ("native.node.severity.minor", theme.muted_foreground),
                    Severity::External => ("orchestrator.fix.external", theme.muted_foreground),
                };
                let (border, muted) = (theme.border, theme.muted_foreground);
                let at = match finding.line {
                    Some(line) => format!("{}:{line}", finding.file),
                    None => finding.file.clone(),
                };
                let number = (index + 1).to_string();
                let choices = [
                    (FindingChoice::Fix, "corriger", "fix"),
                    (FindingChoice::Dismiss, "ecarter", "dismiss"),
                    (FindingChoice::Leave, "laisser", "leave"),
                ]
                .map(|(choice, id, key)| {
                    Button::new(SharedString::from(format!("{id}-{index}")))
                        .xsmall()
                        .outline()
                        .label(t(&format!("orchestrator.fix.choice.{key}")))
                        .selected(picked == Some(choice))
                        .disabled(data.read_only)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose(index, choice, cx);
                        }))
                });
                let reason = self.choices.reasons.get(index);
                let reason = reason.filter(|_| picked == Some(FindingChoice::Dismiss));
                v_flex()
                    .gap_1()
                    .p_2()
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(div().flex_none().child(format!("{number}.")))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(color)
                                    .child(t(severity)),
                            )
                            .child(div().flex_1().min_w_0().child(finding.title.clone())),
                    )
                    .child(div().text_xs().text_color(muted).child(at))
                    .child(div().text_xs().child(finding.detail.clone()))
                    .child(h_flex().gap_1().children(choices))
                    .children(reason.map(|reason| Input::new(reason).small()))
            })
            .collect()
    }

    /// Nœud qui attend l'utilisateur : ce qu'il peut faire, expliqué.
    fn decision(&self, data: &NodeData, cx: &mut Context<Self>) -> Option<gpui::Div> {
        use NodeActionId as A;
        let node = &data.node;
        let action_node = ActionNode::of(node);
        if talk_mode(action_node) == TalkMode::Busy {
            let muted = cx.theme().muted_foreground;
            return Some(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t("native.node.busy")),
            );
        }
        if !action_node.waiting() {
            return None;
        }
        let actions = decision_actions(action_node, data.run_open);
        let findings = if node.state == NodeState::Blocked && node.kind == NodeKind::Review {
            self.findings(data, cx)
        } else {
            Vec::new()
        };
        let request = self.request(cx);
        let mode = fix_mode(&request, has_report(action_node));
        let kind = node.kind;
        let buttons = actions.iter().map(|&action| {
            let (id, label, hint): (&str, SharedString, Option<&str>) = match action {
                A::Fix => {
                    let label = match mode {
                        FixMode::Rerun if kind == NodeKind::Review => {
                            t("orchestrator.fix.validate")
                        }
                        FixMode::Rerun => t("orchestrator.fix.rerun"),
                        _ if kind == NodeKind::Review => {
                            let count = request.findings.len().to_string();
                            t_with("orchestrator.fix.fixCount", &[("count", &count)])
                        }
                        _ => t("orchestrator.fix.fix"),
                    };
                    ("action-corriger", label, Some("orchestrator.fix.fixHint"))
                }
                A::Instruct => (
                    "action-consigne",
                    t("orchestrator.fix.send"),
                    Some("orchestrator.fix.sendHint"),
                ),
                A::Done => ("action-fait", t("orchestrator.node.done"), None),
                A::Approve => ("action-valider", t("orchestrator.node.approve"), None),
                A::SeeChanges => (
                    "action-changements",
                    t("orchestrator.node.seeChanges"),
                    None,
                ),
                A::Reject => (
                    "action-refuser",
                    t("native.node.reject"),
                    Some("native.node.rejectHint"),
                ),
                A::Retry if kind == NodeKind::Agent && !action_node.climb_pending => (
                    "action-relancer",
                    t("orchestrator.node.recheck"),
                    Some("orchestrator.node.recheckHint"),
                ),
                A::Retry => (
                    "action-relancer",
                    t("orchestrator.node.retry"),
                    Some("orchestrator.node.retryHint"),
                ),
                A::Reset => (
                    "action-zero",
                    t("orchestrator.node.reset"),
                    Some("orchestrator.node.resetHint"),
                ),
                A::MarkDone => (
                    "action-tel-quel",
                    t("orchestrator.node.markDone"),
                    Some("orchestrator.node.doneHint"),
                ),
                A::CancelClimb => (
                    "action-montee",
                    t("orchestrator.node.cancelClimb"),
                    Some("orchestrator.node.cancelClimbHint"),
                ),
                _ => (
                    "action-ignorer",
                    t("orchestrator.node.skip"),
                    Some("orchestrator.node.skipHint"),
                ),
            };
            let empty = match action {
                A::Fix => mode == FixMode::Nothing,
                A::Instruct => request.instruction.is_empty(),
                _ => false,
            };
            let button = Button::new(id)
                .small()
                .label(label)
                .disabled(self.busy || empty || (data.read_only && action != A::SeeChanges))
                .on_click(cx.listener(move |this, _, window, cx| this.act(action, window, cx)));
            let button = match hint {
                Some(hint) => button.tooltip(t(hint)),
                None => button,
            };
            if matches!(action, A::Fix | A::Instruct | A::Done) {
                button.primary()
            } else {
                button
            }
        });
        let buttons: Vec<Button> = buttons.collect();
        let writes = actions.contains(&A::Fix) || actions.contains(&A::Instruct);
        let muted = cx.theme().muted_foreground;
        Some(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t("orchestrator.help.title")),
                )
                .children(help(data).map(|key| div().text_xs().text_color(muted).child(t(key))))
                .children(findings)
                .when(writes, |decision| {
                    decision.child(Textarea::new(&self.instruction).small().h(gpui::px(72.)))
                })
                .child(h_flex().flex_wrap().gap_2().children(buttons)),
        )
    }
}

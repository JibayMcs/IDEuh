//! Onglet « Détail » : la consigne, les changements et la décision attendue d'abord, puis les points
//! de relecture et la description du nœud, qui défilent.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, Textarea};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt, h_flex, v_flex,
};
use ideuh_core::graph_model::layout::MERGE;
use ideuh_core::orchestrator::{LockMode, NodeKind, NodeState};
use ideuh_core::reviewer::Severity;

use super::actions::{
    ActionNode, Arranged, NodeActionId, TalkMode, arrange, has_report, talk_mode,
};
use super::fix::{FindingChoice, FixMode, fix_mode};
use super::form::depends_on;
use super::work_diff::Work;
use super::{NodeData, NodePanel};
use crate::ui::graph::shutdown_when;
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::state_style;
use crate::ui::style::{SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS};

/// Lignes d'une consigne repliée.
const GOAL_LINES: usize = 5;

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

/// Une ligne « nom : valeur ».
fn fact(name: SharedString, value: SharedString, cx: &Context<NodePanel>) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .justify_between()
        .gap(SPACE_MD)
        .child(div().flex_none().text_color(muted).child(name))
        .child(div().min_w_0().truncate().child(value))
}

/// Pourquoi les boutons qui suivent sont grisés.
pub(super) fn refused(key: &str, cx: &Context<NodePanel>) -> gpui::Div {
    h_flex()
        .items_start()
        .gap(SPACE_SM)
        .text_xs()
        .child(
            Icon::new(IconName::LockKeyhole)
                .small()
                .text_color(cx.theme().warning),
        )
        .child(div().flex_1().min_w_0().child(t(key)))
}

/// Consigne trop longue pour tenir repliée.
fn is_long(goal: &str) -> bool {
    goal.lines().count() > GOAL_LINES || goal.chars().count() > 40 * GOAL_LINES
}

impl NodePanel {
    pub(super) fn detail(&mut self, data: &NodeData, cx: &mut Context<Self>) -> AnyElement {
        let node = &data.node;
        let waiting = ActionNode::of(node).waiting();
        let when = shutdown_when(node)
            .map(|when| section(t("orchestrator.detail.shutdown"), cx).child(when));
        let goal = self.goal(data, cx);
        self.decision_at = usize::from(goal.is_some());
        let changes = data.work().map(|_| {
            Button::new("voir-changements")
                .outline()
                .w_full()
                .icon(IconName::FileDiff)
                .label(t("native.node.changes"))
                .tooltip(t("native.node.changesHint"))
                .on_click(cx.listener(|this, _, _, cx| this.see_changes(cx)))
        });
        let decision = self.decision(data, cx);
        let block = (changes.is_some() || decision.is_some()).then(|| {
            let changes = changes.map(|button| {
                let place = div().debug_selector(|| "voir-changements".into());
                place.child(button)
            });
            v_flex()
                .flex_none()
                .gap(SPACE_SM)
                .debug_selector(|| "decision-noeud".into())
                .track_focus(&self.decision_focus)
                .children(changes)
                .children(decision)
        });
        let findings = if node.state == NodeState::Blocked && node.kind == NodeKind::Review {
            self.findings(data, cx)
        } else {
            Vec::new()
        };
        let help = help(data).map(|key| {
            let muted = cx.theme().muted_foreground;
            section(t("orchestrator.help.title"), cx)
                .child(div().text_xs().text_color(muted).child(t(key)))
        });
        // Une décision montre déjà le message au-dessus de ses boutons.
        let message = node.message.clone().filter(|_| !waiting);
        let message = message.map(|message| {
            section(t("native.node.message"), cx).child(SharedString::from(message))
        });
        let agent = matches!(
            node.kind,
            NodeKind::Agent | NodeKind::Explore | NodeKind::Review
        );
        let facts = agent.then(|| {
            let assistant = node.executor_in(&data.config).assistant();
            let executor = assistant.name().to_string();
            let model = node.agent_model(&data.config);
            let model = model.unwrap_or_else(|| t("orchestrator.executor.defaultModel").into());
            v_flex()
                .gap(SPACE_XS)
                .child(fact(t("orchestrator.executor.label"), executor.into(), cx))
                .child(fact(t("orchestrator.form.model"), model.into(), cx))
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
            .gap(SPACE_LG)
            .p(SPACE_LG)
            // Ce qu'il faut savoir et faire d'abord ; le reste défile dessous.
            .children(goal)
            .children(when)
            .children(block)
            .children(self.review(data, cx))
            .children(findings)
            .children(help)
            .children(message)
            .children(facts)
            .children(command)
            .children(output)
            .children(dismissed)
            .children(list(
                "orchestrator.detail.acceptance",
                node.acceptance.iter(),
                cx,
            ))
            .children(list("orchestrator.detail.checks", node.checks.iter(), cx))
            .children(self.depends(data, cx))
            .children(list("orchestrator.detail.paths", node.paths.iter(), cx))
            .children(list(
                "orchestrator.detail.readOnlyPaths",
                node.read_only_paths.iter(),
                cx,
            ))
            .children(list("orchestrator.detail.locks", locks.iter(), cx))
            .into_any_element()
    }

    /// La consigne, repliée au-delà de quelques lignes.
    fn goal(&self, data: &NodeData, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let goal = data.node.goal.clone();
        if goal.trim().is_empty() {
            return None;
        }
        let (open, long, copied) = (self.goal_open, is_long(&goal), goal.clone());
        let unfold = long.then(|| {
            Button::new("deplier-consigne")
                .ghost()
                .xsmall()
                .label(t(if open {
                    "native.node.goalLess"
                } else {
                    "native.node.goalMore"
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.goal_open = !this.goal_open;
                    cx.notify();
                }))
        });
        let edit = data.can_edit.then(|| {
            Button::new("modifier-consigne")
                .ghost()
                .xsmall()
                .icon(IconName::Pencil)
                .label(t("orchestrator.edit"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.view.update(cx, |view, cx| view.set_editing(true, cx));
                }))
        });
        let copy = Button::new("copier-consigne")
            .ghost()
            .xsmall()
            .icon(IconName::Copy)
            .label(t("orchestrator.detail.copyGoal"))
            .on_click(cx.listener(move |_, _, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                let note = Notification::info(t("orchestrator.detail.goalCopied"));
                window.push_notification(note, cx);
            }));
        Some(
            section(t("orchestrator.detail.goal"), cx)
                .flex_none()
                .child(
                    div()
                        .debug_selector(|| "consigne-noeud".into())
                        .when(long && !open, |goal| goal.line_clamp(GOAL_LINES))
                        .child(SharedString::from(goal)),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(SPACE_XS)
                        .children(unfold)
                        .children(edit)
                        .child(copy),
                ),
        )
    }

    /// Nœuds dont celui-ci dépend, avec leur état ; un clic y mène.
    /// Ce qu'une validation doit examiner : fichiers, lignes et branche du run. Ce qui n'est pas
    /// (encore) lu s'affiche « ? », sans valeur inventée.
    fn review(&self, data: &NodeData, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if data.node.kind != NodeKind::Approval || !matches!(data.work(), Some(Work::Run(_))) {
            return None;
        }
        let theme = cx.theme();
        let (success, danger, muted) = (theme.success, theme.danger, theme.muted_foreground);
        let known = self.review.as_ref();
        let files = match known.and_then(|review| review.files) {
            Some(count) => t_count(
                "native.node.reviewFiles",
                i64::try_from(count).unwrap_or(0),
                &[],
            ),
            None => "?".into(),
        };
        let number = |value: Option<usize>, sign: &str, color| {
            let (text, color) = match value {
                Some(value) => (format!("{sign}{value}"), color),
                None => ("?".to_string(), muted),
            };
            div().text_color(color).child(text)
        };
        let lines = h_flex()
            .gap_2()
            .child(number(known.and_then(|r| r.additions), "+", success))
            .child(number(known.and_then(|r| r.deletions), "-", danger));
        let branch = known.map_or_else(|| "?".to_string(), |review| review.branch.clone());
        let rows = v_flex()
            .gap_1()
            .child(div().child(files))
            .child(lines)
            .child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .child(Icon::new(IconName::GitBranch).small().text_color(muted))
                    .child(div().min_w_0().truncate().child(branch)),
            );
        Some(section(t("native.node.review"), cx).child(rows))
    }

    fn depends(&self, data: &NodeData, cx: &mut Context<Self>) -> Option<gpui::Div> {
        // La fusion n'est pas un nœud : son nom, sans état ni saut.
        let merge = depends_on(&data.node.task).iter().any(|id| id == MERGE);
        if data.depends.is_empty() && !merge {
            return None;
        }
        let merge = merge.then(|| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .gap(SPACE_XS)
                .child(Icon::new(IconName::GitMerge).small().text_color(muted))
                .child(t("orchestrator.merge"))
        });
        let rows = data.depends.iter().enumerate().map(|(index, depend)| {
            let (label, icon) = match &depend.known {
                Some((title, state)) if !title.trim().is_empty() => {
                    (title.clone(), Some(state_style::node(*state)))
                }
                Some((_, state)) => (depend.id.clone().into(), Some(state_style::node(*state))),
                None => (depend.id.clone().into(), None),
            };
            let id = depend.id.clone();
            Button::new(("dependance", index))
                .ghost()
                .small()
                .max_w_full()
                .when_some(icon, |button, state| {
                    button.icon(state.icon(cx)).tooltip(state.label())
                })
                .label(label)
                .disabled(depend.known.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.view.update(cx, |view, cx| view.reveal(&id, cx));
                }))
        });
        // Dans une ligne : un bouton étiré centrerait son texte.
        let rows: Vec<_> = rows.map(|button| h_flex().child(button)).collect();
        let title = t("orchestrator.detail.depends");
        Some(section(title, cx).children(merge).children(rows))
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
        let Arranged {
            main, others, rare, ..
        } = arrange(action_node, data.run_open);
        let request = self.request(cx);
        let mode = fix_mode(&request, has_report(action_node));
        let words = Words {
            kind: node.kind,
            climb: action_node.climb_pending,
            mode,
            findings: request.findings.len(),
        };
        // Lecture seule, nœud pas appliqué ou action déjà en route : rien ne part.
        let refusal = data.refusal();
        let blocked = data.busy || refusal.is_some();
        let instruction = !request.instruction.is_empty();
        let ready = move |action| {
            !blocked
                && match action {
                    A::Fix => mode != FixMode::Nothing,
                    A::Instruct => instruction,
                    _ => true,
                }
        };
        let button = |action: A| {
            let (id, label, hint) = words.of(action);
            Button::new(id)
                .flex_1()
                .label(label)
                .when_some(hint, |button, hint| button.tooltip(t(hint)))
                .disabled(!ready(action))
                .on_click(cx.listener(move |this, _, window, cx| this.act(action, window, cx)))
        };
        let writes = [main]
            .into_iter()
            .flatten()
            .chain(others.iter().copied())
            .any(|action| matches!(action, A::Fix | A::Instruct));
        let main = main.map(|action| button(action).primary());
        let others: Vec<Button> = others.iter().map(|a| button(*a).outline()).collect();
        let panel = cx.weak_entity();
        let more = (!rare.is_empty()).then(|| {
            Button::new("autres-decisions")
                .outline()
                .icon(IconName::Ellipsis)
                .tooltip(t("native.node.more"))
                .disabled(blocked)
                .dropdown_menu(move |menu, _, _| {
                    rare.iter().fold(menu, |menu, &action| {
                        let panel = panel.clone();
                        let (_, label, _) = words.of(action);
                        menu.item(PopupMenuItem::new(label).disabled(!ready(action)).on_click(
                            move |_, window, cx| {
                                let _ = panel.update(cx, |this, cx| this.act(action, window, cx));
                            },
                        ))
                    })
                })
        });
        let theme = cx.theme();
        let message = node.message.clone().filter(|text| !text.trim().is_empty());
        let message = message.map(|message| {
            div()
                .id("message-noeud")
                .max_h(px(72.))
                .overflow_y_scroll()
                .px(SPACE_SM)
                .py(SPACE_XS)
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_xs()
                .child(SharedString::from(message))
        });
        Some(
            v_flex()
                .gap(SPACE_SM)
                .children(message)
                .children(refusal.map(|key| refused(key, cx)))
                .when(writes, |decision| {
                    decision.child(Textarea::new(&self.instruction).small().h(px(60.)))
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(SPACE_SM)
                        .children(main)
                        .children(others)
                        .children(more),
                ),
        )
    }
}

/// Ce dont dépendent les mots des décisions.
#[derive(Clone, Copy)]
struct Words {
    kind: NodeKind,
    /// Une montée attend un accord.
    climb: bool,
    mode: FixMode,
    /// Points de relecture à corriger.
    findings: usize,
}

impl Words {
    /// Identifiant, texte et infobulle d'une décision.
    fn of(self, action: NodeActionId) -> (&'static str, SharedString, Option<&'static str>) {
        use NodeActionId as A;
        let review = self.kind == NodeKind::Review;
        match action {
            A::Fix => {
                let label = match self.mode {
                    FixMode::Rerun if review => t("orchestrator.fix.validate"),
                    FixMode::Rerun => t("orchestrator.fix.rerun"),
                    _ if review => {
                        let count = self.findings.to_string();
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
            A::Reject => (
                "action-refuser",
                t("native.node.reject"),
                Some("native.node.rejectHint"),
            ),
            A::Retry if self.kind == NodeKind::Agent && !self.climb => (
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Consigne d'un caractère, et consigne plus haute que le panneau.
    #[test]
    fn only_a_long_goal_is_folded() {
        assert!(!is_long("x"));
        assert!(!is_long("Définir les types manipulés par l'API."));
        assert!(is_long(&"une étape\n".repeat(30)));
        assert!(is_long(&"mot ".repeat(200)));
    }
}

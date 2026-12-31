//! Onglets « Conversation » (journal de l'agent), « Vérifications » (sortie des gates) et
//! « Fichiers » (diff de la tâche).

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};
use gpui_component::diff::Diff;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use ideuh_core::orchestrator::{NodeKind, VerifyMode};
use ideuh_core::scheduler::ChatEntry;

use super::live::{LiveGate, LivePhase};
use super::{Files, NodeData, NodePanel};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::markdown;

/// Étapes et messages gardés à l'écran (les plus récents).
const SHOWN_PHASES: usize = 8;
const SHOWN_MESSAGES: usize = 150;
/// Fin de la sortie d'une gate, et d'un paramètre ou résultat d'outil.
const OUTPUT_LINES: usize = 80;

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// `m:ss`.
fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Heure locale d'une étape, `hh:mm:ss` ; rien si le journal ne la donne pas.
fn time_of_day(ms: u64) -> Option<String> {
    let at = chrono::DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)?;
    (ms > 0).then(|| {
        at.with_timezone(&chrono::Local)
            .format("%H:%M:%S")
            .to_string()
    })
}

/// Processus de la gate (PID, scope ou groupe) et état de son nettoyage.
fn process_title(gate: &LiveGate) -> Option<String> {
    let pid = gate.pid?.to_string();
    let place = match &gate.scope {
        Some(scope) => t_with(
            "orchestrator.checks.scope",
            &[("pid", &pid), ("scope", scope)],
        ),
        None => t_with("orchestrator.checks.group", &[("pid", &pid)]),
    };
    Some(match gate.cleanup_confirmed {
        None => place.to_string(),
        Some(true) => format!("{place}\n{}", t("orchestrator.checks.cleaned")),
        Some(false) => format!("{place}\n{}", t("orchestrator.checks.notCleaned")),
    })
}

/// Sortie dépliée d'office quand la gate tourne ou a échoué ; un clic inverse ce choix.
fn output_open(gate: &LiveGate, running: bool, toggled: bool) -> bool {
    (running || gate.passed == Some(false)) != toggled
}

fn block(text: String, cx: &Context<NodePanel>) -> gpui::Div {
    let theme = cx.theme();
    div()
        .p_2()
        .rounded_md()
        .bg(theme.muted)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .child(SharedString::from(text))
}

fn phase_label(kind: &str) -> SharedString {
    let (kind, branch) = kind.split_once(':').unwrap_or((kind, ""));
    t_with(
        &format!("orchestrator.checks.phase.{kind}"),
        &[("branch", branch)],
    )
}

impl NodePanel {
    fn message(&self, entry: &ChatEntry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        match entry.kind.as_str() {
            "start" => {
                let model = if entry.text.is_empty() {
                    "?"
                } else {
                    &entry.text
                };
                let text = t_with("orchestrator.chat.turn", &[("model", model)]);
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(text)
                    .into_any_element()
            }
            "tool" => {
                let seq = entry.seq;
                let open = self.unfolded.contains(&seq);
                let pending = entry.output.is_none();
                let name = entry.tool.clone().unwrap_or_else(|| "?".into());
                let detail = entry.text.replacen(&name, "", 1).trim().to_string();
                let color = if entry.failed { theme.danger } else { muted };
                let head = h_flex()
                    .id(("outil", seq))
                    .gap_2()
                    .cursor_pointer()
                    .text_xs()
                    .child(Icon::new(IconName::Terminal).xsmall().text_color(color))
                    .child(div().flex_none().text_color(color).child(name))
                    .child(div().flex_1().min_w_0().truncate().child(detail))
                    .when(pending, |row| row.child(Spinner::new().xsmall()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.unfolded.remove(&seq) {
                            this.unfolded.insert(seq);
                        }
                        cx.notify();
                    }));
                let io = |text: &Option<String>| {
                    let text = text.clone().filter(|_| open)?;
                    Some(block(tail(&text, OUTPUT_LINES), cx))
                };
                v_flex()
                    .gap_1()
                    .child(head)
                    .children(io(&entry.input))
                    .children(io(&entry.output))
                    .into_any_element()
            }
            "result" | "error" => {
                let failed = entry.kind == "error";
                let key = if failed {
                    "orchestrator.chat.failed"
                } else {
                    "orchestrator.chat.done"
                };
                let color = if failed { theme.danger } else { muted };
                let head = match &entry.output {
                    Some(output) => format!("{} · {output}", t(key)),
                    None => t(key).to_string(),
                };
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(color).child(head))
                    .child(self.formatted(entry, cx))
                    .into_any_element()
            }
            _ => self.formatted(entry, cx).into_any_element(),
        }
    }

    /// Texte d'un message : gras, italique, code, liens, listes et blocs de code.
    fn formatted(&self, entry: &ChatEntry, cx: &Context<Self>) -> impl IntoElement + use<> {
        let text = self.texts.get(&entry.seq).cloned().unwrap_or_default();
        markdown::message(("message", entry.seq), text, &self.workspace, cx)
    }

    pub(super) fn journal(&mut self, data: &NodeData, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let goal = section_text(t("orchestrator.chat.goal"), data.node.goal.clone(), cx);
        let hidden = self.chat.len().saturating_sub(SHOWN_MESSAGES);
        let messages: Vec<AnyElement> = self.chat[hidden..]
            .iter()
            .map(|entry| self.message(entry, cx))
            .collect();
        let empty = messages.is_empty();
        v_flex()
            .id("journal-noeud")
            .size_full()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .gap_2()
            .p_3()
            .child(goal)
            .when(empty, |chat| {
                chat.child(div().text_color(muted).child(t("orchestrator.chat.empty")))
            })
            .children(messages)
            .into_any_element()
    }

    fn gate(
        &self,
        key: usize,
        gate: &LiveGate,
        running: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let failed = gate.passed == Some(false);
        let icon = if running {
            Spinner::new().xsmall().into_any_element()
        } else if gate.passed == Some(true) {
            Icon::new(IconName::Check)
                .xsmall()
                .text_color(theme.success)
                .into_any_element()
        } else {
            // Interrompue (sans résultat) : ni réussie ni en échec.
            Icon::new(IconName::CircleX)
                .xsmall()
                .text_color(if failed { theme.danger } else { muted })
                .into_any_element()
        };
        let duration = match gate.ms {
            Some(ms) => clock(ms / 1000),
            None if running => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                clock(
                    now.map_or(0, |d| d.as_secs())
                        .saturating_sub(gate.start / 1000),
                )
            }
            None => t("orchestrator.checks.interrupted").to_string(),
        };
        let cause = gate
            .cause
            .as_deref()
            .filter(|cause| !matches!(*cause, "passed" | "failed"))
            .map(|cause| t(&format!("tasks.verify.cause.{cause}")));
        let code = gate
            .code
            .filter(|_| failed)
            .map(|code| t_with("orchestrator.checks.code", &[("code", &code.to_string())]));
        let output = gate.error.clone().unwrap_or_else(|| gate.output.clone());
        let id = (gate.start, gate.name.clone());
        let open = output_open(gate, running, self.toggled.contains(&id));
        let output = (!output.is_empty() && open).then(|| tail(&output, OUTPUT_LINES));
        let process = process_title(gate);
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .id(("gate", key))
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.toggled.remove(&id) {
                            this.toggled.insert(id.clone());
                        }
                        cx.notify();
                    }))
                    .child(icon)
                    .child(div().flex_none().child(gate.name.clone()))
                    .child(
                        div()
                            .id(("commande", key))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(gate.command.clone())
                            .when_some(process, |command, text| {
                                command.tooltip(move |window, cx| {
                                    Tooltip::new(text.clone()).build(window, cx)
                                })
                            }),
                    )
                    .children(cause.map(|c| div().text_xs().text_color(theme.warning).child(c)))
                    .children(code.map(|c| div().text_xs().text_color(muted).child(c)))
                    .child(div().text_xs().text_color(muted).child(duration)),
            )
            .children(output.map(|output| block(output, cx)))
    }

    fn phase(
        &self,
        rank: usize,
        phase: &LivePhase,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        let notes = phase.notes.iter().map(|note| {
            let resource = note.resource.as_deref().unwrap_or_default();
            let values = [
                ("gate", note.gate.as_deref().unwrap_or_default()),
                ("resource", resource),
                ("holders", resource),
            ];
            let text = t_with(&format!("orchestrator.checks.note.{}", note.kind), &values);
            let detail = note.detail.clone().map(|detail| block(detail, cx));
            v_flex()
                .gap_1()
                .text_xs()
                .child(div().text_color(muted).child(text))
                .children(detail)
        });
        let notes: Vec<gpui::Div> = notes.collect();
        let last = phase.gates.len();
        let gates: Vec<gpui::Div> = phase
            .gates
            .iter()
            .enumerate()
            .map(|(i, gate)| {
                let running = active && gate.end.is_none() && i + 1 == last;
                // Clé unique dans le journal : rang de l'étape puis de la gate.
                self.gate((rank << 16) | i, gate, running, cx)
            })
            .collect();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(phase_label(&phase.kind)),
                    )
                    .children(
                        time_of_day(phase.at).map(|at| div().text_xs().text_color(muted).child(at)),
                    ),
            )
            .children(notes)
            .children(gates)
    }

    pub(super) fn checks(&mut self, data: &NodeData, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let active = data.node.state.is_active();
        let skipped = self.live.len().saturating_sub(SHOWN_PHASES);
        let count = self.live.len();
        let phases: Vec<gpui::Div> = self.live[skipped..]
            .iter()
            .enumerate()
            // Seule la dernière étape peut encore tourner.
            .map(|(i, phase)| {
                let rank = skipped + i;
                self.phase(rank, phase, active && rank + 1 == count, cx)
            })
            .collect();
        let empty = phases.is_empty();
        // Vérification finale : l'agent ne lance que ses propres vérifications, la suite complète
        // tourne dans le nœud final.
        let final_check =
            data.config.verify == VerifyMode::Final && data.node.kind == NodeKind::Agent;
        let waiting_key = if final_check {
            "orchestrator.checks.finalNode"
        } else {
            "orchestrator.checks.empty"
        };
        v_flex()
            .id("verifications-noeud")
            .size_full()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .when(empty, |list| {
                list.child(div().text_color(muted).child(t(waiting_key)))
            })
            .children(phases)
            .into_any_element()
    }

    pub(super) fn changes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        files_view(&self.files, cx)
    }
}

/// Le diff des fichiers d'une tâche ou d'un run, ou pourquoi il n'y en a pas.
pub(super) fn files_view(files: &Files, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let note = |text: SharedString| div().p_3().text_color(muted).child(text).into_any_element();
    match files {
        Files::Unread | Files::Reading => {
            div().p_3().child(Spinner::new().small()).into_any_element()
        }
        Files::Missing(reason) => note(reason.clone()),
        Files::Ready { count: 0, .. } => note(t("native.node.noDiff")),
        Files::Ready {
            diff,
            count,
            truncated,
        } => {
            let count = count.to_string();
            v_flex()
                .size_full()
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(muted)
                        .child(t_with("tasks.run.files", &[("count", &count)])),
                )
                .when(*truncated, |files| {
                    files.child(
                        div()
                            .px_3()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(t("native.node.truncated")),
                    )
                })
                .child(div().flex_1().min_h_0().child(Diff::new(diff)))
                .into_any_element()
        }
    }
}

fn section_text(title: SharedString, text: String, cx: &Context<NodePanel>) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(muted).child(title))
        .child(div().line_clamp(4).child(SharedString::from(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_output_and_process() {
        let mut gate = LiveGate {
            passed: Some(true),
            ..Default::default()
        };
        // Réussie : repliée, dépliable à la main.
        assert!(!output_open(&gate, false, false));
        assert!(output_open(&gate, false, true));
        assert!(output_open(&gate, true, false));
        gate.passed = Some(false);
        assert!(output_open(&gate, false, false));
        assert!(!output_open(&gate, false, true));

        assert_eq!(process_title(&gate), None);
        gate.pid = Some(42);
        gate.cleanup_confirmed = Some(true);
        let title = process_title(&gate).unwrap();
        assert!(title.contains("42") && title.contains('\n'), "{title}");
    }

    #[test]
    fn phase_time() {
        assert_eq!(time_of_day(0), None);
        assert_eq!(time_of_day(1_000).map(|t| t.len()), Some(8));
    }
}

//! Boîte d'une question du cœur, par-dessus toute la fenêtre : demande de Claude par le MCP
//! (lancer un graphe, fusionner un run, nettoyer le disque) ou modifications locales à mettre de
//! côté avant une fusion. Il faut choisir un bouton ; sans réponse, le cœur la referme.
//! Textes et boutons comme `src/lib/mcpAsk.ts`.

use std::time::{Duration, Instant};

use gpui::{
    Context, Empty, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use ideuh_core::core::question::Question;

use super::graph::autonomy_key;
use super::i18n::{t, t_count, t_with};
use crate::app::{AppState, AsksChanged};

/// Éléments d'une liste montrés dans la boîte.
const SHOWN: usize = 10;

/// Texte et boutons de la boîte d'une question.
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    pub title: SharedString,
    pub message: SharedString,
    pub ok: SharedString,
    pub cancel: SharedString,
    /// L'accord touche au travail de l'utilisateur.
    pub risky: bool,
}

fn number(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

pub fn dialog(question: &Question) -> Dialog {
    let request = |message: SharedString, ok: &str| Dialog {
        title: t("orchestrator.mcp.title"),
        message,
        ok: t(ok),
        cancel: t("orchestrator.mcp.refuse"),
        risky: false,
    };
    match question {
        Question::Run {
            title,
            nodes,
            parallelism,
            agent_model,
            autonomy,
            executor,
            ..
        } => {
            let model = match executor.as_str() {
                "claude" => agent_model.clone(),
                other => format!("{other} {agent_model}"),
            };
            let autonomy = t(&format!("tasks.autonomy.{}", autonomy_key(*autonomy)));
            let values = [
                ("title", title.as_str()),
                ("parallelism", &parallelism.to_string()),
                ("model", &model),
                ("autonomy", &autonomy),
            ];
            let message = t_count("orchestrator.mcp.runConfirm", number(*nodes), &values);
            request(message, "orchestrator.mcp.run")
        }
        Question::Merge { branch, target, .. } => {
            let values = [("branch", branch.as_str()), ("target", target)];
            let message = t_with("orchestrator.mcp.mergeConfirm", &values);
            request(message, "orchestrator.mcp.merge")
        }
        Question::Cleanup {
            project,
            count,
            size,
            items,
        } => {
            let mut list = items[..items.len().min(SHOWN)].join("\n");
            if items.len() > SHOWN {
                list.push_str("\n…");
            }
            let values = [
                ("project", project.as_str()),
                ("count", &count.to_string()),
                ("size", size),
                ("items", &list),
            ];
            let message = t_with("orchestrator.mcp.cleanupConfirm", &values);
            request(message, "orchestrator.mcp.cleanup")
        }
        Question::LocalChanges { files } => {
            let list = files[..files.len().min(SHOWN)].join("\n");
            let values = [("files", list.as_str())];
            Dialog {
                title: t("tasks.run.title"),
                message: t_count("tasks.run.localChanges", number(files.len()), &values),
                ok: t("tasks.run.stashAndMerge"),
                cancel: t("common.actions.cancel"),
                risky: true,
            }
        }
    }
}

/// Message d'une demande de Claude acceptée sans confirmation ; `None` pour une question que le
/// bypass ne saute jamais.
pub fn auto_notice(question: &Question) -> Option<SharedString> {
    Some(match question {
        Question::Run { graph_id, .. } => {
            let id = graph_id.to_string();
            t_with("orchestrator.mcp.autoRun", &[("id", &id)])
        }
        Question::Merge { .. } => t("orchestrator.mcp.autoMerge"),
        Question::Cleanup { project, .. } => {
            t_with("orchestrator.mcp.autoCleanup", &[("project", project)])
        }
        Question::LocalChanges { .. } => return None,
    })
}

/// Temps restant, en `m:ss`.
fn remaining(deadline: Instant) -> String {
    let left = deadline.saturating_duration_since(Instant::now()).as_secs();
    format!("{}:{:02}", left / 60, left % 60)
}

pub struct AskView {
    state: Entity<AppState>,
    /// Rafraîchit le temps restant, tant qu'une question attend.
    ticking: Option<Task<()>>,
    _subscription: Subscription,
}

impl AskView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&state, |this, _, _: &AsksChanged, cx| this.follow(cx));
        let mut this = Self {
            state,
            ticking: None,
            _subscription: subscription,
        };
        this.follow(cx);
        this
    }

    fn answer(&mut self, id: u64, accepted: bool, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.answer_ask(id, accepted, cx));
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).asks().is_empty() {
            self.ticking = None;
        } else if self.ticking.is_none() {
            self.ticking = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }
}

impl Render for AskView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pending) = self.state.read(cx).asks().first() else {
            return Empty.into_any_element();
        };
        let (id, deadline) = (pending.ask.id, pending.deadline);
        let shown = dialog(&pending.ask.question);
        let answer = |accepted: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.answer(id, accepted, cx)
            })
        };
        let (accept_click, refuse_click) = (answer(true), answer(false));
        let accept = Button::new(("accepter-question", id))
            .label(shown.ok)
            .on_click(accept_click);
        let accept = if shown.risky {
            accept.danger()
        } else {
            accept.primary()
        };
        let theme = cx.theme();
        let time = remaining(deadline);
        let card = v_flex()
            .w(px(560.))
            .gap_3()
            .p_5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(div().text_lg().child(shown.title))
            .child(
                div()
                    .id("texte-question")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_sm()
                    .child(shown.message),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t_with("native.ask.remaining", &[("time", &time)])),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new(("refuser-question", id))
                            .label(shown.cancel)
                            .on_click(refuse_click),
                    )
                    .child(accept),
            );
        div()
            .absolute()
            .inset_0()
            // Rien derrière la boîte ne reçoit la souris.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.5))
            .child(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ideuh_core::assistants::AssistantId;
    use ideuh_core::tasks::Autonomy;

    #[test]
    fn autonomy_is_named_not_keyed() {
        for autonomy in [Autonomy::Auto, Autonomy::Edits, Autonomy::Bypass] {
            let mut question = run(AssistantId::CLAUDE, "sonnet");
            if let Question::Run { autonomy: a, .. } = &mut question {
                *a = autonomy;
            }
            let label = t(&format!("tasks.autonomy.{}", autonomy_key(autonomy)));
            assert_ne!(label, autonomy_key(autonomy));
            assert!(dialog(&question).message.contains(label.as_ref()));
        }
    }

    fn run(executor: AssistantId, model: &str) -> Question {
        Question::Run {
            graph_id: 3,
            title: "G".into(),
            nodes: 2,
            parallelism: 2,
            agent_model: model.into(),
            autonomy: Autonomy::Auto,
            executor,
        }
    }

    fn merge() -> Question {
        Question::Merge {
            cleanup: true,
            repo: String::new(),
            branch: "ideuh/run-3".into(),
            target: "main".into(),
        }
    }

    fn cleanup(items: usize) -> Question {
        Question::Cleanup {
            project: "projet-p".into(),
            count: items,
            size: "1 Go".into(),
            items: (0..items).map(|i| format!("e{i}")).collect(),
        }
    }

    #[test]
    fn requests_of_claude() {
        for (question, ok) in [
            (run(AssistantId::CLAUDE, "sonnet"), "orchestrator.mcp.run"),
            (merge(), "orchestrator.mcp.merge"),
            (cleanup(1), "orchestrator.mcp.cleanup"),
        ] {
            let shown = dialog(&question);
            assert_eq!(shown.title, t("orchestrator.mcp.title"));
            assert_eq!(shown.ok, t(ok));
            assert_eq!(shown.cancel, t("orchestrator.mcp.refuse"));
            assert!(!shown.risky);
        }
        assert!(dialog(&merge()).message.contains("ideuh/run-3"));
    }

    #[test]
    fn other_executors_are_named() {
        let claude = dialog(&run(AssistantId::CLAUDE, "sonnet")).message;
        assert!(claude.contains("sonnet") && !claude.contains("claude sonnet"));
        let codex = dialog(&run(AssistantId::CODEX, "x")).message;
        assert!(codex.contains("codex x"), "{codex}");
    }

    #[test]
    fn ten_cleanup_items_at_most() {
        let message = dialog(&cleanup(12)).message;
        assert!(message.contains("e9\n…"), "{message}");
        assert!(!message.contains("e10"));
    }

    #[test]
    fn local_changes_are_risky() {
        let shown = dialog(&Question::LocalChanges {
            files: vec!["a.txt".into(), "b.txt".into()],
        });
        assert!(shown.message.contains("a.txt\nb.txt"));
        assert_eq!(shown.ok, t("tasks.run.stashAndMerge"));
        assert!(shown.risky);
    }

    #[test]
    fn one_notice_per_request() {
        assert!(
            auto_notice(&run(AssistantId::CLAUDE, "sonnet"))
                .unwrap()
                .contains('3')
        );
        assert_eq!(auto_notice(&merge()), Some(t("orchestrator.mcp.autoMerge")));
        assert!(auto_notice(&cleanup(1)).unwrap().contains("projet-p"));
        assert_eq!(auto_notice(&Question::LocalChanges { files: vec![] }), None);
    }

    /// La réponse donnée dans la boîte revient au cœur, qui attendait.
    #[cfg(unix)]
    #[gpui::test]
    fn the_answer_reaches_the_core(cx: &mut gpui::TestAppContext) {
        use crate::app::{self, AppState};
        use gpui::AppContext;
        use ideuh_core::core::question::test_ask;
        use ideuh_core::core::{AppPaths, executor};
        use ideuh_core::settings::{Settings, SettingsState};

        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(base.path());
        let (core, requests) = app::core(paths, SettingsState::new(Settings::default()));
        let state = cx.update(|cx| {
            gpui_component::init(cx);
            AppState::start(core.clone(), requests, cx)
        });
        let view = cx.update(|cx| cx.new(|cx| AskView::new(state.clone(), cx)));
        // Jamais sauté par le bypass, et sans alerte de bureau.
        for accepted in [true, false] {
            let (core, root) = (core.clone(), base.path().to_path_buf());
            let asking = executor::spawn_blocking(move || {
                let question = Question::LocalChanges { files: vec![] };
                test_ask(&core, &root, &question)
            });
            let start = Instant::now();
            let id = loop {
                cx.run_until_parked();
                let id = state.read_with(cx, |s, _| s.asks().first().map(|p| p.ask.id));
                if let Some(id) = id {
                    break id;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "question");
                std::thread::sleep(Duration::from_millis(10));
            };
            view.update(cx, |view, cx| view.answer(id, accepted, cx));
            assert_eq!(executor::block_on(asking).unwrap().unwrap(), accepted);
            assert!(state.read_with(cx, |s, _| s.asks().is_empty()));
        }
    }
}

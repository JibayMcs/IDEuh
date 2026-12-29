//! Quotas des abonnements, communs à tous les onglets : mesurés au premier affichage, toutes les
//! cinq minutes, et peu après la fin d'une réponse. La mesure et sa mise en forme sont dans le
//! cœur (`assistants::usage`, `quota`).

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, Global, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::progress::Progress;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::assistants::{self, AssistantId};
use ideuh_core::claude_cli::{Usage, UsageLimit};
use ideuh_core::core::{Core, CoreEvent, executor};
use ideuh_core::quota::{self, Level};

use crate::app;
use crate::app::alerts::QuotaWatch;
use crate::ui::i18n::{lang, t_with};

const PERIOD: Duration = Duration::from_secs(5 * 60);
/// Fins de réponse en rafale : pas plus d'une mesure par minute.
const MIN_GAP: Duration = Duration::from_secs(60);
/// Laisse à l'outil le temps de noter la réponse qui vient de finir.
const AFTER_STOP: Duration = Duration::from_secs(3);

struct Meter {
    id: AssistantId,
    name: SharedString,
    usage: Option<Usage>,
    error: Option<SharedString>,
    loading: bool,
    checked: Option<Instant>,
}

pub struct Meters {
    core: Core,
    meters: Vec<Meter>,
    /// Assistant dont le détail est déplié.
    detailed: Option<AssistantId>,
    alerts: QuotaWatch,
    _hooks: Subscription,
}

struct Shared(Entity<Meters>);

impl Global for Shared {}

impl Meters {
    /// Les quotas de l'application, créés au premier appel.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let meters = cx.new(Self::new);
        cx.set_global(Shared(meters.clone()));
        meters
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let state = app::state(cx);
        let core = state.read(cx).core().clone();
        let hooks = cx.subscribe(&state, |_, _, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::ClaudeHook(hook) if hook.event == "Stop") {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(AFTER_STOP).await;
                    let _ = this.update(cx, |this, cx| this.refresh_older(MIN_GAP, cx));
                })
                .detach();
            }
        });
        // Un test ne lance pas les outils de l'utilisateur.
        if !cfg!(test) {
            cx.spawn(async move |this, cx| {
                while this
                    .update(cx, |this, cx| {
                        this.refresh_older(PERIOD - Duration::from_secs(5), cx)
                    })
                    .is_ok()
                {
                    cx.background_executor().timer(PERIOD).await;
                }
            })
            .detach();
        }
        let meters = assistants::list(&core)
            .into_iter()
            .filter(|assistant| assistant.quotas)
            .filter_map(|assistant| {
                Some(Meter {
                    id: AssistantId::parse(&assistant.id)?,
                    name: assistant.name.into(),
                    usage: None,
                    error: None,
                    loading: false,
                    checked: None,
                })
            })
            .collect();
        Self {
            core,
            meters,
            detailed: None,
            alerts: QuotaWatch::default(),
            _hooks: hooks,
        }
    }

    /// Relance les mesures de plus de `age`.
    fn refresh_older(&mut self, age: Duration, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        for meter in &mut self.meters {
            if meter.loading || meter.checked.is_some_and(|at| at.elapsed() < age) {
                continue;
            }
            meter.loading = true;
            let (core, id) = (self.core.clone(), meter.id);
            let reading = executor::spawn(async move { assistants::usage(&core, id).await });
            cx.spawn(async move |this, cx| {
                let result = match reading.await {
                    Ok(result) => result.map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                let _ = this.update(cx, |this, cx| this.measured(id, result, cx));
            })
            .detach();
        }
        cx.notify();
    }

    fn measured(&mut self, id: AssistantId, result: Result<Usage, String>, cx: &mut Context<Self>) {
        let Some(meter) = self.meters.iter_mut().find(|meter| meter.id == id) else {
            return;
        };
        meter.loading = false;
        meter.checked = Some(Instant::now());
        match result {
            Ok(usage) => {
                self.alerts.check(&self.core, id, &meter.name, &usage);
                meter.usage = Some(usage);
                meter.error = None;
            }
            // La dernière mesure reste affichée.
            Err(error) => meter.error = Some(error.into()),
        }
        cx.notify();
    }

    fn toggle(&mut self, id: AssistantId, cx: &mut Context<Self>) {
        self.detailed = (self.detailed != Some(id)).then_some(id);
        self.refresh_older(Duration::from_secs(30), cx);
        cx.notify();
    }
}

fn percent(limit: &UsageLimit) -> SharedString {
    t_with("usage.percent", &[("percent", &limit.percent.to_string())])
}

fn bar(id: SharedString, limit: &UsageLimit, cx: &App) -> Progress {
    let theme = cx.theme();
    let color = match quota::level(limit.percent) {
        Level::Low => theme.success,
        Level::Mid => theme.warning,
        Level::High => theme.danger,
    };
    Progress::new(id)
        .xsmall()
        .color(color)
        .value(limit.percent.min(100) as f32)
}

/// Chaque limite, son échéance et sa jauge.
fn details(meter: &Meter, cx: &App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    let limits = meter.usage.iter().flat_map(|usage| &usage.limits);
    let rows = limits.enumerate().map(|(index, limit)| {
        let resets = limit.resets.as_deref().map(|resets| {
            let when = quota::resets_label(resets, lang());
            div()
                .text_color(muted)
                .child(t_with("usage.resets", &[("when", &when)]))
        });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(quota::limit_label(&limit.label, lang()))
                    .child(percent(limit)),
            )
            .child(bar(
                format!("limite-{}-{index}", meter.id).into(),
                limit,
                cx,
            ))
            .children(resets)
    });
    v_flex()
        .gap_2()
        .pb_2()
        .children(rows)
        .children(meter.error.clone().map(|error| {
            let values = [("name", meter.name.as_ref()), ("error", error.as_ref())];
            div()
                .text_color(cx.theme().danger)
                .child(t_with("native.conversations.usage_unavailable", &values))
        }))
}

impl Render for Meters {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self
            .meters
            .iter()
            // Outil absent ou jamais utilisé : rien à montrer.
            .filter_map(|meter| Some((meter, quota::worst(meter.usage.as_ref()?)?)))
            .map(|(meter, worst)| {
                let id = meter.id;
                let hint = t_with("native.conversations.usage", &[("name", &meter.name)]);
                let hover = cx.theme().list_hover;
                let line = h_flex()
                    .id(SharedString::from(format!("quota-{id}")))
                    .gap_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(move |line| line.bg(hover))
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx)))
                    .child(div().w(px(56.)).truncate().child(meter.name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .child(bar(format!("jauge-{id}").into(), worst, cx)),
                    )
                    .child(percent(worst));
                v_flex().child(line).when(self.detailed == Some(id), |row| {
                    row.child(details(meter, cx))
                })
            });
        v_flex().px_2().text_xs().children(rows)
    }
}

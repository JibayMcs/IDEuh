//! Quotas des abonnements, communs à tous les onglets : mesurés à l'ouverture de la fenêtre, toutes
//! les cinq minutes, et peu après la fin d'une réponse, jamais depuis un dessin. La mesure et sa mise
//! en forme sont dans le cœur (`assistants::usage`, `quota`) ; la barre d'état les affiche
//! (`ui::statusbar`).

use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Global, SharedString, Subscription};
use ideuh_core::assistants::{self, AssistantId};
use ideuh_core::claude_cli::{Usage, UsageLimit};
use ideuh_core::core::{Core, CoreEvent, executor};
use ideuh_core::quota;

use crate::app;
use crate::app::alerts::QuotaWatch;

const PERIOD: Duration = Duration::from_secs(5 * 60);
/// Fins de réponse en rafale : pas plus d'une mesure par minute.
const MIN_GAP: Duration = Duration::from_secs(60);
/// À l'ouverture du détail, une mesure plus récente suffit.
const ON_DEMAND: Duration = Duration::from_secs(30);
/// Laisse à l'outil le temps de noter la réponse qui vient de finir.
const AFTER_STOP: Duration = Duration::from_secs(3);

/// Dernière tentative (`checked`) et dernière réussite (`measured`) : un échec garde la mesure
/// d'avant.
pub struct Meter {
    pub id: AssistantId,
    pub name: SharedString,
    /// Son outil est sur la machine ; supposé tel avant la première mesure.
    pub installed: bool,
    usage: Option<Usage>,
    error: Option<SharedString>,
    loading: bool,
    checked: Option<Instant>,
    measured: Option<Instant>,
}

/// Ce qu'on sait d'un quota. Une mesure manquante n'est pas un quota à zéro.
#[derive(Debug, PartialEq)]
pub enum Reading<'a> {
    /// Pas encore de réponse.
    Pending,
    /// L'assistant n'a rien donné.
    Missing,
    /// Sa limite la plus entamée.
    Used(&'a UsageLimit),
}

impl Meter {
    pub fn reading(&self) -> Reading<'_> {
        match self.usage.as_ref().and_then(quota::worst) {
            Some(limit) => Reading::Used(limit),
            None if self.checked.is_none() => Reading::Pending,
            None => Reading::Missing,
        }
    }

    pub fn limits(&self) -> &[UsageLimit] {
        self.usage.as_ref().map_or(&[], |usage| &usage.limits)
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Heure de la mesure affichée.
    pub fn measured(&self) -> Option<Instant> {
        self.measured
    }
}

pub struct Meters {
    core: Core,
    meters: Vec<Meter>,
    /// Assistants du registre qui ne publient pas de quota.
    unmetered: Vec<SharedString>,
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
        let (metered, unmetered): (Vec<_>, Vec<_>) = assistants::list(&core)
            .into_iter()
            .filter(|assistant| assistant.problem.is_none())
            .partition(|assistant| assistant.quotas);
        let meters = metered
            .into_iter()
            .filter_map(|assistant| {
                Some(Meter {
                    id: AssistantId::parse(&assistant.id)?,
                    name: assistant.name.into(),
                    installed: true,
                    usage: None,
                    error: None,
                    loading: false,
                    checked: None,
                    measured: None,
                })
            })
            .collect();
        Self {
            core,
            meters,
            unmetered: unmetered.into_iter().map(|a| a.name.into()).collect(),
            alerts: QuotaWatch::default(),
            _hooks: hooks,
        }
    }

    pub fn list(&self) -> &[Meter] {
        &self.meters
    }

    /// Ceux dont l'outil est sur la machine : les autres n'ont rien à dire hors du détail.
    pub fn installed(&self) -> impl Iterator<Item = &Meter> {
        self.meters.iter().filter(|meter| meter.installed)
    }

    pub fn unmetered(&self) -> &[SharedString] {
        &self.unmetered
    }

    pub fn is_loading(&self) -> bool {
        self.meters.iter().any(|meter| meter.loading)
    }

    /// Mesure à nouveau, à la demande de l'utilisateur ; pas deux fois de suite.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_older(ON_DEMAND, cx);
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
            let reading = executor::spawn(async move {
                let installed = assistants::installed(&core, id).await;
                (installed, assistants::usage(&core, id).await)
            });
            cx.spawn(async move |this, cx| {
                let (installed, result) = match reading.await {
                    Ok((installed, result)) => (installed.ok(), result.map_err(|e| e.to_string())),
                    Err(e) => (None, Err(e.to_string())),
                };
                let _ = this.update(cx, |this, cx| {
                    if let Some(installed) = installed {
                        this.set_installed(id, installed, cx);
                    }
                    this.measured(id, result, cx);
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(in crate::ui) fn set_installed(
        &mut self,
        id: AssistantId,
        installed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(meter) = self.meters.iter_mut().find(|meter| meter.id == id) {
            meter.installed = installed;
            cx.notify();
        }
    }

    pub(in crate::ui) fn measured(
        &mut self,
        id: AssistantId,
        result: Result<Usage, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(meter) = self.meters.iter_mut().find(|meter| meter.id == id) else {
            return;
        };
        meter.loading = false;
        meter.checked = Some(Instant::now());
        match result {
            Ok(usage) => {
                self.alerts.check(&self.core, id, &meter.name, &usage);
                meter.measured = meter.checked;
                meter.usage = Some(usage);
                meter.error = None;
            }
            // La dernière mesure reste affichée.
            Err(error) => meter.error = Some(error.into()),
        }
        cx.notify();
    }
}

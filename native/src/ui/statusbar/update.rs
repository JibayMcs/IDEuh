//! Version d'IDEuh au bout de la barre d'état, discrète ; mise en avant quand une mise à jour
//! existe. Son détail : notes de version, recherche à la demande, progression, installation et
//! redémarrage. Équivalent de `src/components/VersionBadge.tsx`.
//!
//! Rien ne s'installe ni ne redémarre hors d'un bouton de ce détail ; ouvrir ne fait que chercher.

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Pixels, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div,
    px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use ideuh_core::core::UpdateInfo;

use crate::app::{AppState, UpdatePhase};
use crate::theme::{color, roles};
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;
use crate::ui::markdown;
use crate::ui::status::system::size;

/// Ce que l'application sait de ses mises à jour.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub current: String,
    pub can_update: bool,
    pub found: Option<UpdateInfo>,
    pub phase: UpdatePhase,
    pub error: Option<SharedString>,
    /// L'erreur vient d'une installation, pas d'une recherche.
    pub install_failed: bool,
}

/// Ce que l'on montre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Ce build ne peut pas se mettre à jour.
    Unavailable,
    Checking,
    UpToDate,
    CheckFailed,
    Available,
    Downloading {
        received: u64,
        total: Option<u64>,
    },
    /// Tout est reçu : vérification de la signature puis remplacement.
    Installing,
    /// Installée, il reste à redémarrer.
    Ready,
    InstallFailed,
}

impl Snapshot {
    fn of(state: &AppState) -> Self {
        Self {
            current: env!("CARGO_PKG_VERSION").into(),
            can_update: state.can_update(),
            found: state.update_found(),
            phase: state.update_phase().clone(),
            error: state.update_error().cloned(),
            install_failed: state.update_install_failed(),
        }
    }

    pub fn stage(&self) -> Stage {
        match &self.phase {
            UpdatePhase::Installing(p) if p.total.is_some_and(|total| p.received >= total) => {
                Stage::Installing
            }
            UpdatePhase::Installing(p) => Stage::Downloading {
                received: p.received,
                total: p.total,
            },
            UpdatePhase::Checking => Stage::Checking,
            _ if self.found.is_some() && self.error.is_some() && self.install_failed => {
                Stage::InstallFailed
            }
            _ if self.found.is_some() => Stage::Available,
            UpdatePhase::Ready { .. } => Stage::Ready,
            _ if !self.can_update => Stage::Unavailable,
            _ if self.error.is_some() => Stage::CheckFailed,
            _ => Stage::UpToDate,
        }
    }

    /// Version proposée, ou installée et en attente du redémarrage.
    fn next(&self) -> Option<&str> {
        match (&self.found, &self.phase) {
            (Some(found), _) => Some(&found.version),
            (None, UpdatePhase::Ready { version }) => Some(version),
            _ => None,
        }
    }
}

/// Part reçue, de 0 à 100 ; `None` : taille inconnue.
fn percent(received: u64, total: Option<u64>) -> Option<u64> {
    let total = total.filter(|total| *total > 0)?;
    Some((received.saturating_mul(100) / total).min(100))
}

fn version_label(version: &str) -> SharedString {
    t_with("native.update.version", &[("version", version)])
}

/// Texte de l'élément dans la barre, et s'il se met en avant.
fn label(snapshot: &Snapshot) -> (SharedString, bool) {
    let available = || {
        let version = snapshot.next().unwrap_or_default();
        t_with("app.update.available", &[("version", version)])
    };
    match snapshot.stage() {
        Stage::Available | Stage::InstallFailed => (available(), true),
        Stage::Downloading { received, total } => match percent(received, total) {
            Some(percent) => {
                let percent = percent.to_string();
                let text = t_with("native.update.downloadingShort", &[("percent", &percent)]);
                (text, true)
            }
            None => (available(), true),
        },
        Stage::Installing => (t("native.update.installing"), true),
        Stage::Ready => (t("native.update.restartToUpdate"), true),
        Stage::Checking => (t("app.update.checking"), false),
        Stage::Unavailable | Stage::UpToDate | Stage::CheckFailed => {
            (version_label(&snapshot.current), false)
        }
    }
}

fn line(icon: IconName, tone: gpui::Hsla, text: SharedString) -> gpui::Div {
    h_flex()
        .gap_2()
        .items_start()
        .child(Icon::new(icon).small().flex_none().text_color(tone))
        .child(div().flex_1().min_w_0().child(text))
}

pub struct UpdateBadge {
    pub(super) state: Entity<AppState>,
    pub(super) open: bool,
    /// Le détail le prend à son ouverture, et le reprend quand un bouton disparaît.
    focus: FocusHandle,
    /// État montré à la place de celui de l'application : un build de test ne peut pas en sortir.
    #[cfg(test)]
    pub fixed: Option<Snapshot>,
    _state: Subscription,
}

impl UpdateBadge {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let observed = cx.observe(&state, |this, state, cx| {
            // La fermeture protégée demande quelque chose : le détail ne la couvre pas.
            if state.read(cx).closing().is_some() {
                this.open = false;
            }
            cx.notify();
        });
        Self {
            state,
            open: false,
            focus: cx.focus_handle(),
            #[cfg(test)]
            fixed: None,
            _state: observed,
        }
    }

    pub fn snapshot(&self, cx: &App) -> Snapshot {
        #[cfg(test)]
        if let Some(fixed) = &self.fixed {
            return fixed.clone();
        }
        Snapshot::of(self.state.read(cx))
    }

    /// Texte dans la barre, pour mesurer la place qu'il prend.
    pub fn label(&self, cx: &App) -> SharedString {
        label(&self.snapshot(cx)).0
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Ouvre le détail ; sans mise à jour connue, en cherche une.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        if matches!(
            self.snapshot(cx).stage(),
            Stage::UpToDate | Stage::CheckFailed
        ) {
            self.check(cx);
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            if state.can_update() {
                state.check_update(cx)
            }
        });
    }

    fn button(
        &self,
        id: &'static str,
        label: SharedString,
        cx: &mut Context<Self>,
        act: fn(&mut Self, &mut Context<Self>),
    ) -> Button {
        Button::new(id)
            .debug_selector(move || id.into())
            .small()
            .label(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                // Le bouton peut disparaître avec l'état : Échap doit rester au détail.
                this.focus.focus(window, cx);
                act(this, cx);
            }))
    }

    fn details(&self, room: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snapshot = self.snapshot(cx);
        let stage = snapshot.stage();
        let theme = cx.theme();
        let (muted, danger, success) = (theme.muted_foreground, theme.danger, theme.success);
        let heading = match snapshot.next() {
            Some(version) => t_with("app.update.title", &[("version", version)]),
            None => t_with("app.update.title", &[("version", &snapshot.current)]),
        };
        let current = snapshot
            .next()
            .map(|_| t_with("app.update.current", &[("version", &snapshot.current)]));

        let status = match &stage {
            Stage::Unavailable => Some(line(IconName::Info, muted, t("native.update.unavailable"))),
            Stage::Checking => Some(line(
                IconName::LoaderCircle,
                muted,
                t("app.update.checking"),
            )),
            Stage::UpToDate => {
                let values = [("version", snapshot.current.as_str())];
                let text = t_with("app.update.upToDate", &values);
                Some(line(IconName::CircleCheck, success, text))
            }
            Stage::Installing => Some(line(
                IconName::LoaderCircle,
                muted,
                t("native.update.installing"),
            )),
            Stage::Ready => Some(line(
                IconName::CircleCheck,
                success,
                t("native.update.ready"),
            )),
            _ => None,
        };
        // Une recherche qui échoue laisse la mise à jour déjà trouvée proposée.
        let error = snapshot.error.clone().map(|error| {
            let title = t(match snapshot.install_failed {
                true => "native.update.installFailed",
                false => "native.update.checkFailed",
            });
            v_flex()
                .id("maj-erreur")
                .debug_selector(|| "maj-erreur".into())
                .gap_1()
                .child(line(IconName::TriangleAlert, danger, title))
                .child(div().text_color(muted).child(error))
        });
        let notes = snapshot.found.as_ref().map(|found| {
            let notes = found.notes.trim();
            let body = match notes.is_empty() {
                true => div()
                    .text_color(muted)
                    .child(t("native.update.noNotes"))
                    .into_any_element(),
                false => {
                    let core = self.state.read(cx).core().clone();
                    markdown::notes("maj-notes-texte", notes.to_string().into(), core)
                        .into_any_element()
                }
            };
            v_flex()
                .id("maj-notes")
                .debug_selector(|| "maj-notes".into())
                .max_h((room - px(220.)).max(px(80.)).min(px(320.)))
                .overflow_y_scroll()
                .child(body)
        });
        let progress = match stage {
            Stage::Downloading { received, total } => {
                let done = size(received, lang());
                let all = total.map_or_else(|| "?".into(), |total| size(total, lang()));
                let text = t_with(
                    "app.update.downloading",
                    &[("done", &done), ("total", &all)],
                );
                let bar = Progress::new("maj-jauge").xsmall();
                let bar = match percent(received, total) {
                    Some(percent) => bar.value(percent as f32),
                    None => bar.loading(true),
                };
                Some(
                    v_flex()
                        .id("maj-progression")
                        .debug_selector(|| "maj-progression".into())
                        .gap_1()
                        .child(bar.accessibility_label(text.clone()))
                        .child(div().text_color(muted).child(text)),
                )
            }
            _ => None,
        };
        let hint = matches!(stage, Stage::Available | Stage::InstallFailed).then(|| {
            div()
                .text_color(muted)
                .child(t("native.update.installHint"))
        });

        let mut actions = Vec::new();
        match stage {
            Stage::Available | Stage::InstallFailed => {
                let later = self.button("maj-plus-tard", t("app.update.later"), cx, Self::close);
                let install = t(match stage {
                    Stage::InstallFailed => "native.update.retry",
                    _ => "app.update.install",
                });
                let install = self.button("maj-installer", install, cx, |this, cx| {
                    this.state.update(cx, |state, cx| state.install_update(cx))
                });
                actions.push(later.ghost());
                actions.push(install.primary());
            }
            Stage::Ready => {
                let restart = self.button(
                    "maj-redemarrer",
                    t("native.update.restart"),
                    cx,
                    |this, cx| {
                        // Une confirmation peut suivre : le détail ne la couvre pas.
                        this.open = false;
                        this.state
                            .update(cx, |state, cx| state.restart_to_update(cx));
                        cx.notify();
                    },
                );
                actions.push(restart.primary());
            }
            Stage::UpToDate => {
                actions.push(self.button(
                    "maj-chercher",
                    t("native.update.check"),
                    cx,
                    Self::check,
                ));
            }
            Stage::CheckFailed => {
                let retry = self.button("maj-chercher", t("native.update.retry"), cx, Self::check);
                actions.push(retry.primary());
            }
            _ => {}
        }

        v_flex()
            .id("detail-maj")
            .track_focus(&self.focus)
            .debug_selector(|| "detail-maj".into())
            .w(px(380.))
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(div().font_semibold().child(heading))
                    .children(current.map(|current| div().text_color(muted).child(current))),
            )
            .children(status)
            .children(error)
            .children(notes)
            .children(progress)
            .children(hint)
            .when(!actions.is_empty(), |details| {
                details.child(h_flex().justify_end().gap_2().children(actions))
            })
    }
}

impl Render for UpdateBadge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.snapshot(cx);
        let (text, highlighted) = label(&snapshot);
        let stage = snapshot.stage();
        let theme = roles(cx);
        let tone = color(match (&stage, highlighted) {
            (Stage::InstallFailed, _) => theme.failure,
            (_, true) => theme.action,
            (_, false) => theme.text_dim,
        });
        let icon = match stage {
            Stage::InstallFailed => Some(IconName::TriangleAlert),
            Stage::Checking | Stage::Installing => Some(IconName::LoaderCircle),
            _ => highlighted.then_some(IconName::ArrowUp),
        };
        let hint = match snapshot.next() {
            Some(_) => t("app.update.availableHint"),
            None => t_with("app.update.checkHint", &[("version", &snapshot.current)]),
        };
        let content = h_flex()
            .gap_1()
            .text_sm()
            .text_color(tone)
            .children(icon.map(|icon| Icon::new(icon).xsmall()))
            .child(text);
        let room = window.viewport_size().height - px(90.);
        let details = self.open.then(|| self.details(room, cx));
        let view = cx.weak_entity();
        let selector = match highlighted {
            true => "etat-version-disponible",
            false => "etat-version",
        };
        Popover::new("mise-a-jour")
            .anchor(Anchor::BottomRight)
            .track_focus(&self.focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| match open {
                    true => this.open(cx),
                    false => this.close(cx),
                });
            })
            .trigger(
                Button::new("version")
                    .debug_selector(move || selector.into())
                    .ghost()
                    .small()
                    .tooltip(hint)
                    .child(content),
            )
            .when_some(details, |popover, details| popover.child(details))
    }
}

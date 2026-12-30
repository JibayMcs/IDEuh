//! Réglages > Assistants : échelle de correction. Les paliers de chaque exécuteur (modèle, effort,
//! accord demandé), et le palier de départ de chaque correction d'un même nœud.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Subscription, Window,
    div, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::settings::{Rung, Settings};

use super::SettingsView;
use super::text::TextField;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ladder {
    Claude,
    Codex,
}

impl Ladder {
    const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    fn title(self) -> SharedString {
        match self {
            Self::Claude => t("prefs.assistants.claudeLadder"),
            Self::Codex => t("prefs.assistants.codexLadder"),
        }
    }

    pub fn of(self, settings: &Settings) -> &Vec<Rung> {
        match self {
            Self::Claude => &settings.assistants.claude_ladder,
            Self::Codex => &settings.assistants.codex_ladder,
        }
    }

    fn of_mut(self, settings: &mut Settings) -> &mut Vec<Rung> {
        match self {
            Self::Claude => &mut settings.assistants.claude_ladder,
            Self::Codex => &mut settings.assistants.codex_ladder,
        }
    }
}

pub(super) struct RungFields {
    pub model: TextField,
    pub effort: TextField,
    _subscriptions: [Subscription; 2],
}

/// Champs des paliers, dans l'ordre de [`Ladder::ALL`].
#[derive(Default)]
pub(super) struct Ladders([Vec<RungFields>; 2]);

impl Ladders {
    pub fn rungs(&self, ladder: Ladder) -> &Vec<RungFields> {
        &self.0[ladder as usize]
    }
}

fn rung_label(rung: &Rung) -> String {
    match rung.effort.as_str() {
        "" => rung.model.clone(),
        effort => format!("{} {effort}", rung.model),
    }
}

/// Un palier vu des deux échelles, qui partagent leur indice.
fn tier_label(settings: &Settings, tier: usize) -> SharedString {
    let [claude, codex] =
        Ladder::ALL.map(|l| l.of(settings).get(tier).map_or("?".into(), rung_label));
    format!("{} : Claude {claude} / Codex {codex}", tier + 1).into()
}

impl SettingsView {
    /// Fait suivre les champs aux paliers des réglages.
    pub(super) fn sync_ladders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for ladder in Ladder::ALL {
            let rungs = ladder.of(&self.settings).clone();
            let fields = &mut self.ladders.0[ladder as usize];
            if fields.len() == rungs.len() {
                for (field, rung) in fields.iter_mut().zip(rungs) {
                    field.model.sync(rung.model, window, cx);
                    field.effort.sync(rung.effort, window, cx);
                }
                continue;
            }
            *fields = rungs
                .into_iter()
                .enumerate()
                .map(|(i, rung)| {
                    let model =
                        TextField::line(rung.model, t("prefs.assistants.rungModel"), window, cx);
                    let effort =
                        TextField::line(rung.effort, t("prefs.assistants.rungEffort"), window, cx);
                    let commit = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                        this.commit_rung(ladder, i, cx)
                    };
                    let subscriptions = [
                        model.on_commit(window, cx, commit),
                        effort.on_commit(window, cx, commit),
                    ];
                    RungFields {
                        model,
                        effort,
                        _subscriptions: subscriptions,
                    }
                })
                .collect();
        }
    }

    fn commit_rung(&mut self, ladder: Ladder, i: usize, cx: &mut Context<Self>) {
        let Some(fields) = self.ladders.0[ladder as usize].get_mut(i) else {
            return;
        };
        let (model, effort) = (fields.model.changed(cx), fields.effort.changed(cx));
        if model.is_none() && effort.is_none() {
            return;
        }
        fields.model.sent(cx);
        fields.effort.sent(cx);
        self.change(
            move |s| {
                if let Some(rung) = ladder.of_mut(s).get_mut(i) {
                    if let Some(model) = &model {
                        rung.model = model.clone();
                    }
                    if let Some(effort) = &effort {
                        rung.effort = effort.clone();
                    }
                }
            },
            cx,
        );
    }

    pub(super) fn commit_ladders(&mut self, cx: &mut Context<Self>) {
        for ladder in Ladder::ALL {
            for i in 0..self.ladders.rungs(ladder).len() {
                self.commit_rung(ladder, i, cx);
            }
        }
    }

    /// Ajoute ou retire des paliers : ce qui est saisi est d'abord enregistré, à son rang.
    fn reshape(
        &mut self,
        mutate: impl Fn(&mut Settings) + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_ladders(cx);
        self.change(mutate, cx);
        self.sync_ladders(window, cx);
        // Le champ qui avait le focus a pu disparaître.
        self.focus.focus(window, cx);
    }

    /// Le nouveau palier part du dernier : enregistré aussitôt, il ne doit pas être vide.
    pub(super) fn add_rung(&mut self, ladder: Ladder, window: &mut Window, cx: &mut Context<Self>) {
        let add = move |s: &mut Settings| {
            let rungs = ladder.of_mut(s);
            rungs.push(rungs.last().cloned().unwrap_or_default());
        };
        self.reshape(add, window, cx);
    }

    pub(super) fn remove_rung(
        &mut self,
        ladder: Ladder,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remove = move |s: &mut Settings| {
            let rungs = ladder.of_mut(s);
            if i < rungs.len() {
                rungs.remove(i);
            }
        };
        self.reshape(remove, window, cx);
    }

    pub(super) fn ladders_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let ladders = Ladder::ALL.map(|ladder| self.ladder(ladder, cx));
        std::iter::once(self.correction_rungs(cx))
            .chain(ladders)
            .collect()
    }

    /// Palier de départ de la première correction d'un nœud, de la deuxième...
    fn correction_rungs(&self, cx: &mut Context<Self>) -> AnyElement {
        let ranks = &self.settings.assistants.correction_rungs;
        let tiers = Ladder::ALL.map(|l| l.of(&self.settings).len());
        let tiers = tiers.into_iter().min().unwrap_or_default();
        let rows = ranks.iter().enumerate().map(|(rank, tier)| {
            let current = *tier as usize;
            let options: Vec<_> = (0..tiers).map(|i| tier_label(&self.settings, i)).collect();
            let view = cx.weak_entity();
            h_flex()
                .flex_wrap()
                .gap_2()
                .child(t_with(
                    "prefs.assistants.correctionRank",
                    &[("n", &(rank + 1).to_string())],
                ))
                .child(
                    Button::new(("rang-de-correction", rank))
                        .xsmall()
                        .outline()
                        .label(tier_label(&self.settings, current))
                        .dropdown_menu(move |menu, _, _| {
                            let options = options.iter().enumerate();
                            options.fold(menu, |menu, (tier, label)| {
                                let view = view.clone();
                                menu.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(tier == current)
                                        .on_click(move |_, _, cx| {
                                            let set = move |s: &mut Settings| {
                                                let ranks = &mut s.assistants.correction_rungs;
                                                if let Some(rank) = ranks.get_mut(rank) {
                                                    *rank = tier as u32;
                                                }
                                            };
                                            let _ =
                                                view.update(cx, |this, cx| this.change(set, cx));
                                        }),
                                )
                            })
                        }),
                )
        });
        let add = Button::new("ajouter-un-rang")
            .xsmall()
            .ghost()
            .icon(IconName::Plus)
            .label(t("prefs.assistants.addCorrectionRank"))
            .on_click(cx.listener(|this, _, _, cx| {
                let add = |s: &mut Settings| {
                    let ranks = &mut s.assistants.correction_rungs;
                    ranks.push(ranks.last().copied().unwrap_or_default());
                };
                this.change(add, cx);
            }));
        let remove = (ranks.len() > 1).then(|| {
            Button::new("retirer-un-rang")
                .xsmall()
                .ghost()
                .icon(IconName::X)
                .tooltip(t("common.actions.delete"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let remove = |s: &mut Settings| {
                        let ranks = &mut s.assistants.correction_rungs;
                        if ranks.len() > 1 {
                            ranks.pop();
                        }
                    };
                    this.change(remove, cx);
                }))
        });
        v_flex()
            .gap_1()
            .py_2()
            .child(t("prefs.assistants.correctionRungs"))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("prefs.assistants.correctionRungsHint")),
            )
            .children(rows)
            .child(h_flex().gap_1().child(add).children(remove))
            .into_any_element()
    }

    fn ladder(&self, ladder: Ladder, cx: &mut Context<Self>) -> AnyElement {
        let id = |name: &str, i: usize| SharedString::from(format!("{name}-{ladder:?}-{i}"));
        let rungs = ladder.of(&self.settings).iter();
        let rows = rungs.zip(self.ladders.rungs(ladder)).enumerate();
        let rows = rows.map(|(i, (rung, fields))| {
            h_flex()
                .flex_wrap()
                .gap_2()
                .child(div().w(rems(1.5)).child((i + 1).to_string()))
                .child(div().w(rems(17.)).child(fields.model.element()))
                .child(div().w(rems(8.5)).child(fields.effort.element()))
                .child(
                    Switch::new(id("palier-a-valider", i))
                        .small()
                        .checked(rung.confirm)
                        .label(t("prefs.assistants.rungConfirm"))
                        .tooltip(t("prefs.assistants.rungConfirmHint"))
                        .on_click(cx.listener(move |this, confirm: &bool, _, cx| {
                            let confirm = *confirm;
                            let set = move |s: &mut Settings| {
                                if let Some(rung) = ladder.of_mut(s).get_mut(i) {
                                    rung.confirm = confirm;
                                }
                            };
                            this.change(set, cx);
                        })),
                )
                .child(
                    Button::new(id("retirer-le-palier", i))
                        .xsmall()
                        .ghost()
                        .icon(IconName::X)
                        .tooltip(t("common.actions.delete"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_rung(ladder, i, window, cx)
                        })),
                )
        });
        v_flex()
            .gap_1()
            .py_2()
            .child(ladder.title())
            .children(rows)
            .child(
                h_flex().child(
                    Button::new(id("ajouter-un-palier", 0))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Plus)
                        .label(t("prefs.assistants.addRung"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_rung(ladder, window, cx)
                        })),
                ),
            )
            .into_any_element()
    }
}

//! Présentation d'un graphe : disposition, tailles des cartes, liens de fichiers et leur légende,
//! numéro à copier, et l'enregistrement de tout cela d'une session à l'autre.

use std::path::PathBuf;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Task, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use ideuh_core::core::Core;
use ideuh_core::local_store;

use super::GraphView;
use super::links::Writer;
use super::paint::Fonts;
use super::panel::PanelState;
use super::scene;
use super::state::{At, Board};
use super::view::{self, Look, PanelPrefs, SavedView};
use crate::app::saver::Saver;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::state_style::Tone;

/// Attente avant d'enregistrer la vue : un déplacement la change à chaque image.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// Fichiers de la présentation d'un graphe.
pub struct Kept {
    view: PathBuf,
    panel: PathBuf,
    /// D'où vient la présentation de la version Tauri, pour un graphe qui n'a pas encore la sienne.
    core: Core,
    root: String,
    graph: i64,
}

/// Ce qui a été relu.
pub struct Read {
    file: PathBuf,
    view: Option<SavedView>,
    panel_file: PathBuf,
    panel: PanelPrefs,
}

impl Kept {
    /// `None` sans dossier de configuration : rien n'est gardé.
    pub fn files(core: &Core, root: &str, graph: i64) -> Option<Self> {
        let config = core.paths.config_dir().ok()?;
        Some(Self {
            view: view::view_file(config, root, graph),
            panel: view::panel_file(config),
            core: core.clone(),
            root: root.to_string(),
            graph,
        })
    }

    /// `created_at` : date de création du graphe. Bloquant.
    pub fn read(self, created_at: i64) -> Read {
        let (own_view, own_panel) = (self.view.exists(), self.panel.exists());
        // Ce que la version native a enregistré l'emporte toujours, même devenu illisible.
        let former = match own_view && own_panel {
            true => None,
            false => local_store::graph_view(&self.core).unwrap_or_else(|e| {
                eprintln!("[ideuh] ancienne présentation des graphes non lue : {e}");
                None
            }),
        };
        let former = former.as_ref();
        Read {
            view: match own_view {
                true => view::read(&self.view),
                false => {
                    former.and_then(|f| view::former_view(f, &self.root, self.graph, created_at))
                }
            },
            file: self.view,
            panel: match own_panel {
                true => view::read(&self.panel),
                false => former.and_then(view::former_panel),
            }
            .unwrap_or_default(),
            panel_file: self.panel,
        }
    }
}

/// Enregistrement de la vue d'un graphe.
#[derive(Default)]
pub struct Views {
    /// Relue, à reprendre au premier affichage.
    pub read: Option<SavedView>,
    saver: Option<Saver<SavedView>>,
    /// Dernière révision de la vue déjà prise en compte.
    seen: u64,
    /// Enregistrement en attente.
    timer: Option<Task<()>>,
}

impl Views {
    /// La vue du premier affichage n'est pas un choix de l'utilisateur.
    pub fn start(&mut self, revision: u64) {
        self.seen = revision;
    }
}

/// Sens, forme des liens, espacement et fichiers partagés.
fn layout_menu(
    menu: PopupMenu,
    view: &WeakEntity<GraphView>,
    look: Look,
    read_only: bool,
    shares: bool,
) -> PopupMenu {
    let item = |key: &str, checked: bool, wanted: Look| {
        let view = view.clone();
        PopupMenuItem::new(t(&format!("orchestrator.look.{key}")))
            .checked(checked)
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| this.set_look(wanted, cx));
            })
    };
    let turned = |vertical| Look { vertical, ..look };
    let shaped = |step| Look { step, ..look };
    let spaced = |wide| Look { wide, ..look };
    let files = Look {
        files: !look.files,
        ..look
    };
    let relayout = view.clone();
    // Changer de sens oublie les positions : une modification du graphe.
    menu.item(item("horizontal", !look.vertical, turned(false)).disabled(read_only))
        .item(item("vertical", look.vertical, turned(true)).disabled(read_only))
        .separator()
        .item(item("curve", !look.step, shaped(false)))
        .item(item("step", look.step, shaped(true)))
        .separator()
        .item(item("normal", !look.wide, spaced(false)))
        .item(item("wide", look.wide, spaced(true)))
        .separator()
        .item(item("showFiles", look.files, files).disabled(!shares))
        .separator()
        .item(
            PopupMenuItem::new(t("orchestrator.relayout"))
                .disabled(read_only)
                .on_click(move |_, _, cx| {
                    let _ = relayout.update(cx, |this, cx| {
                        this.change(|board| Ok(board.reset_layout()), cx);
                    });
                }),
        )
}

impl GraphView {
    // -----------------------------------------------------------------------
    // Vue gardée
    // -----------------------------------------------------------------------

    /// Reprend ce qui a été relu avec le graphe.
    pub(super) fn keep(&mut self, read: Read, cx: &mut Context<Self>) {
        PanelState::start(read.panel_file, read.panel, cx);
        let file = read.file;
        self.views.saver = Some(Saver::new("affichage du graphe", move |saved| {
            view::write(&file, &saved)
        }));
        self.views.read = read.view;
    }

    /// Enregistre la vue un peu après son dernier changement.
    pub(super) fn follow_view(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.board.as_ref().map(Board::view_revision) else {
            return;
        };
        if revision == self.views.seen {
            return;
        }
        self.views.seen = revision;
        self.views.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, _| {
                this.views.timer = None;
                if let (Some(board), Some(saver)) = (&this.board, &this.views.saver) {
                    saver.save(board.saved_view());
                }
            });
        }));
    }

    /// La vue disparaît, ou l'application se ferme : ce qui attend est écrit avant.
    pub(super) fn save_view_now(&mut self, _: &App) {
        let (Some(board), Some(saver)) = (&self.board, &self.views.saver) else {
            return;
        };
        let revision = board.view_revision();
        let changed = self.views.timer.take().is_some() || revision != self.views.seen;
        self.views.seen = revision;
        // Même sans changement, l'écriture en arrière-plan se termine avant la fermeture.
        saver.finish(changed.then(|| board.saved_view()));
    }

    // -----------------------------------------------------------------------
    // En-tête
    // -----------------------------------------------------------------------

    /// Numéro du graphe, à copier d'un clic.
    pub(super) fn id_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = self.id.to_string();
        Button::new("numero-graphe")
            .ghost()
            .xsmall()
            .label(format!("#{id}"))
            .tooltip(t_with("orchestrator.look.idCopy", &[("id", &id)]))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                let copied = t_with("orchestrator.look.idCopied", &[("id", &id)]);
                this.show(Notification::success(copied), cx);
            }))
    }

    /// Disposition, tailles des cartes et export, pour le menu « ... » de la barre.
    pub(super) fn look_menu(
        &self,
        board: &Board,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (look, read_only) = (board.look(), board.read_only());
        let (shares, exporting) = (board.shares_files(), self.exporting);
        let view = cx.weak_entity();
        move |menu, window, cx| {
            let (fit, cards) = (view.clone(), view.clone());
            let (export, layout) = (view.clone(), view.clone());
            menu.item(
                PopupMenuItem::new(t("orchestrator.fit"))
                    .icon(IconName::Maximize)
                    .on_click(move |_, _, cx| {
                        let _ = fit.update(cx, |this, cx| {
                            if let Some(board) = &mut this.board {
                                board.fit();
                                cx.notify();
                            }
                        });
                    }),
            )
            .submenu_with_icon(
                Some(Icon::new(IconName::Network)),
                t("orchestrator.look.title"),
                window,
                cx,
                move |menu, _, _| layout_menu(menu, &layout, look, read_only, shares),
            )
            .item(
                PopupMenuItem::new(t("orchestrator.look.fitCards"))
                    .icon(IconName::Scaling)
                    .on_click(move |_, window, cx| {
                        let _ = cards.update(cx, |this, cx| this.fit_cards(window, cx));
                    }),
            )
            .item(
                PopupMenuItem::new(t("orchestrator.look.exportPng"))
                    .icon(IconName::ImageDown)
                    .disabled(exporting)
                    .on_click(move |_, window, cx| {
                        let _ = export.update(cx, |this, cx| this.export_png(window, cx));
                    }),
            )
        }
    }

    pub(super) fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.hint = None;
        self.change(|board| Ok(board.set_look(look)), cx);
    }

    /// Donne à chaque carte la taille de son titre et de son en-tête.
    pub(super) fn fit_cards(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(board) = &mut self.board else { return };
        let fonts = Fonts::new(cx);
        let mut measure = |text: &SharedString, size, bold| fonts.measure(text, size, bold, window);
        let cards = board.cards().iter().filter_map(|card| {
            let text = self.texts.get(&card.id)?;
            // L'objectif et la fusion sont des repères : leur taille ne dépend pas du texte.
            board.node(&card.id)?;
            let (w, h) = scene::fitted(text, &mut measure);
            let least = if board.is_open(&card.id) {
                super::state::NODE_H_OPEN
            } else {
                0.
            };
            Some((card.id.clone(), (w, h.max(least))))
        });
        let sizes: Vec<(String, At)> = cards.collect();
        board.resize_cards(sizes);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Liens de fichiers
    // -----------------------------------------------------------------------

    /// Ce que dit le lien de fichiers dont l'étiquette est sous le pointeur.
    pub(super) fn link_hint(&self, at: At) -> Option<SharedString> {
        let board = self.board.as_ref()?;
        let link = &board.arc_at(at)?.link;
        let name = |id: &str| {
            let title = board.node(id).map(|node| node.title.trim());
            let title = title.filter(|title| !title.is_empty());
            title.unwrap_or(id).to_string()
        };
        let (a, b) = (name(&link.a), name(&link.b));
        let files = link.patterns.join(", ");
        let (writer, reader) = match link.writer {
            Writer::Both => {
                return Some(t_with(
                    "orchestrator.look.fileLinkBoth",
                    &[("a", &a), ("b", &b), ("files", &files)],
                ));
            }
            Writer::A => (a, b),
            Writer::B => (b, a),
        };
        Some(t_with(
            "orchestrator.look.fileLinkHint",
            &[("writer", &writer), ("reader", &reader), ("files", &files)],
        ))
    }

    /// Légende des liens, quand des nœuds partagent des fichiers.
    pub(super) fn legend(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let board = self.board.as_ref().filter(|board| board.shares_files())?;
        let look = board.look();
        let theme = cx.theme();
        let (dim, wait) = (theme.muted_foreground, Tone::Wait.color(cx));
        let row = |text, color, dashed: bool| {
            let sample = div().w(px(20.)).h(px(1.)).border_t_1().border_color(color);
            h_flex()
                .gap_2()
                .child(sample.flex_none().when(dashed, Styled::border_dashed))
                .child(text)
        };
        let (icon, key) = if look.files {
            (IconName::EyeOff, "hideFiles")
        } else {
            (IconName::Eye, "showFiles")
        };
        let toggled = Look {
            files: !look.files,
            ..look
        };
        let toggle = Button::new("fichiers-partages")
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(t(&format!("orchestrator.look.{key}")))
            .on_click(cx.listener(move |this, _, _, cx| this.set_look(toggled, cx)));
        Some(
            h_flex()
                .id("legende-graphe")
                .max_w(px(560.))
                .occlude()
                .items_start()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_xs()
                .text_color(dim)
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_1()
                        .child(row(t("native.graphView.satisfied"), dim, false))
                        .child(row(t("native.graphView.waiting"), dim, true))
                        .when(look.files, |legend| {
                            legend.child(row(t("orchestrator.look.legendFile"), wait, true))
                        })
                        .children(self.hint.clone().map(|hint| {
                            let line = div().text_color(cx.theme().foreground);
                            line.child(hint)
                        })),
                )
                .child(toggle),
        )
    }
}

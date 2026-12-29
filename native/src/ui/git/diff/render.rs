//! Dessin de la vue diff : barre d'outils, texte, et actions sous chaque bloc.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::diff::{Diff, DiffAnnotation, DiffHunkSeparator, DiffMode};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::git::CommitInfo;
use ideuh_core::git_cli::Hunk;

use super::{CONTEXT, DiffPage, NextBlock, PreviousBlock, Rev, last_line};
use crate::app::commands::OpenFile;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Titre d'un commit dans une liste, coupé pour garder le menu étroit.
fn commit_label(commit: &CommitInfo) -> SharedString {
    const LENGTH: usize = 60;
    let mut summary: String = commit.summary.chars().take(LENGTH).collect();
    if commit.summary.chars().count() > LENGTH {
        summary.push_str("...");
    }
    format!("{}  {summary}", commit.short).into()
}

impl DiffPage {
    /// Choix d'une des deux versions ; `from` : celle de départ.
    fn revision(&self, from: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let source = &self.source;
        let (id, current, hint) = match from {
            true => ("depart", &source.from, "native.git.diff.from"),
            false => ("arrivee", &source.to, "native.git.diff.to"),
        };
        let commits = self.commits.iter().map(|commit| {
            let rev = Rev::Commit {
                id: commit.id.clone(),
                label: commit.short.clone(),
            };
            (commit_label(commit), rev)
        });
        let options: Vec<(SharedString, Rev)> = [Rev::Disk, Rev::Head]
            .into_iter()
            .chain(self.conversation.clone())
            .map(|rev| (rev.label(), rev))
            .chain(commits)
            .collect();
        let (label, current) = (current.label(), current.clone());
        let view = cx.weak_entity();
        Button::new(id)
            .xsmall()
            .outline()
            .label(label)
            .dropdown_caret(true)
            .tooltip(t(hint))
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true);
                options.iter().fold(menu, |menu, (name, rev)| {
                    let (view, rev) = (view.clone(), rev.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(rev == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            let (old, new) = (this.source.from.clone(), this.source.to.clone());
                            match from {
                                true => this.compare(rev.clone(), new, cx),
                                false => this.compare(old, rev.clone(), cx),
                            }
                        });
                    }))
                })
            })
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.diff.read(cx);
        let (split, all) = (
            state.mode() == DiffMode::Split,
            state.context_lines().is_none(),
        );
        let files = state.files();
        let added: usize = files.iter().map(|file| file.additions()).sum();
        let removed: usize = files.iter().map(|file| file.deletions()).sum();
        let blocks = self.content.as_ref().map_or(0, |c| c.hunks.len());
        let theme = cx.theme();
        let (success, danger, muted) = (theme.success, theme.danger, theme.muted_foreground);
        let border = theme.border;
        let path = Path::new(&self.source.path);
        let relative = path.strip_prefix(&self.source.dir).unwrap_or(path);
        let relative = relative.display().to_string();
        let icon = |id: &'static str, icon: IconName, hint: &str| {
            Button::new(id).ghost().xsmall().icon(icon).tooltip(t(hint))
        };
        let from = self.revision(true, cx);
        let to = self.revision(false, cx);
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .child(div().min_w_0().truncate().child(relative))
            .when(blocks > 0, |bar| {
                bar.child(div().text_color(success).child(format!("+{added}")))
                    .child(div().text_color(danger).child(format!("-{removed}")))
            })
            .child(div().flex_1())
            .child(from)
            .child(div().text_color(muted).child(t("native.git.diff.versus")))
            .child(to)
            .child(
                icon(
                    "precedent",
                    IconName::ArrowUp,
                    "native.git.diff.previousBlock",
                )
                .disabled(blocks == 0)
                .on_click(cx.listener(|this, _, _, cx| this.go(false, cx))),
            )
            .child(
                icon("suivant", IconName::ArrowDown, "native.git.diff.nextBlock")
                    .disabled(blocks == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.go(true, cx))),
            )
            .child(
                icon("deux-colonnes", IconName::Columns2, "native.git.diff.split")
                    .selected(split)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(DiffMode::Split, cx))),
            )
            .child(
                icon("en-ligne", IconName::Rows2, "native.git.diff.unified")
                    .selected(!split)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(DiffMode::Unified, cx))),
            )
            .child(
                icon(
                    "contexte",
                    IconName::UnfoldVertical,
                    "native.git.diff.wholeFile",
                )
                .selected(all)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_context(cx))),
            )
            .child(
                icon("ouvrir", IconName::File, "git.changes.openFile").on_click(cx.listener(
                    |this, _, _, cx| {
                        let file = OpenFile {
                            path: this.source.path.as_str().into(),
                            position: None,
                        };
                        let workspace = this.git.read(cx).workspace().clone();
                        workspace.update(cx, |_, cx| cx.emit(file));
                    },
                )),
            )
    }

    /// Sous le bloc `index` : l'écarter du prochain commit, ou l'annuler.
    fn block_actions(
        &self,
        index: usize,
        hunk: Hunk,
        view: WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let excluded = self.panel.as_ref().and_then(WeakEntity::upgrade);
        let excluded = excluded.is_some_and(|panel| {
            let panel = panel.read(cx);
            panel.excluded_hunks(&self.source.path).contains(&hunk)
        });
        let hint = match excluded {
            true => "git.hunks.excludedHint",
            false => "git.hunks.includedHint",
        };
        let toggled = view.clone();
        h_flex()
            .w_full()
            .gap_2()
            .text_xs()
            .child(
                Checkbox::new(("bloc", index))
                    .small()
                    .label(t("native.git.diff.inCommit"))
                    .checked(!excluded)
                    .tooltip(t(hint))
                    .on_click(move |_, _, cx| {
                        let _ = toggled.update(cx, |this, cx| this.toggle_block(hunk, cx));
                    }),
            )
            .child(
                Button::new(("annuler-bloc", index))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Undo2)
                    .label(t("git.hunks.revert"))
                    .disabled(self.git.read(cx).busy().is_some())
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.revert_block(hunk, window, cx));
                    }),
            )
            .into_any_element()
    }

    pub(super) fn toggle_block(&mut self, hunk: Hunk, cx: &mut Context<Self>) {
        if let Some(panel) = &self.panel {
            let path = &self.source.path;
            let _ = panel.update(cx, |panel, cx| panel.toggle_hunk(path, hunk, cx));
        }
    }

    pub(super) fn revert_block(&mut self, hunk: Hunk, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &self.panel {
            let path = &self.source.path;
            let _ = panel.update(cx, |panel, cx| panel.revert_hunk(path, hunk, window, cx));
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(content) = &self.content else {
            return div().p_3().child(Spinner::new().small()).into_any_element();
        };
        if let Some(note) = &content.note {
            let muted = cx.theme().muted_foreground;
            return div()
                .p_3()
                .text_color(muted)
                .child(note.clone())
                .into_any_element();
        }
        let mode = self.diff.read(cx).mode();
        let mut annotations = Vec::new();
        if self.has_choices(cx) {
            let blocks = content.hunks.iter().enumerate();
            annotations.extend(blocks.map(|(index, hunk)| {
                let id = ("actions-du-bloc", index);
                DiffAnnotation::line(id, last_line(hunk, mode)).full_width()
            }));
        }
        let view = cx.weak_entity();
        Diff::new(&self.diff)
            .header_visible(false)
            .hunk_separator(DiffHunkSeparator::None)
            .annotations(annotations)
            .render_annotation(move |annotation, _, cx| {
                let position = annotation.position();
                let shown = view.upgrade().and_then(|page| {
                    let page = page.read(cx);
                    let hunks = &page.content.as_ref()?.hunks;
                    let index = hunks
                        .iter()
                        .position(|hunk| Some(&last_line(hunk, mode)) == position)?;
                    Some(page.block_actions(index, hunks[index], view.clone(), cx))
                });
                shown.unwrap_or_else(|| div().into_any_element())
            })
            .into_any_element()
    }
}

impl Render for DiffPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Sans cette seconde image, un premier dessin garderait des colonnes de largeur nulle.
        if std::mem::take(&mut self.fresh) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let from = self.source.old_path.as_deref().map(|old| {
            let dir = Path::new(&self.source.dir);
            let old = Path::new(old);
            let old = old.strip_prefix(dir).unwrap_or(old).display().to_string();
            div()
                .px_2()
                .py_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t_with("native.git.renamedFrom", &[("path", &old)]))
        });
        let toolbar = self.toolbar(cx);
        // Affiché, le texte suit lui-même le focus.
        let empty = !matches!(&self.content, Some(content) if content.note.is_none());
        let focus = self.focus_handle(cx);
        v_flex()
            .key_context(CONTEXT)
            .size_full()
            .when(empty, |page| page.track_focus(&focus))
            .on_action(cx.listener(|this, _: &NextBlock, _, cx| this.go(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousBlock, _, cx| this.go(false, cx)))
            .child(toolbar)
            .children(from)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(self.body(cx)),
            )
    }
}

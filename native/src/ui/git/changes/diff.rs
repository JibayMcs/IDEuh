//! Diff simple d'un fichier modifié, dans une boîte, en attendant une vraie vue de diff : les
//! blocs changés depuis HEAD, sans contexte ni coloration, en lecture seule. Chaque bloc d'un
//! fichier modifié peut être écarté du prochain commit, ou annulé.

use std::path::Path;

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, UniformListScrollHandle, WeakEntity, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::fs::{FileContent, read_file};
use ideuh_core::git::{self, ChangeKind};
use ideuh_core::git_cli::{Hunk, git_hunks};

use super::ChangesView;
use crate::ui::git::GitProject;
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

pub(in crate::ui::git) const ROW_HEIGHT: f32 = 22.;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::ui::git) enum Row {
    /// En-tête du bloc d'indice donné.
    Hunk(usize),
    /// `number` : ligne dans HEAD si retirée, dans le fichier si ajoutée.
    Line {
        added: bool,
        number: u32,
        text: SharedString,
    },
}

#[derive(Default)]
pub(super) struct Content {
    pub hunks: Vec<Hunk>,
    pub rows: Vec<Row>,
    /// Pourquoi il n'y a rien à montrer.
    note: Option<SharedString>,
}

/// Ce qu'il faut lire d'une modification.
#[derive(Clone, PartialEq)]
struct Source {
    dir: String,
    path: String,
    kind: ChangeKind,
}

pub(in crate::ui::git) fn rows(old: &str, new: &str, hunks: &[Hunk]) -> Vec<Row> {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let side = |lines: &[&str], start: u32, count: u32, added| -> Vec<Row> {
        (start..start.saturating_add(count))
            .filter_map(|number| {
                let text = lines.get(number.checked_sub(1)? as usize)?;
                let text = text.replace('\t', "    ").into();
                Some(Row::Line {
                    added,
                    number,
                    text,
                })
            })
            .collect()
    };
    let mut rows = Vec::new();
    for (index, hunk) in hunks.iter().enumerate() {
        rows.push(Row::Hunk(index));
        rows.extend(side(&old, hunk.old_start, hunk.old_lines, false));
        rows.extend(side(&new, hunk.new_start, hunk.new_lines, true));
    }
    rows
}

/// Titre d'un bloc, à la façon de `git diff`.
pub(in crate::ui::git) fn hunk_title(hunk: Hunk) -> String {
    format!(
        "@@ -{},{} +{},{} @@",
        hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
    )
}

/// Une ligne retirée ou ajoutée.
pub(in crate::ui::git) fn line(
    added: bool,
    number: u32,
    text: &SharedString,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (color, sign) = if added {
        (theme.success, "+")
    } else {
        (theme.danger, "-")
    };
    h_flex()
        .h(px(ROW_HEIGHT))
        .px_2()
        .gap_2()
        .bg(color.opacity(0.12))
        .child(
            div()
                .w(px(48.))
                .flex_none()
                .text_right()
                .text_color(theme.muted_foreground)
                .child(number.to_string()),
        )
        .child(div().flex_none().text_color(color).child(sign))
        .child(div().whitespace_nowrap().child(text.clone()))
        .into_any_element()
}

async fn read(core: Core, source: Source) -> Result<Content> {
    let Source { dir, path, kind } = source;
    let unavailable = || Content {
        note: Some(t("editor.diffUnavailable")),
        ..Content::default()
    };
    let new = match kind {
        ChangeKind::Deleted => String::new(),
        _ => match read_file(&core, &path).await? {
            FileContent::Text { content } => content,
            _ => return Ok(unavailable()),
        },
    };
    // Sans version dans HEAD sous ce nom : tout le fichier est nouveau.
    let whole = matches!(
        kind,
        ChangeKind::Added | ChangeKind::Untracked | ChangeKind::Renamed
    );
    let (old, hunks) = if whole {
        let count = u32::try_from(new.lines().count()).unwrap_or(u32::MAX);
        let hunk = Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: count,
        };
        (String::new(), Vec::from_iter((count > 0).then_some(hunk)))
    } else {
        let (root, file) = (dir.clone(), path.clone());
        let head = executor::spawn_blocking(move || {
            git::file_at(Path::new(&root), "HEAD", Path::new(&file))
        });
        let old = match head
            .await
            .map_err(|e| ideuh_core::error::Error::msg(e.to_string()))??
        {
            Some(FileContent::Text { content }) => content,
            Some(_) => return Ok(unavailable()),
            None => String::new(),
        };
        (old, git_hunks(&core, &dir, path).await?)
    };
    let note = hunks.is_empty().then(|| t("native.node.noDiff"));
    Ok(Content {
        rows: rows(&old, &new, &hunks),
        hunks,
        note,
    })
}

pub struct DiffView {
    panel: WeakEntity<ChangesView>,
    git: Entity<GitProject>,
    path: String,
    source: Option<Source>,
    /// État Git pour lequel le contenu a été lu.
    revision: Option<u64>,
    pub(super) content: Option<Content>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl DiffView {
    pub fn new(
        panel: WeakEntity<ChangesView>,
        git: Entity<GitProject>,
        path: String,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = vec![cx.observe(&git, |this, _, cx| {
            this.reload(cx);
            cx.notify();
        })];
        // Blocs écartés.
        subscriptions.extend(
            panel
                .upgrade()
                .map(|p| cx.observe(&p, |_, _, cx| cx.notify())),
        );
        let mut this = Self {
            panel,
            git,
            path,
            source: None,
            revision: None,
            content: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    /// Montre le diff dans une boîte de la fenêtre.
    pub fn open(view: Entity<Self>, window: &mut Window, cx: &mut App) {
        let title = {
            let this = view.read(cx);
            let change = this.git.read(cx).change(&this.path);
            change.map_or_else(|| this.path.clone(), |c| c.rel_path.clone())
        };
        let width = (window.viewport_size().width * 0.8).min(px(1100.));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(width).child(view.clone())
        });
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let revision = git.revision();
        if self.revision == Some(revision) {
            return;
        }
        self.revision = Some(revision);
        let change = git.change(&self.path);
        let source = change.zip(git.dir()).map(|(change, dir)| Source {
            dir: dir.to_string(),
            path: change.path.clone(),
            kind: change.kind,
        });
        self.source = source.clone();
        let Some(source) = source else {
            // Annulé, commité, ou autre dépôt affiché.
            self.content = Some(Content {
                note: Some(t("native.node.noDiff")),
                ..Content::default()
            });
            return;
        };
        let core = git.core(cx);
        let reading = executor::spawn(read(core, source));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie.
                if this.revision != Some(revision) {
                    return;
                }
                let content = result.unwrap_or_else(|error| Content {
                    note: Some(error.into()),
                    ..Content::default()
                });
                if this.has_choices() {
                    let _ = this.panel.update(cx, |panel, cx| {
                        panel.hunks_read(&this.path, &content.hunks, cx);
                    });
                }
                this.content = Some(content);
                cx.notify();
            });
        })
        .detach();
    }

    /// Les blocs se choisissent et s'annulent un par un.
    fn has_choices(&self) -> bool {
        let kind = self.source.as_ref().map(|source| source.kind);
        kind == Some(ChangeKind::Modified)
    }

    fn header(&self, index: usize, hunk: Hunk, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title = hunk_title(hunk);
        let row = h_flex()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .bg(theme.muted)
            .text_color(theme.muted_foreground);
        if !self.has_choices() {
            return row.child(title).into_any_element();
        }
        let excluded = self.panel.upgrade().is_some_and(|panel| {
            let panel = panel.read(cx);
            panel.excluded_hunks(&self.path).contains(&hunk)
        });
        let hint = if excluded {
            "git.hunks.excludedHint"
        } else {
            "git.hunks.includedHint"
        };
        let busy = self.git.read(cx).busy().is_some();
        row.child(
            Checkbox::new(("bloc", index))
                .small()
                .checked(!excluded)
                .tooltip(t(hint))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this
                        .panel
                        .update(cx, |panel, cx| panel.toggle_hunk(&this.path, hunk, cx));
                })),
        )
        .child(div().flex_1().child(title))
        .child(
            Button::new(("annuler-bloc", index))
                .ghost()
                .xsmall()
                .icon(IconName::Undo2)
                .label(t("git.hunks.revert"))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let path = this.path.clone();
                    let _ = this.panel.update(cx, |panel, cx| {
                        panel.revert_hunk(&path, hunk, window, cx);
                    });
                })),
        )
        .into_any_element()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(content) = &self.content else {
            return div().into_any_element();
        };
        match content.rows.get(index) {
            Some(Row::Hunk(hunk)) => self.header(*hunk, content.hunks[*hunk], cx),
            Some(Row::Line {
                added,
                number,
                text,
            }) => line(*added, *number, text, cx),
            None => div().into_any_element(),
        }
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let family = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let body = div().h(window.viewport_size().height * 0.65).relative();
        let Some(content) = &self.content else {
            return body.child(Spinner::new().small());
        };
        if let Some(note) = &content.note {
            return body.text_color(muted).child(note.clone());
        }
        let from = self.source.as_ref().and_then(|source| {
            let change = self.git.read(cx).change(&source.path)?;
            let old = change.old_path.as_deref()?;
            Some(t_with("native.git.renamedFrom", &[("path", old)]))
        });
        let list = uniform_list(
            "lignes-du-diff",
            content.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        body.flex()
            .flex_col()
            .children(from.map(|from| div().text_sm().text_color(muted).child(from)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .font_family(family)
                    .text_xs()
                    .child(list)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_hunk_shows_what_it_removes_then_what_it_adds() {
        let hunk = |old_start, old_lines, new_start, new_lines| Hunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
        };
        // Ligne 2 remplacée, puis une ligne ajoutée après la 3 (donc 4 dans le fichier).
        let hunks = [hunk(2, 1, 2, 1), hunk(3, 0, 4, 1)];
        let line = |added, number, text: &'static str| Row::Line {
            added,
            number,
            text: text.into(),
        };
        assert_eq!(
            rows("a\nb\nc\n", "a\n\tB\nc\nd", &hunks),
            [
                Row::Hunk(0),
                line(false, 2, "b"),
                line(true, 2, "    B"),
                Row::Hunk(1),
                line(true, 4, "d"),
            ]
        );
    }
}

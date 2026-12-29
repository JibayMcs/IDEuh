//! Ce qu'un commit change dans un fichier : ses blocs modifiés, dans une boîte et en lecture seule,
//! comme le diff simple des modifications (`changes/diff.rs`), en attendant une vraie vue de diff.

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::fs::FileContent;
use ideuh_core::git::{CommitFileDiff, git_commit_file_diff};
use ideuh_core::git_cli::Hunk;

use crate::ui::git::changes::diff::{ROW_HEIGHT, Row, hunk_title, line, rows};
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};

/// Fichier d'un commit.
pub struct Source {
    pub dir: String,
    pub commit: String,
    pub path: String,
    pub old_path: Option<String>,
}

#[derive(Default)]
pub(super) struct Content {
    hunks: Vec<Hunk>,
    pub rows: Vec<Row>,
    /// Pourquoi il n'y a rien à montrer.
    note: Option<SharedString>,
}

fn content(diff: CommitFileDiff) -> Content {
    let text = |side: Option<FileContent>| match side {
        None => Some(String::new()),
        Some(FileContent::Text { content }) => Some(content),
        Some(_) => None,
    };
    let (Some(old), Some(new)) = (text(diff.old), text(diff.new)) else {
        return Content {
            note: Some(t("editor.diffUnavailable")),
            ..Content::default()
        };
    };
    Content {
        rows: rows(&old, &new, &diff.hunks),
        // Fichier vide créé, ou renommé sans changement.
        note: diff.hunks.is_empty().then(|| t("native.node.noDiff")),
        hunks: diff.hunks,
    }
}

pub struct CommitDiff {
    old_path: Option<String>,
    pub(super) content: Option<Content>,
    scroll: UniformListScrollHandle,
}

impl CommitDiff {
    pub fn new(core: Core, source: Source, cx: &mut Context<Self>) -> Self {
        let relative = |old: &String| {
            let inside = old.strip_prefix(&source.dir);
            let inside = inside.map(|path| path.trim_start_matches('/'));
            inside.unwrap_or(old).to_string()
        };
        let old_path = source.old_path.as_ref().map(relative);
        let reading = executor::spawn(async move {
            let Source {
                dir,
                commit,
                path,
                old_path,
            } = source;
            git_commit_file_diff(&core, &dir, commit, path, old_path).await
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.content = Some(match result {
                    Ok(diff) => content(diff),
                    Err(error) => Content {
                        note: Some(error.into()),
                        ..Content::default()
                    },
                });
                cx.notify();
            });
        })
        .detach();
        Self {
            old_path,
            content: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Montre le diff dans une boîte de la fenêtre.
    pub fn open(view: Entity<Self>, title: SharedString, window: &mut Window, cx: &mut App) {
        let width = (window.viewport_size().width * 0.8).min(px(1100.));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(width).child(view.clone())
        });
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(content) = &self.content else {
            return div().into_any_element();
        };
        match content.rows.get(index) {
            Some(Row::Hunk(hunk)) => {
                let theme = cx.theme();
                h_flex()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .bg(theme.muted)
                    .text_color(theme.muted_foreground)
                    .child(hunk_title(content.hunks[*hunk]))
                    .into_any_element()
            }
            Some(Row::Line {
                added,
                number,
                text,
            }) => line(*added, *number, text, cx),
            None => div().into_any_element(),
        }
    }
}

impl Render for CommitDiff {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (family, muted) = (theme.mono_font_family.clone(), theme.muted_foreground);
        let from = self.old_path.as_ref().map(|old| {
            let text = t_with("native.git.renamedFrom", &[("path", old)]);
            div().text_sm().text_color(muted).child(text)
        });
        let body = div()
            .h(window.viewport_size().height * 0.65)
            .flex()
            .flex_col()
            .children(from);
        let Some(content) = &self.content else {
            return body.child(Spinner::new().small());
        };
        if let Some(note) = &content.note {
            return body.text_color(muted).child(note.clone());
        }
        let list = uniform_list(
            "lignes-du-commit",
            content.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        body.child(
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

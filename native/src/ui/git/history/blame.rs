//! Annotations d'un fichier (blame) : commit, auteur et date de chaque groupe de lignes, à côté du
//! texte, dans une boîte. Les groupes et leurs étiquettes viennent du cœur (`git_model::blame`).
//!
//! C'est un panneau à part tant que l'éditeur n'a pas de marge d'annotations : [`annotate`] donne
//! déjà, ligne par ligne, ce qu'il faudra y poser.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle,
    Window, div, px, uniform_list,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::fs::{FileContent, read_file};
use ideuh_core::git::{Blame, git_blame};
use ideuh_core::git_model::blame::{blocks, is_uncommitted, label};
use ideuh_core::i18n::Lang;

use super::render::date_time;
use crate::ui::git::GitProject;
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t};

const ROW_HEIGHT: f32 = 20.;
/// Largeur de la colonne des annotations, comme la marge de la version Tauri.
const LABEL_WIDTH: f32 = 230.;

/// Annotation d'une ligne.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Note {
    /// Étiquette, sur la première ligne d'un groupe seulement.
    pub label: Option<SharedString>,
    /// Détail du commit au survol ; rien pour une ligne pas encore commitée.
    pub detail: Option<SharedString>,
}

/// Une annotation par ligne.
pub(super) fn annotate(blame: &Blame, lang: Lang) -> Vec<Note> {
    let mut notes = Vec::with_capacity(blame.lines.len());
    for block in blocks(blame) {
        let commit = blame.commits.get(block.commit);
        let detail = commit.filter(|_| !is_uncommitted(block.commit)).map(|c| {
            let at = date_time(c.time, lang);
            SharedString::from(format!(
                "{}\n\n{} · {} · {at}",
                c.summary, c.short, c.author
            ))
        });
        let text = commit.map(|c| label(block.commit, c, lang).into());
        notes.extend((0..block.len).map(|line| Note {
            label: text.clone().filter(|_| line == 0),
            detail: detail.clone(),
        }));
    }
    notes
}

#[derive(Default)]
pub(super) struct Content {
    pub notes: Vec<Note>,
    lines: Vec<SharedString>,
    /// Pourquoi il n'y a rien à montrer.
    error: Option<SharedString>,
}

async fn read(core: Core, dir: String, path: String) -> Result<Content> {
    let blame = git_blame(&core, &dir, path.clone()).await?;
    let FileContent::Text { content } = read_file(&core, &path).await? else {
        return Ok(Content {
            error: Some(t("editor.diffUnavailable")),
            ..Content::default()
        });
    };
    Ok(Content {
        notes: annotate(&blame, lang()),
        lines: content
            .lines()
            .map(|line| line.replace('\t', "    ").into())
            .collect(),
        error: None,
    })
}

pub struct BlameView {
    git: Entity<GitProject>,
    dir: String,
    path: String,
    /// L'éditeur a des modifications qui ne sont pas dans le fichier annoté.
    unsaved: bool,
    /// État Git pour lequel le contenu a été lu.
    revision: Option<u64>,
    pub(super) content: Option<Content>,
    scroll: UniformListScrollHandle,
    _changes: Subscription,
}

impl BlameView {
    /// `dir` : dossier du dépôt qui contient `path`.
    pub fn new(
        git: Entity<GitProject>,
        dir: String,
        path: String,
        unsaved: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let changes = cx.observe(&git, |this, _, cx| this.reload(cx));
        let mut this = Self {
            git,
            dir,
            path,
            unsaved,
            revision: None,
            content: None,
            scroll: UniformListScrollHandle::new(),
            _changes: changes,
        };
        this.reload(cx);
        this
    }

    pub fn open(view: Entity<Self>, title: SharedString, window: &mut Window, cx: &mut App) {
        let width = (window.viewport_size().width * 0.9).min(px(1300.));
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
        let reading = executor::spawn(read(git.core(cx), self.dir.clone(), self.path.clone()));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie.
                if this.revision != Some(revision) {
                    return;
                }
                this.content = Some(result.unwrap_or_else(|error| Content {
                    error: Some(error.into()),
                    ..Content::default()
                }));
                cx.notify();
            });
        })
        .detach();
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(content) = &self.content else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let note = content.notes.get(index);
        let label = note.and_then(|note| note.label.clone());
        let mut margin = div()
            .id(("annotation", index))
            .w(px(LABEL_WIDTH))
            .h_full()
            .flex_none()
            .px_2()
            .truncate()
            .bg(theme.muted)
            .text_color(muted);
        // Un filet sépare les groupes.
        if label.is_some() && index > 0 {
            margin = margin.border_t_1().border_color(theme.border);
        }
        if let Some(detail) = note.and_then(|note| note.detail.clone()) {
            margin =
                margin.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx));
        }
        h_flex()
            .h(px(ROW_HEIGHT))
            .gap_2()
            .child(margin.children(label))
            .child(
                div()
                    .w(px(44.))
                    .flex_none()
                    .text_right()
                    .text_color(muted)
                    .child((index + 1).to_string()),
            )
            .children(
                content
                    .lines
                    .get(index)
                    .map(|line| div().whitespace_nowrap().child(line.clone())),
            )
            .into_any_element()
    }
}

impl Render for BlameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (family, muted) = (theme.mono_font_family.clone(), theme.muted_foreground);
        let body = div()
            .h(window.viewport_size().height * 0.7)
            .flex()
            .flex_col()
            .gap_1();
        let Some(content) = &self.content else {
            return body.child(Spinner::new().small());
        };
        if let Some(error) = &content.error {
            return body.text_color(theme.danger).child(error.clone());
        }
        let unsaved = self.unsaved.then(|| {
            let text = t("native.git.blameSaved");
            div().text_sm().text_color(muted).child(text)
        });
        let list = uniform_list(
            "lignes-annotees",
            content.lines.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        body.children(unsaved).child(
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
    use ideuh_core::git::BlameCommit;

    #[test]
    fn only_the_first_line_of_a_group_has_a_label() {
        let fresh = "0".repeat(40);
        let commit = |short: &str| BlameCommit {
            short: short.into(),
            author: "Ada".into(),
            time: 0,
            summary: "Résumé".into(),
        };
        let blame = Blame {
            lines: vec!["a".into(), "a".into(), fresh.clone()],
            commits: [("a".into(), commit("abc1234")), (fresh, commit("0000000"))].into(),
        };
        let notes = annotate(&blame, Lang::Fr);
        let labels: Vec<_> = notes.iter().map(|n| n.label.as_deref()).collect();
        assert!(labels[0].unwrap().starts_with("abc1234 Ada "));
        assert_eq!(labels[1..], [None, Some("Pas encore commité")]);
        let detail = notes[1].detail.as_deref().unwrap();
        assert!(detail.starts_with("Résumé\n\nabc1234 · Ada · "), "{detail}");
        assert_eq!(notes[2].detail, None);
    }
}

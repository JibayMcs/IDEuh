//! Fichiers modifiés par une conversation, dépliés sous sa ligne ; chacun ouvre son diff depuis le
//! début de la conversation. Le panneau des modifications s'en sert aussi pour son filtre.

use std::path::Path;

use chrono::{DateTime, Utc};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex};
use ideuh_core::conversations::Conversation;
use ideuh_core::core::executor;
use ideuh_core::review::{TouchedFile, conversation_files};

use super::ConversationsView;
use crate::ui::explorer::file_icon;
use crate::ui::git::changes::ChangesView;
use crate::ui::graph::flatten;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

pub(super) const FILE_HEIGHT: f32 = 24.;

/// Fichiers d'une conversation, lus dans son transcript.
pub(in crate::ui) struct Files {
    /// Dernière activité de la conversation à la lecture : au-delà, ils sont à relire.
    activity: Option<DateTime<Utc>>,
    /// `None` tant qu'ils n'ont pas été lus une première fois.
    pub result: Option<Result<Vec<TouchedFile>, SharedString>>,
}

/// Ligne de la liste.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Line {
    /// Rang parmi les conversations affichées.
    Conversation(usize),
    /// Fichier d'une conversation dépliée, par son rang.
    File(String, usize),
    /// À la place des fichiers : lecture en cours, échec, ou aucun.
    Note(String),
}

impl ConversationsView {
    /// Relie le panneau à celui des modifications, qui ouvre les diffs.
    pub fn set_changes(&mut self, changes: WeakEntity<ChangesView>) {
        self.changes = Some(changes);
    }

    pub(super) fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        for (index, conversation) in self.visible().into_iter().enumerate() {
            let id = &conversation.id;
            lines.push(Line::Conversation(index));
            if !self.expanded.contains(id) {
                continue;
            }
            match self.files.get(id).and_then(|f| f.result.as_ref()) {
                Some(Ok(files)) if !files.is_empty() => {
                    lines.extend((0..files.len()).map(|file| Line::File(id.clone(), file)));
                }
                _ => lines.push(Line::Note(id.clone())),
            }
        }
        lines
    }

    pub(super) fn toggle_files(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        self.refresh_files(cx);
        cx.notify();
    }

    /// Conversation du filtre des modifications : l'active, sinon la seule ouverte.
    pub(in crate::ui) fn filter_conversation(&self) -> Option<&Conversation> {
        let find = |id: &str| self.list.iter().find(|c| c.id == id);
        let active = self.active.as_deref().and_then(find);
        active.or_else(|| find(&self.target()?))
    }

    /// Le filtre des modifications suit ces fichiers, ou ne les suit plus.
    pub(in crate::ui) fn follow_files(&mut self, on: bool, cx: &mut Context<Self>) {
        self.followed = on;
        self.refresh_files(cx);
    }

    pub(in crate::ui) fn files_of(&self, id: &str) -> Option<&Files> {
        self.files.get(id)
    }

    #[cfg(all(test, unix))]
    pub(in crate::ui) fn set_files(&mut self, id: &str, paths: &[&str], cx: &mut Context<Self>) {
        let file = |path: &&str| TouchedFile {
            path: path.to_string(),
            created: false,
            exists: true,
            in_project: true,
        };
        let files = self.files.get_mut(id).unwrap();
        files.result = Some(Ok(paths.iter().map(file).collect()));
        cx.notify();
    }

    /// Relit les fichiers montrés dont la conversation a avancé.
    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        let followed = self.filter_conversation().filter(|_| self.followed);
        let followed = followed.map(|c| c.id.clone());
        let list = &self.list;
        let known = |id: &String| list.iter().any(|c| c.id == *id);
        self.expanded.retain(known);
        self.files.retain(|id, _| known(id));
        let shown = |c: &&Conversation| {
            self.expanded.contains(&c.id) || followed.as_deref() == Some(c.id.as_str())
        };
        let due: Vec<(String, DateTime<Utc>)> = list
            .iter()
            .filter(shown)
            .filter(|c| {
                let read = self.files.get(&c.id).and_then(|f| f.activity);
                read != Some(c.last_activity)
            })
            .map(|c| (c.id.clone(), c.last_activity))
            .collect();
        for (id, activity) in due {
            self.read_files(id, activity, cx);
        }
    }

    fn read_files(&mut self, id: String, activity: DateTime<Utc>, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        // Les fichiers déjà lus restent affichés en attendant.
        let files = self.files.entry(id.clone()).or_insert(Files {
            activity: None,
            result: None,
        });
        files.activity = Some(activity);
        let asked = id.clone();
        let reading =
            executor::spawn(async move { conversation_files(&core, &root, &asked).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie depuis.
                if let Some(files) = this.files.get_mut(&id)
                    && files.activity == Some(activity)
                {
                    files.result = Some(result.map_err(SharedString::from));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Dessin
    // -----------------------------------------------------------------------

    /// Déplie ou replie les fichiers d'une conversation ; une place vide tant qu'elle n'a rien fait.
    pub(super) fn files_button(
        &self,
        conversation: &Conversation,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = conversation.id.clone();
        let icon = match self.expanded.contains(&id) {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        div()
            .w(px(20.))
            .flex_none()
            .when(conversation.has_transcript, |place| {
                place.child(
                    Button::new(SharedString::from(format!("fichiers-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(icon)
                        .tooltip(t("claude.conversations.filesTitle"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_files(&id, cx);
                        })),
                )
            })
    }

    pub(super) fn note_line(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let line = h_flex()
            .h(px(FILE_HEIGHT))
            .w_full()
            .pl_8()
            .pr_2()
            .text_xs()
            .text_color(theme.muted_foreground);
        match self.files.get(id).and_then(|f| f.result.as_ref()) {
            None => line.child(Spinner::new().xsmall()),
            Some(Ok(_)) => line.child(t("claude.conversations.noFiles")),
            Some(Err(error)) => line
                .text_color(theme.danger)
                .child(div().min_w_0().truncate().child(error.clone())),
        }
        .into_any_element()
    }

    pub(super) fn file_line(&self, id: &str, index: usize, cx: &Context<Self>) -> AnyElement {
        let files = self.files.get(id).and_then(|f| f.result.as_ref());
        let Some(file) = files.and_then(|f| f.as_ref().ok()?.get(index)) else {
            return div().h(px(FILE_HEIGHT)).into_any_element();
        };
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let root = self.workspace.read(cx).root();
        let path = Path::new(&file.path);
        let relative = root.and_then(|root| path.strip_prefix(root).ok());
        let relative = relative.unwrap_or(path).display().to_string();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let dir = Path::new(&relative).parent().unwrap_or(Path::new(""));
        let dir = dir.display().to_string();
        // Créé, disparu depuis, ou modifié : mêmes couleurs que dans le panneau des modifications.
        let color = match (file.exists, file.created) {
            (false, _) => theme.danger,
            (true, true) => theme.success,
            (true, false) => theme.foreground,
        };
        let hint = format!("{relative}\n{}", t("claude.conversations.diffTitle"));
        let (id, path) = (id.to_string(), file.path.clone());
        h_flex()
            .id(SharedString::from(format!("fichier-{id}-{index}")))
            .h(px(FILE_HEIGHT))
            .w_full()
            .gap_1p5()
            .pl_8()
            .pr_2()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(img(file_icon(&name, theme.is_dark())).size_4().flex_none())
            .child(
                div()
                    .flex_none()
                    .text_color(color)
                    .when(!file.exists, |name| name.line_through())
                    .child(name.into_owned()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(dir),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.show_file_diff(&id, &path, cx);
            }))
            .into_any_element()
    }

    /// Diff d'un fichier entre le début de la conversation et maintenant.
    pub(super) fn show_file_diff(&mut self, id: &str, path: &str, cx: &mut Context<Self>) {
        if let Some(changes) = &self.changes {
            let _ = changes.update(cx, |changes, cx| {
                changes.show_conversation_diff(id, path, cx);
            });
        }
    }
}

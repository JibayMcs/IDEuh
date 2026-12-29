//! Annotations d'un fichier (blame) dans la marge de l'éditeur : commit, auteur et date en tête de
//! chaque groupe de lignes. Les groupes et leurs étiquettes viennent du cœur (`git_model::blame`).
//!
//! Relues quand l'état Git change ou que le fichier est enregistré. Entre les deux, l'éditeur les
//! déplace avec leurs lignes. Un clic dans la colonne montre le commit de la ligne.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Hsla, SharedString, Subscription, Window};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Theme, WindowExt};
use ideuh_core::core::executor;
use ideuh_core::git::{Blame, git_blame};
use ideuh_core::git_model::blame::{blocks, is_uncommitted, label};
use ideuh_core::i18n::Lang;
use ideuh_core::platform::Slash;

use super::render::date_time;
use crate::editor::{Annotation, EditorEvent, EditorView, GutterArea};
use crate::ui::git::GitProject;
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t};

/// Annotation d'une ligne.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Note {
    /// Étiquette, sur la première ligne d'un groupe seulement.
    pub label: Option<SharedString>,
    /// Détail du commit, au clic ; rien pour une ligne pas encore commitée.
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

/// Ce que l'éditeur affiche : les étiquettes, chacune à sa ligne.
fn margin(notes: &[Note], color: Hsla) -> Vec<Annotation> {
    let label = |(line, note): (u32, &Note)| {
        let text = note.label.clone()?;
        Some(Annotation { line, text, color })
    };
    (1..).zip(notes).filter_map(label).collect()
}

/// Fichier annoté.
#[derive(Default)]
struct Shown {
    /// Une par ligne du fichier enregistré ; `None` tant qu'elles ne sont pas lues.
    notes: Option<Vec<Note>>,
    /// Numéro de la dernière lecture lancée : une plus ancienne est ignorée.
    ticket: u64,
}

/// Annotations des fichiers ouverts d'un projet.
pub(super) struct BlameMargin {
    git: Entity<GitProject>,
    editor: Entity<EditorView>,
    shown: HashMap<PathBuf, Shown>,
    /// État Git pour lequel elles ont été lues.
    revision: u64,
    ticket: u64,
    _subscriptions: [Subscription; 3],
}

impl BlameMargin {
    pub fn new(
        git: Entity<GitProject>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut color = cx.theme().muted_foreground;
        let subscriptions = [
            cx.observe_in(&git, window, |this, git, window, cx| {
                let revision = git.read(cx).revision();
                if this.revision != revision {
                    this.revision = revision;
                    this.reload(window, cx);
                }
            }),
            cx.subscribe_in(&editor, window, Self::editor_event),
            // La couleur est donnée à l'éditeur avec le texte.
            cx.observe_global_in::<Theme>(window, move |this, window, cx| {
                let now = cx.theme().muted_foreground;
                if color != now {
                    color = now;
                    this.reload(window, cx);
                }
            }),
        ];
        let revision = git.read(cx).revision();
        Self {
            git,
            editor,
            shown: HashMap::new(),
            revision,
            ticket: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_shown(&self, path: &Path) -> bool {
        self.shown.contains_key(path)
    }

    #[cfg(all(test, unix))]
    pub fn notes(&self, path: &Path) -> Option<&[Note]> {
        self.shown.get(path)?.notes.as_deref()
    }

    /// Montre ou masque les annotations d'un fichier ouvert.
    pub fn toggle(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_shown(path) {
            return self.hide(path, cx);
        }
        if self.git.read(cx).repo_of(path).is_none() {
            window.push_notification(Notification::warning(t("git.notRepo")), cx);
            return;
        }
        if self.editor.read(cx).is_dirty(path) {
            window.push_notification(Notification::info(t("native.git.blameSaved")), cx);
        }
        self.shown.insert(path.to_path_buf(), Shown::default());
        self.load(path, window, cx);
        cx.notify();
    }

    fn hide(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.shown.remove(path).is_some() {
            self.editor.update(cx, |editor, cx| {
                editor.set_annotations(path, Vec::new(), cx)
            });
            cx.notify();
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<_> = self.shown.keys().cloned().collect();
        for path in paths {
            self.load(&path, window, cx);
        }
    }

    fn load(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let Some(dir) = git.repo_of(path).map(|repo| repo.dir.clone()) else {
            return self.hide(path, cx);
        };
        let core = git.core(cx);
        let Some(shown) = self.shown.get_mut(path) else {
            return;
        };
        self.ticket += 1;
        let ticket = self.ticket;
        shown.ticket = ticket;
        let (path, file) = (path.to_path_buf(), path.slash());
        let reading = executor::spawn(async move { git_blame(&core, &dir, file).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(shown) = this.shown.get_mut(&path).filter(|s| s.ticket == ticket) else {
                    return;
                };
                let blame = match result {
                    Ok(blame) => blame,
                    Err(error) => {
                        this.hide(&path, cx);
                        window.push_notification(Notification::error(error), cx);
                        return;
                    }
                };
                // Celles affichées ont suivi la frappe, pas celles du disque : on attend
                // l'enregistrement.
                if shown.notes.is_some() && this.editor.read(cx).is_dirty(&path) {
                    return;
                }
                let notes = annotate(&blame, lang());
                let labels = margin(&notes, cx.theme().muted_foreground);
                shown.notes = Some(notes);
                this.editor
                    .update(cx, |editor, cx| editor.set_annotations(&path, labels, cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn editor_event(
        &mut self,
        editor: &Entity<EditorView>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Saved { path } => self.load(path, window, cx),
            EditorEvent::Closed { path } => self.hide(path, cx),
            EditorEvent::Renamed { from, to } => {
                if self.is_shown(from) {
                    self.hide(from, cx);
                    self.shown.insert(to.clone(), Shown::default());
                    self.load(to, window, cx);
                }
            }
            // Les lignes d'un texte modifié ne sont plus celles qui ont été annotées.
            EditorEvent::GutterClicked {
                path,
                line,
                area: GutterArea::Annotations,
            } if !editor.read(cx).is_dirty(path) => {
                let notes = self.shown.get(path).and_then(|shown| shown.notes.as_ref());
                let note = notes.and_then(|notes| notes.get(line.checked_sub(1)? as usize));
                if let Some(detail) = note.and_then(|note| note.detail.clone()) {
                    window.push_notification(Notification::info(detail), cx);
                }
            }
            _ => {}
        }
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
        let shown = margin(&notes, gpui::black());
        assert_eq!(shown.iter().map(|a| a.line).collect::<Vec<_>>(), [1, 3]);
    }
}

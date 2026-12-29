//! Marges de l'éditeur : lignes ajoutées, modifiées ou supprimées depuis HEAD, à mesure de la
//! frappe, et blocs de conflit d'un fichier en cours de fusion, avec un bandeau vers leur
//! résolution.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Entity, Hsla, Subscription, Task, Window};
use gpui_component::{ActiveTheme, Colorize, Theme};
use ideuh_core::core::{Core, executor};
use ideuh_core::fs::FileContent;
use ideuh_core::git::{ChangeKind, git_file_at};
use ideuh_core::git_cli::Hunk;
use ideuh_core::git_model::conflicts::{RegionKind, parse_conflicts};
use ideuh_core::git_model::file_diff::{hunks, unix_lines};
use ideuh_core::platform::Slash;

use crate::editor::{EditorEvent, EditorView, Layer, LineMark, Notice};
use crate::theme::palette;
use crate::ui::git::{GitProject, conflicts};
use crate::ui::i18n::t;

/// Attente après une frappe : pas une comparaison par caractère.
const EDIT_DELAY: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Added,
    Modified,
    /// Des lignes manquent sous celle-ci, ou au-dessus de la première.
    Deleted,
}

/// Lignes à marquer (à partir de 1) pour ces blocs.
pub(super) fn marked_lines(hunks: &[Hunk]) -> Vec<(u32, Mark)> {
    let mut marks = Vec::new();
    for hunk in hunks {
        if hunk.new_lines == 0 {
            marks.push((hunk.new_start.max(1), Mark::Deleted));
            continue;
        }
        let mark = match hunk.old_lines {
            0 => Mark::Added,
            _ => Mark::Modified,
        };
        let lines = hunk.new_start..hunk.new_start + hunk.new_lines;
        marks.extend(lines.map(|line| (line, mark)));
    }
    marks
}

/// Fichier ouvert.
#[derive(Default)]
struct Entry {
    /// Texte de HEAD ; `None` s'il n'y est pas, ou n'est pas du texte.
    head: Option<Arc<str>>,
    /// `head` est celui de l'état Git courant.
    fresh: bool,
    /// Comparaison en cours ; la remplacer l'abandonne.
    task: Option<Task<()>>,
}

pub struct Margins {
    git: Entity<GitProject>,
    editor: Entity<EditorView>,
    entries: HashMap<PathBuf, Entry>,
    revision: u64,
    _subscriptions: [Subscription; 3],
}

/// Texte de HEAD d'un fichier.
async fn head(core: Core, dir: String, path: String) -> Option<Arc<str>> {
    match git_file_at(&core, &dir, "HEAD".into(), path).await {
        Ok(Some(FileContent::Text { content })) => Some(unix_lines(content).into()),
        _ => None,
    }
}

impl Margins {
    pub fn new(
        git: Entity<GitProject>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut colors = palette(cx).git_modified;
        let subscriptions = [
            cx.observe(&git, |this, git, cx| {
                let revision = git.read(cx).revision();
                if this.revision != revision {
                    this.revision = revision;
                    this.reload(cx);
                }
            }),
            cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| match event {
                EditorEvent::Loaded { path } => {
                    this.entries.insert(path.clone(), Entry::default());
                    this.show_notice(path, cx);
                    this.compare(path, Duration::ZERO, cx);
                }
                EditorEvent::Edited { path } => this.compare(path, EDIT_DELAY, cx),
                EditorEvent::Renamed { from, to } => {
                    this.close(from, cx);
                    this.entries.insert(to.clone(), Entry::default());
                    this.show_notice(to, cx);
                    this.compare(to, Duration::ZERO, cx);
                }
                EditorEvent::Closed { path } => this.close(path, cx),
                _ => {}
            }),
            // Les couleurs sont données à l'éditeur avec les marques.
            cx.observe_global_in::<Theme>(window, move |this, _, cx| {
                let now = palette(cx).git_modified;
                if colors != now {
                    colors = now;
                    this.reload(cx);
                }
            }),
        ];
        let revision = git.read(cx).revision();
        Self {
            git,
            editor,
            entries: HashMap::new(),
            revision,
            _subscriptions: subscriptions,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.entries.keys().cloned().collect();
        for path in paths {
            if let Some(entry) = self.entries.get_mut(&path) {
                entry.fresh = false;
            }
            self.show_notice(&path, cx);
            self.compare(&path, Duration::ZERO, cx);
        }
    }

    fn close(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.entries.remove(path);
        self.editor.update(cx, |editor, cx| {
            editor.set_marks(path, Layer::Git, Vec::new(), cx);
            editor.set_marks(path, Layer::Conflicts, Vec::new(), cx);
            editor.set_notice(path, None, cx);
        });
    }

    fn is_conflicted(&self, path: &Path, cx: &App) -> bool {
        let change = self.git.read(cx).change(&path.slash());
        change.is_some_and(|change| change.kind == ChangeKind::Conflicted)
    }

    fn show_notice(&self, path: &Path, cx: &mut Context<Self>) {
        let notice = self.is_conflicted(path, cx).then(|| {
            let (git, editor) = (self.git.clone(), self.editor.clone());
            let path = path.slash();
            Notice {
                text: t("conflicts.title"),
                button: t("conflicts.open"),
                action: std::rc::Rc::new(move |_, cx| {
                    conflicts::open(&git, &editor, Some(path.clone()), cx);
                }),
            }
        });
        self.editor
            .update(cx, |editor, cx| editor.set_notice(path, notice, cx));
    }

    /// Compare le texte de l'éditeur à HEAD, après `delay`, et pose les marques.
    fn compare(&mut self, path: &Path, delay: Duration, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get_mut(path) else {
            return;
        };
        let path = path.to_path_buf();
        entry.task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let reading = this.update(cx, |this, cx| {
                let entry = this.entries.get(&path)?;
                if entry.fresh {
                    return None;
                }
                let git = this.git.read(cx);
                let dir = git.repo_of(&path)?.dir.clone();
                Some(executor::spawn(head(git.core(cx), dir, path.slash())))
            });
            let Ok(reading) = reading else { return };
            if let Some(reading) = reading {
                let head = reading.await.ok().flatten();
                let _ = this.update(cx, |this, _| {
                    if let Some(entry) = this.entries.get_mut(&path) {
                        entry.head = head;
                        entry.fresh = true;
                    }
                });
            }
            let comparing = this.update(cx, |this, cx| {
                let head = this.entries.get(&path)?.head.clone();
                let text = this.editor.read(cx).state(&path)?.read(cx).text().clone();
                let conflicted = this.is_conflicted(&path, cx);
                Some(executor::spawn_blocking(move || {
                    let text = text.to_string();
                    let changed = head.and_then(|head| hunks(&head, &text).ok());
                    let blocks = match conflicted {
                        true => parse_conflicts(&text),
                        false => Vec::new(),
                    };
                    // Dans un fichier en conflit, les marqueurs seraient tous des lignes ajoutées.
                    let changed = changed.filter(|_| blocks.is_empty()).unwrap_or_default();
                    (marked_lines(&changed), blocks)
                }))
            });
            let Ok(Some(comparing)) = comparing else {
                return;
            };
            let Ok((marks, blocks)) = comparing.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let color = |mark| {
                    let colors = palette(cx);
                    let hex = match mark {
                        Mark::Added => colors.git_added,
                        Mark::Modified => colors.git_modified,
                        Mark::Deleted => colors.git_deleted,
                    };
                    Hsla::parse_hex(hex).unwrap_or_default()
                };
                let marks = marks.into_iter();
                let marks = marks.map(|(line, mark)| LineMark::new(line).strip(color(mark)));
                let marks = marks.collect();
                let regions = blocks.iter().flat_map(|block| block.regions());
                let conflicts = regions.flat_map(|region| {
                    let color = region_color(region.kind, cx);
                    let lines = region.lines.start as u32..region.lines.end as u32;
                    lines.map(move |line| LineMark::new(line).background(color))
                });
                let conflicts = conflicts.collect();
                this.editor.update(cx, |editor, cx| {
                    editor.set_marks(&path, Layer::Git, marks, cx);
                    editor.set_marks(&path, Layer::Conflicts, conflicts, cx);
                });
            });
        }));
    }
}

/// Fond d'une partie d'un bloc de conflit : le nôtre en vert, le leur en bleu.
pub(in crate::ui::git) fn region_color(kind: RegionKind, cx: &App) -> Hsla {
    let theme = cx.theme();
    match kind {
        RegionKind::OursMarker => theme.success.opacity(0.3),
        RegionKind::Ours => theme.success.opacity(0.14),
        RegionKind::Theirs => theme.info.opacity(0.14),
        RegionKind::TheirsMarker => theme.info.opacity(0.3),
        RegionKind::BaseMarker | RegionKind::Base | RegionKind::Separator => {
            theme.muted_foreground.opacity(0.15)
        }
    }
}

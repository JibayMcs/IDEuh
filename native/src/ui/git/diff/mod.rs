//! Vue diff d'un fichier, dans un onglet du centre : deux colonnes ou une seule, entre le disque et
//! HEAD, ou entre deux commits au choix. Les blocs d'un fichier modifié peuvent être écartés du
//! prochain commit, ou annulés. [`margins`] pose les mêmes différences dans la marge de l'éditeur.

pub mod margins;
mod render;
mod source;
#[cfg(all(test, unix))]
mod tests;

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, Global, KeyBinding, Subscription,
    WeakEntity, actions,
};
use gpui_component::diff::{DiffLinePosition, DiffMode, DiffSide, DiffState};
use ideuh_core::core::executor;
use ideuh_core::git::{ChangeKind, CommitInfo, git_log};
use ideuh_core::git_cli::Hunk;

use self::source::Content;
pub use self::source::{Rev, Source};
use super::GitProject;
use super::changes::ChangesView;
use crate::ui::graph::flatten;
use crate::ui::graph::pages::OpenPage;
use crate::ui::i18n::t_with;
use crate::ui::icons::IconName;

actions!(ideuh_diff, [NextBlock, PreviousBlock]);

const CONTEXT: &str = "IdeuhDiff";
/// Lignes inchangées montrées autour de chaque bloc.
const CONTEXT_LINES: usize = 3;
/// Commits du fichier proposés dans le choix des versions.
const COMMITS: usize = 50;
/// Chemin donné au fichier dans le patch du cœur.
const PATCH_PATH: &str = "f";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f7", NextBlock, Some(CONTEXT)),
        KeyBinding::new("shift-f7", PreviousBlock, Some(CONTEXT)),
    ]);
}

/// Dernière présentation choisie, reprise par les diffs ouverts ensuite.
struct LastMode(DiffMode);

impl Global for LastMode {}

/// Page du diff de `source`. `panel` : le panneau des modifications, pour écarter ou annuler des
/// blocs.
pub fn page(
    git: &Entity<GitProject>,
    panel: Option<WeakEntity<ChangesView>>,
    source: Source,
) -> OpenPage {
    let name = source.path.rsplit('/').next().unwrap_or(&source.path);
    let (key, title) = if source.is_working() {
        (format!("diff:{}", source.path), name.to_string())
    } else if let Rev::Conversation { id, .. } = &source.from {
        let title = format!("{name} ({})", source.from.label());
        (format!("review:{id}:{}", source.path), title)
    } else if source.to == Rev::Disk {
        let since = t_with(
            "native.git.diff.since",
            &[("version", &source.from.label())],
        );
        (format!("task:{}", source.path), format!("{name} ({since})"))
    } else {
        let id = match &source.to {
            Rev::Commit { id, .. } => id.as_str(),
            _ => "",
        };
        let title = format!("{name} ({})", source.to.label());
        (format!("diff:{}@{id}", source.path), title)
    };
    let (git, shown) = (git.clone(), source.clone());
    OpenPage {
        key,
        title: title.into(),
        icon: IconName::FileDiff,
        build: Rc::new(move |_, cx| {
            let (git, panel, source) = (git.clone(), panel.clone(), source.clone());
            let view = cx.new(|cx| DiffPage::new(git, panel, source, cx));
            let focus = view.focus_handle(cx);
            (view.into(), focus)
        }),
        // Les versions choisies depuis laissent la place à celles demandées.
        again: Rc::new(move |view, _, cx| {
            if let Ok(view) = view.clone().downcast::<DiffPage>() {
                view.update(cx, |page, cx| page.show_source(shown.clone(), cx));
            }
        }),
    }
}

/// Ouvre l'onglet du diff.
pub fn open(
    git: &Entity<GitProject>,
    panel: Option<WeakEntity<ChangesView>>,
    source: Source,
    cx: &mut App,
) {
    let page = page(git, panel, source);
    let workspace = git.read(cx).workspace().clone();
    workspace.update(cx, |_, cx| cx.emit(page));
}

pub struct DiffPage {
    git: Entity<GitProject>,
    panel: Option<WeakEntity<ChangesView>>,
    source: Source,
    /// Début de la conversation dont vient ce diff : reste proposé dans le choix des versions.
    conversation: Option<Rev>,
    /// État Git pour lequel le contenu a été lu.
    revision: u64,
    /// Numéro de la dernière lecture : une plus ancienne est ignorée.
    ticket: u64,
    content: Option<Content>,
    /// Contenu pas encore dessiné : ses colonnes prennent la largeur mesurée à l'image précédente.
    fresh: bool,
    diff: Entity<DiffState>,
    commits: Vec<CommitInfo>,
    _subscriptions: Vec<Subscription>,
}

impl DiffPage {
    pub fn new(
        git: Entity<GitProject>,
        panel: Option<WeakEntity<ChangesView>>,
        source: Source,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = cx.try_global::<LastMode>().map_or(DiffMode::Split, |m| m.0);
        let diff = cx.new(|cx| {
            let state = DiffState::new([], cx).with_mode(mode);
            state.with_context_lines(Some(CONTEXT_LINES))
        });
        let mut subscriptions = vec![
            cx.observe(&git, |this, _, cx| this.git_changed(cx)),
            cx.observe(&diff, |_, _, cx| cx.notify()),
        ];
        subscriptions.push(cx.on_release(|this, cx| {
            if this.source.is_working() {
                let path = this.source.path.clone();
                this.git.update(cx, |git, cx| git.unview(&path, cx));
            }
        }));
        // Blocs écartés.
        let shown = panel.as_ref().and_then(WeakEntity::upgrade);
        subscriptions.extend(shown.map(|panel| cx.observe(&panel, |_, _, cx| cx.notify())));
        let revision = git.read(cx).revision();
        let mut this = Self {
            git,
            panel,
            conversation: conversation_of(&source),
            source,
            revision,
            ticket: 0,
            content: None,
            fresh: false,
            diff,
            commits: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this.read_commits(cx);
        this
    }

    fn git_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let revision = self.git.read(cx).revision();
        if self.revision == revision {
            return;
        }
        self.revision = revision;
        if !(self.source.from.is_fixed() && self.source.to.is_fixed()) {
            self.reload(cx);
            self.read_commits(cx);
        }
    }

    /// Les blocs se choisissent et s'annulent un par un : modifications d'un fichier du dépôt
    /// affiché, présent dans HEAD.
    fn has_choices(&self, cx: &App) -> bool {
        let git = self.git.read(cx);
        self.panel.is_some()
            && self.source.is_working()
            && git.dir() == Some(self.source.dir.as_str())
            && git
                .change(&self.source.path)
                .is_some_and(|change| change.kind == ChangeKind::Modified)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.ticket += 1;
        let ticket = self.ticket;
        let choices = self.has_choices(cx);
        let core = self.git.read(cx).core(cx);
        let reading = executor::spawn(source::read(core, self.source.clone(), choices));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                if this.ticket == ticket {
                    this.show(result.unwrap_or_else(Content::note), choices, cx);
                }
            });
        })
        .detach();
    }

    fn show(&mut self, mut content: Content, choices: bool, cx: &mut Context<Self>) {
        if choices && let Some(panel) = &self.panel {
            let _ = panel.update(cx, |panel, cx| {
                panel.hunks_read(&self.source.path, &content.hunks, cx);
            });
        }
        let files = std::mem::take(&mut content.files);
        let same = matches!(&self.content, Some(shown) if shown.patch == content.patch);
        if !same {
            self.diff.update(cx, |diff, cx| {
                // Le bloc annulé disparaît, la vue reste où elle était.
                let top = diff.top_visible_line(DiffSide::Modified);
                diff.set_files(files, cx);
                if let Some(top) = top.filter(|top| top.line() > 1) {
                    diff.scroll_to_line(top, cx);
                }
            });
        }
        self.content = Some(content);
        self.fresh = true;
        cx.notify();
    }

    fn read_commits(&mut self, cx: &mut Context<Self>) {
        let core = self.git.read(cx).core(cx);
        let Source { dir, path, .. } = self.source.clone();
        let reading =
            executor::spawn(
                async move { git_log(&core, &dir, 0, COMMITS, Some(path), None).await },
            );
        cx.spawn(async move |this, cx| {
            // Sans la liste, le diff demandé reste lisible.
            if let Ok(commits) = flatten(reading.await) {
                let _ = this.update(cx, |this, cx| {
                    this.commits = commits;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Change les versions comparées.
    pub fn compare(&mut self, from: Rev, to: Rev, cx: &mut Context<Self>) {
        let source = Source {
            from,
            to,
            ..self.source.clone()
        };
        self.show_source(source, cx);
    }

    fn show_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.source != source {
            self.conversation = conversation_of(&source).or(self.conversation.take());
            self.source = source;
            self.reload(cx);
            cx.notify();
        }
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        cx.set_global(LastMode(mode));
        self.diff.update(cx, |diff, cx| diff.set_mode(mode, cx));
    }

    fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| {
            let lines = match diff.context_lines() {
                Some(_) => None,
                None => Some(CONTEXT_LINES),
            };
            diff.set_context_lines(lines, cx);
        });
    }

    fn go(&mut self, next: bool, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| match next {
            true => diff.next_change(cx),
            false => diff.previous_change(cx),
        });
    }
}

fn conversation_of(source: &Source) -> Option<Rev> {
    let from = Some(&source.from);
    from.filter(|rev| matches!(rev, Rev::Conversation { .. }))
        .cloned()
}

/// Dernière ligne d'un bloc à l'écran : ses actions sont dessous.
fn last_line(hunk: &Hunk, mode: DiffMode) -> DiffLinePosition {
    // En deux colonnes, la plus longue descend le plus bas ; en une seule, les lignes ajoutées
    // suivent les lignes retirées.
    let modified = match mode {
        DiffMode::Split => hunk.new_lines >= hunk.old_lines,
        _ => hunk.new_lines > 0,
    };
    let (side, start, count) = if modified {
        (DiffSide::Modified, hunk.new_start, hunk.new_lines)
    } else {
        (DiffSide::Original, hunk.old_start, hunk.old_lines)
    };
    let line = (start + count).saturating_sub(1);
    DiffLinePosition::new(PATCH_PATH, side, line as usize)
}

impl Focusable for DiffPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.focus_handle(cx)
    }
}

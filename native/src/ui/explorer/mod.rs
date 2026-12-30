//! Volet explorateur d'un projet : arbre paresseux et virtualisé, tenu à jour par la surveillance
//! du cœur, colorié par l'état Git, avec les actions sur les fichiers.
//!
//! L'état de l'arbre est dans [`tree`] (testé sans affichage) ; ici, le dessin, le clavier, les
//! menus et les appels au cœur, toujours hors du fil principal. Un fichier s'ouvre dans l'éditeur
//! donné à la création.

mod actions;
mod drag;
mod icons;
mod panel;
#[cfg(test)]
mod tests;
pub mod tree;

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, Render,
    ScrollStrategy, StatefulInteractiveElement, Styled, Subscription, Task,
    UniformListScrollHandle, Window, actions as gpui_actions, div, img, px, uniform_list,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::{ActiveTheme, Colorize, Icon, Sizable};
use ideuh_core::core::{CoreEvent, ProjectEvent, executor};
use ideuh_core::git::{self, ChangeKind};
use ideuh_core::platform::Slash;
use ideuh_core::{fs, local_store, repos};

use self::drag::{DraggedEntry, Ghost, Hover, highlight};
use self::tree::{Reads, Row, Tree, is_under};
use super::i18n::t;
use super::icons::IconName;
use super::refactor::Renamed;
use crate::app::saver::Saver;
use crate::app::{Status, Workspace};
use crate::editor::EditorView;
use crate::theme::{self, Palette};

pub use icons::load as load_icon;

/// Icône d'un fichier d'après son nom, à donner à `img`.
pub fn file_icon(name: &str, dark: bool) -> &'static str {
    icons::asset_path(name, false, false, dark)
}

const KEY_CONTEXT: &str = "IdeuhExplorer";
/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation.
const ROW_HEIGHT: f32 = 24.;
const INDENT: f32 = 14.;

gpui_actions!(
    ideuh_explorer,
    [
        SelectPrevious,
        SelectNext,
        SelectFirst,
        SelectLast,
        ExpandOrEnter,
        CollapseOrLeave,
        Activate,
        Rename,
        MoveToTrash,
        CopyFile,
        CutFile,
        PasteFiles
    ]
);

/// Fichier à montrer dans l'arbre, demandé au projet : le volet s'affiche et l'arbre se déplie.
#[derive(Debug, Clone)]
pub struct RevealInTree(pub PathBuf);

impl EventEmitter<RevealInTree> for Workspace {}

/// L'explorateur a changé ce que Git ignore : les états Git sont à relire.
pub struct IgnoreChanged;

impl EventEmitter<IgnoreChanged> for ExplorerView {}

/// Raccourcis de l'arbre (et de l'éditeur qu'il remplit), à déclarer une fois.
pub fn init(cx: &mut App) {
    // Hors de la saisie d'un nom, qui garde ses flèches, sa touche Entrée et sa touche Suppr.
    let context = Some("IdeuhExplorer && !Input");
    let [copy, cut, paste] = if cfg!(target_os = "macos") {
        ["cmd-c", "cmd-x", "cmd-v"]
    } else {
        ["ctrl-c", "ctrl-x", "ctrl-v"]
    };
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("home", SelectFirst, context),
        KeyBinding::new("end", SelectLast, context),
        KeyBinding::new("right", ExpandOrEnter, context),
        KeyBinding::new("left", CollapseOrLeave, context),
        KeyBinding::new("enter", Activate, context),
        KeyBinding::new("f2", Rename, context),
        KeyBinding::new("delete", MoveToTrash, context),
        KeyBinding::new(copy, CopyFile, context),
        KeyBinding::new(cut, CutFile, context),
        KeyBinding::new(paste, PasteFiles, context),
    ]);
}

pub struct ExplorerView {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    /// `None` tant que le projet n'est pas prêt.
    tree: Option<Tree>,
    /// Saisie d'un nom (création ou renommage).
    input: Entity<InputState>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Lecture des états Git en cours ; `true` : à relancer à son arrivée.
    reading_git: Option<bool>,
    /// Faire défiler jusqu'au curseur dès que sa ligne existe (élément créé ou renommé).
    follow_cursor: bool,
    /// Dossiers des dépôts Git du projet.
    repos: Vec<String>,
    /// Éléments coupés puis collés, dont le déplacement n'est pas encore fait.
    moving_cut: Vec<String>,
    hover: Hover,
    /// Dossier survolé par un glisser, qui va se déplier.
    opening: Option<Task<()>>,
    /// Derniers dossiers dépliés enregistrés ; `None` tant que ceux de la session ne sont pas lus.
    saved: Option<Vec<String>>,
    saver: Option<Saver<Vec<String>>>,
    _subscriptions: [Subscription; 6],
}

impl ExplorerView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = [
            cx.observe(&workspace, |this, _, cx| this.follow_project(cx)),
            // Seulement les événements de ce projet : la portée est déjà respectée.
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::Project {
                    event: ProjectEvent::FsChanged(change),
                    ..
                } = event
                {
                    let Some(tree) = &mut this.tree else {
                        return;
                    };
                    let reads = tree.changed(&change.paths);
                    this.read(reads, cx);
                    if change.git || !change.paths.is_empty() {
                        this.refresh_git(cx);
                    }
                }
            }),
            cx.subscribe(&workspace, |this, _, renamed: &Renamed, cx| {
                this.follow_renames(&renamed.0, cx);
            }),
            // Fichier ouvert surligné, point des modifications non enregistrées.
            cx.observe(&editor, |_, _, cx| cx.notify()),
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                    // Comme un clic ailleurs : la saisie est abandonnée.
                    InputEvent::Blur => this.cancel_edit(cx),
                    InputEvent::Change | InputEvent::Focus => {}
                }
            }),
            cx.observe_self(Self::save_expanded),
        ];
        let mut this = Self {
            workspace,
            editor,
            tree: None,
            input,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            reading_git: None,
            follow_cursor: false,
            repos: Vec::new(),
            moving_cut: Vec::new(),
            hover: Hover::default(),
            opening: None,
            saved: None,
            saver: None,
            _subscriptions: subscriptions,
        };
        this.follow_project(cx);
        this
    }

    /// État de l'arbre ; `None` tant que le projet n'est pas prêt.
    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref()
    }

    /// Crée l'arbre quand le projet de l'onglet est prêt (racine canonique, autorisée).
    fn follow_project(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        if *workspace.status() != Status::Ready {
            return;
        }
        let Some(root) = workspace.root().map(|root| root.slash()) else {
            return;
        };
        if self.tree.as_ref().is_some_and(|tree| tree.root() == root) {
            return;
        }
        self.restore_expanded(root.clone(), cx);
        let (tree, reads) = Tree::new(root);
        self.tree = Some(tree);
        self.read(reads, cx);
        self.refresh_git(cx);
        cx.notify();
    }

    /// Redéplie les dossiers de la dernière session qui existent encore.
    fn restore_expanded(&mut self, root: String, cx: &mut Context<Self>) {
        let core = self.workspace.read(cx).core().clone();
        let (keeper, project) = (core.clone(), root.clone());
        self.saved = None;
        self.saver = Some(Saver::new(
            "dossiers dépliés",
            move |dirs: Vec<String>| local_store::save_expanded(&keeper, &project, &dirs),
        ));
        let asked = root.clone();
        let reading = executor::spawn_blocking(move || {
            let mut dirs = local_store::expanded(&core, &asked)?;
            dirs.retain(|dir| is_under(dir, &asked) && Path::new(dir).is_dir());
            Ok::<_, ideuh_core::error::Error>(dirs)
        });
        cx.spawn(async move |this, cx| {
            let dirs = match reading.await {
                Ok(Ok(dirs)) => dirs,
                Ok(Err(e)) => {
                    eprintln!("[ideuh] dossiers dépliés non retrouvés : {e}");
                    Vec::new()
                }
                Err(_) => return,
            };
            let _ = this.update(cx, |this, cx| {
                let Some(tree) = this.tree.as_mut().filter(|tree| tree.root() == root) else {
                    return;
                };
                // Dépliés entre-temps : ils sont à enregistrer.
                let already = tree.expanded().len() > 1;
                let reads = tree.restore(dirs);
                this.saved = Some(match already {
                    true => Vec::new(),
                    false => tree.expanded(),
                });
                this.read(reads, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Enregistre les dossiers dépliés s'ils ont changé depuis la dernière fois.
    fn save_expanded(&mut self, _: &mut Context<Self>) {
        let (Some(tree), Some(saved), Some(saver)) = (&self.tree, &mut self.saved, &self.saver)
        else {
            return;
        };
        let expanded = tree.expanded();
        if *saved != expanded {
            saved.clone_from(&expanded);
            saver.save(expanded);
        }
    }

    fn read(&mut self, dirs: Reads, cx: &mut Context<Self>) {
        for dir in dirs {
            let core = self.workspace.read(cx).core().clone();
            let path = dir.clone();
            let reading = executor::spawn(async move { fs::read_dir(&core, &path).await });
            cx.spawn(async move |this, cx| {
                let entries = reading.await.ok().and_then(Result::ok);
                let _ = this.update(cx, |this, cx| {
                    let Some(tree) = &mut this.tree else {
                        return;
                    };
                    let more = tree.receive(&dir, entries);
                    if this.follow_cursor
                        && let Some(row) = tree.cursor().and_then(|c| tree.position(c))
                    {
                        this.scroll.scroll_to_item(row, ScrollStrategy::Center);
                        this.follow_cursor = false;
                    }
                    this.read(more, cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Relit les états Git de tous les dépôts du projet. Une seule lecture à la fois : elle peut
    /// être longue sur un gros dépôt, et la surveillance parle souvent.
    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.reading_git {
            *again = true;
            return;
        }
        let Some(root) = self.tree.as_ref().map(|tree| tree.root().to_string()) else {
            return;
        };
        self.reading_git = Some(false);
        let reading = executor::spawn_blocking(move || {
            let repos = repos::discover(Path::new(&root)).into_iter();
            let repos: Vec<String> = repos.map(|repo| repo.dir).collect();
            let changes = repos
                .iter()
                .filter_map(|repo| git::status(Path::new(repo)).ok())
                .flat_map(|status| status.changes)
                .map(|change| (change.path, change.kind))
                .collect::<Vec<_>>();
            (repos, changes)
        });
        cx.spawn(async move |this, cx| {
            let read = reading.await;
            let _ = this.update(cx, |this, cx| {
                let again = this.reading_git.take() == Some(true);
                if let (Some(tree), Ok((repos, changes))) = (&mut this.tree, read) {
                    this.repos = repos;
                    tree.set_changes(changes);
                    cx.notify();
                }
                if again {
                    this.refresh_git(cx);
                }
            });
        })
        .detach();
    }

    /// Montre un fichier du projet : ses dossiers se déplient et l'arbre prend le focus.
    pub fn reveal_in_tree(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let path = path.slash();
        let reads = tree.reveal(&path);
        match tree.position(&path) {
            Some(row) => self.scroll.scroll_to_item(row, ScrollStrategy::Center),
            None => self.follow_cursor = tree.cursor() == Some(path.as_str()),
        }
        self.read(reads, cx);
        // Après la fermeture du menu qui l'a demandé, qui rend le focus à qui l'avait.
        cx.defer_in(window, |this, window, cx| this.focus.focus(window, cx));
        cx.notify();
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = &mut self.tree {
            tree.collapse_all();
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Clavier et souris
    // -----------------------------------------------------------------------

    /// Déplacement du curseur : la ligne reste visible.
    fn moved(&mut self, move_: impl FnOnce(&mut Tree) -> Option<usize>, cx: &mut Context<Self>) {
        if let Some(row) = self.tree.as_mut().and_then(move_) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn expand_or_enter(&mut self, _: &ExpandOrEnter, _: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let reads = tree.right();
        self.read(reads, cx);
        self.moved(|tree| tree.cursor().and_then(|c| tree.position(c)), cx);
    }

    fn collapse_or_leave(&mut self, _: &CollapseOrLeave, _: &mut Window, cx: &mut Context<Self>) {
        self.moved(
            |tree| {
                tree.left();
                tree.cursor().and_then(|c| tree.position(c))
            },
            cx,
        );
    }

    /// Entrée : ouvre le fichier et y porte le focus, ou déplie le dossier.
    fn activate(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, is_dir)) = self.current() else {
            return;
        };
        if is_dir {
            self.toggle(&path, cx);
        } else {
            self.open(&path, window, cx);
        }
    }

    /// Entrée sous le curseur : son chemin, et si c'est un dossier.
    fn current(&self) -> Option<(String, bool)> {
        let tree = self.tree.as_ref()?;
        let entry = tree.entry(tree.cursor()?)?;
        Some((entry.path.clone(), entry.is_dir))
    }

    fn toggle(&mut self, dir: &str, cx: &mut Context<Self>) {
        if let Some(tree) = &mut self.tree {
            let reads = tree.toggle(dir);
            self.read(reads, cx);
            cx.notify();
        }
    }

    fn clicked(
        &mut self,
        path: &str,
        is_dir: bool,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = &mut self.tree {
            tree.set_cursor(path);
        }
        if is_dir {
            self.toggle(path, cx);
        } else {
            self.open(path, window, cx);
            // Un simple clic montre le fichier en gardant le clavier dans l'arbre.
            if clicks < 2 {
                self.focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Dessin
    // -----------------------------------------------------------------------

    fn row(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let (muted, hover, active_bg, ring) = (
            theme.muted_foreground,
            theme.list_hover,
            theme.list_active,
            theme.primary,
        );
        let (foreground, dark) = (theme.foreground, theme.mode.is_dark());
        let colors = theme::palette(cx);
        let Some(tree) = &self.tree else {
            return div().into_any_element();
        };
        let Some(row) = tree.rows().get(index) else {
            return div().into_any_element();
        };
        let base = div()
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .pl(px(8. + row.depth() as f32 * INDENT))
            .pr_2()
            .border_1()
            .border_color(gpui::transparent_black());
        let chevron = || div().w(px(12.)).flex_none();
        let icon = |name: &str, is_dir, ignored| {
            img(icons::asset_path(name, is_dir, ignored, dark))
                .size_4()
                .flex_none()
                .mr_1()
        };
        let name_input = || {
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&self.input).xsmall())
        };
        let entry = match row {
            Row::Loading { .. } => {
                return base
                    .text_xs()
                    .text_color(muted)
                    .child(chevron())
                    .child("…")
                    .into_any_element();
            }
            Row::NewEntry { is_dir, .. } => {
                return base
                    .child(chevron())
                    .child(icon("", *is_dir, false))
                    .child(name_input())
                    .into_any_element();
            }
            Row::Entry { .. } => row.entry().expect("ligne d'une entrée"),
        };

        let (path, is_dir) = (entry.path.clone(), entry.is_dir);
        let editor = self.editor.read(cx);
        let open = editor
            .path()
            .is_some_and(|open| open == Path::new(&entry.path));
        let dirty = !is_dir && editor.is_dirty(Path::new(&entry.path));
        let cursor = tree.cursor() == Some(entry.path.as_str());
        let renaming =
            matches!(tree.edit(), Some(tree::Edit::Rename { path }) if *path == entry.path);
        let color = match tree.change(&entry.path) {
            Some(change) => git_color(change, colors),
            None if entry.ignored => muted,
            None => foreground,
        };
        let chevron_icon = is_dir.then(|| {
            let icon = if tree.is_expanded(&entry.path) {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            Icon::new(icon).xsmall().text_color(muted)
        });
        // Ni la racine d'un dépôt, ni ce qui est déjà ignoré.
        let in_repo = |repo: &String| *repo != entry.path && is_under(&entry.path, repo);
        let ignorable = !entry.ignored && self.repos.iter().any(in_repo);
        let targeted = is_dir && self.drop_target(cx) == Some(entry.path.as_str());
        let ringed = cursor && self.focus.contains_focused(window, cx);
        let element = base
            .id(("ligne", index))
            .cursor_pointer()
            .when(ringed, |row| row.border_color(ring))
            .map(|row| match open {
                true => row.bg(active_bg),
                false => row.hover(move |row| row.bg(hover)),
            })
            .child(chevron().children(chevron_icon))
            .child(icon(&entry.name, is_dir, entry.ignored));
        let element = highlight(element, targeted, cx);
        let element = if renaming {
            element.child(name_input())
        } else {
            element.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(entry.name.clone()),
            )
        };
        let element = element
            .children(dirty.then(|| div().size(px(6.)).flex_none().rounded_full().bg(muted)));
        if renaming {
            return element.into_any_element();
        }
        let dragged = DraggedEntry { path: path.clone() };
        let on_right = path.clone();
        let menu_path = path.clone();
        let view = cx.weak_entity();
        element
            .on_drag(dragged, |entry, _, _, cx| cx.new(|_| Ghost::new(entry)))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.clicked(&path, is_dir, event.click_count(), window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    if let Some(tree) = &mut this.tree {
                        tree.set_cursor(on_right.clone());
                    }
                    this.focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _, _| {
                actions::entry_menu(menu, &view, &menu_path, is_dir, ignorable)
            })
            .into_any_element()
    }
}

/// Couleur d'un état Git, prise dans la palette du thème.
fn git_color(change: ChangeKind, colors: &Palette) -> Hsla {
    let hex = match change {
        ChangeKind::Modified | ChangeKind::Renamed => colors.git_modified,
        ChangeKind::Added => colors.git_added,
        ChangeKind::Untracked => colors.git_untracked,
        ChangeKind::Deleted => colors.git_deleted,
        ChangeKind::Conflicted => colors.git_conflicted,
    };
    Hsla::parse_hex(hex).unwrap_or_default()
}

impl Focusable for ExplorerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExplorerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.tree.as_ref().map_or(0, |tree| tree.rows().len());
        let view = cx.weak_entity();
        let list = uniform_list(
            "arbre",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                range.map(|index| this.row(index, window, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let root = self.tree.as_ref().map(Tree::root);
        let targeted = root.is_some() && self.drop_target(cx) == root;
        highlight(div(), targeted, cx)
            .id("explorateur")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.moved(|tree| tree.move_cursor(-1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.moved(|tree| tree.move_cursor(1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.moved(Tree::cursor_first, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.moved(Tree::cursor_last, cx);
            }))
            .on_action(cx.listener(Self::expand_or_enter))
            .on_action(cx.listener(Self::collapse_or_leave))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if let Some((path, _)) = this.current() {
                    this.start_rename(&path, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MoveToTrash, window, cx| {
                if let Some((path, is_dir)) = this.current() {
                    this.trash(path, is_dir, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyFile, window, cx| {
                if let Some((path, _)) = this.current() {
                    this.copy_file(path, false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CutFile, window, cx| {
                if let Some((path, _)) = this.current() {
                    this.copy_file(path, true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PasteFiles, window, cx| {
                let dir = match (this.current(), &this.tree) {
                    (Some((path, true)), _) => path,
                    (Some((path, false)), _) => tree::parent(&path).to_string(),
                    (None, Some(tree)) => tree.root().to_string(),
                    (None, None) => return,
                };
                this.paste(dir, window, cx);
            }))
            .on_drag_move(cx.listener(Self::entry_dragged))
            .on_drag_move(cx.listener(Self::files_dragged))
            .on_drop(cx.listener(Self::entry_dropped))
            .on_drop(cx.listener(Self::files_dropped))
            // Échap dans la saisie d'un nom, que le champ laisse remonter.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.cancel_edit(cx);
                this.focus.focus(window, cx);
            }))
            .size_full()
            .relative()
            .py_1()
            .text_sm()
            .child(list)
            .child(Scrollbar::vertical(&self.scroll))
            // Menu du vide de l'arbre ; celui d'une ligne passe avant.
            .context_menu(move |menu: PopupMenu, _, cx| {
                let root = view.upgrade().and_then(|view| {
                    let tree = view.read(cx).tree.as_ref()?;
                    Some(tree.root().to_string())
                });
                match root {
                    Some(root) => actions::root_menu(menu, &view, &root),
                    None => menu.item(PopupMenuItem::label(t("native.workspace.opening"))),
                }
            })
    }
}

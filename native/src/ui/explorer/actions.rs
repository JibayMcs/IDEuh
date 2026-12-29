//! Actions de l'explorateur sur les fichiers, et leurs menus. Les textes sont ceux de la version
//! Tauri (mêmes clés), le travail est fait par le cœur, hors du fil principal.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{ClipboardItem, Context, ScrollStrategy, WeakEntity, Window};
use gpui_component::WindowExt;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use ideuh_core::core::{Confirm, executor};
use ideuh_core::error::Result;
use ideuh_core::git::git_ignore_path;
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::refactor::plan::target_path;
use ideuh_core::{clipboard, fs, guard};

use super::tree::{Edit, can_move, file_name, is_under, parent};
use super::{ExplorerView, IgnoreChanged};
use crate::app;
use crate::ui::conversations::mention::Mention;
use crate::ui::git::changes::ignored_notice;
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::refactor::{MovePath, MovePaths};

/// Images dont le contenu peut être copié.
const IMAGES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

impl ExplorerView {
    /// Ouvre un fichier dans l'éditeur du projet, qui prend le focus.
    pub fn open(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.workspace.read(cx).core().clone();
        // Un lien symbolique du projet peut mener dehors : le cœur en juge.
        match guard::check(&core, path) {
            Ok(_) => {
                let path = PathBuf::from(path);
                self.editor
                    .update(cx, |editor, cx| editor.request_open(path, window, cx));
            }
            Err(error) => window.push_notification(Notification::error(error.to_string()), cx),
        }
    }

    /// Saisie d'un nouveau fichier ou dossier dans `dir`.
    pub fn start_create(
        &mut self,
        dir: &str,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let reads = tree.start_create(dir, is_dir);
        self.read(reads, cx);
        self.show_input("", window, cx);
    }

    pub fn start_rename(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        tree.start_rename(path);
        if tree.edit().is_some() {
            self.show_input(file_name(path), window, cx);
        }
    }

    fn show_input(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.tree.as_ref().and_then(|tree| tree.edit_position()) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        // Le nom sans l'extension est sélectionné, comme dans JetBrains.
        let end = value
            .rfind('.')
            .filter(|dot| *dot > 0)
            .unwrap_or(value.len());
        self.input.update(cx, |input, cx| {
            input.set_value(value.to_string(), window, cx);
            input.set_selected_range(0..end, cx);
        });
        // Après la fermeture du menu contextuel, qui rend le focus à qui l'avait.
        cx.defer_in(window, |this, window, cx| {
            this.input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.notify();
    }

    pub(super) fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self
            .tree
            .as_mut()
            .and_then(|tree| tree.take_edit())
            .is_some()
        {
            cx.notify();
        }
    }

    pub(super) fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.input.read(cx).value().trim().to_string();
        let Some(edit) = self.tree.as_mut().and_then(|tree| tree.take_edit()) else {
            return;
        };
        self.focus.focus(window, cx);
        cx.notify();
        if !name.is_empty() {
            match edit {
                Edit::Create { dir, is_dir } => self.create(dir, name, is_dir, window, cx),
                Edit::Rename { path } => self.rename(path, name, cx),
            }
        }
    }

    pub fn create(
        &mut self,
        dir: String,
        name: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = self.workspace.read(cx).core().clone();
        let at = dir.clone();
        let work = executor::spawn_blocking(move || fs::fs_create(&core, &at, &name, is_dir));
        self.run(work, window, cx, move |this, created, window, cx| {
            let Some(tree) = &mut this.tree else {
                return;
            };
            tree.set_cursor(created.clone());
            this.follow_cursor = true;
            // Sans attendre la surveillance, qui ne voit pas les dossiers ignorés.
            let reads = tree.reload(&[&dir]);
            this.read(reads, cx);
            if !is_dir {
                this.open(&created, window, cx);
            }
        });
    }

    /// `nom` renomme sur place, `dossier/nom` déplace.
    pub fn rename(&mut self, path: String, name: String, cx: &mut Context<Self>) {
        if name != file_name(&path) {
            let to = target_path(Path::new(&path), &name);
            self.move_to(&path, to, cx);
        }
    }

    /// Demande le déplacement, que `ui::refactor` mène avec les serveurs de langage (imports) ;
    /// l'arbre suit à [`Renamed`](crate::ui::refactor::Renamed).
    pub(super) fn move_to(&mut self, from: &str, to: PathBuf, cx: &mut Context<Self>) {
        let from = PathBuf::from(from);
        self.workspace
            .update(cx, |_, cx| cx.emit(MovePath { from, to }));
    }

    /// Des fichiers ou dossiers ont changé de nom ou de place.
    pub(super) fn follow_renames(
        &mut self,
        renames: &[(PathBuf, PathBuf)],
        cx: &mut Context<Self>,
    ) {
        for (old, new) in renames {
            let (old, new) = (old.slash(), new.slash());
            if self.moving_cut.contains(&old) {
                let moved = std::mem::take(&mut self.moving_cut);
                executor::spawn(clipboard::cut_done(moved));
            }
            let Some(tree) = &mut self.tree else {
                continue;
            };
            let followed = tree.cursor().is_some_and(|cursor| is_under(cursor, &old));
            let reads = tree.renamed(&old, &new);
            if followed {
                // Parti dans un dossier fermé : le curseur reste sur ce dossier.
                match tree.is_expanded(parent(&new)) {
                    true => self.follow_cursor = true,
                    false => tree.set_cursor(parent(&new)),
                }
            }
            self.read(reads, cx);
        }
        cx.notify();
    }

    /// Copie ou coupe l'élément comme fichier, à coller ici ou dans le gestionnaire de fichiers.
    pub fn copy_file(
        &mut self,
        path: String,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = executor::spawn(clipboard::copy_files(vec![path], cut));
        self.run(work, window, cx, move |_, (), window, cx| {
            let key = if cut {
                "files.cutFiles"
            } else {
                "files.copiedFiles"
            };
            window.push_notification(Notification::info(t_count(key, 1, &[])), cx);
        });
    }

    /// Colle dans `dir` les fichiers copiés ou coupés, ici ou dans le gestionnaire de fichiers, ou
    /// l'image du presse-papiers.
    pub fn paste(&mut self, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let work = executor::spawn(async move {
            let cut = clipboard::cut_files().await?.unwrap_or_default();
            // Aussi sous leur dossier réel : la coupe a pu passer par un lien.
            let real = cut.iter().filter_map(|path| {
                let path = Path::new(path);
                let dir = path.parent()?.canonical().ok()?;
                Some(dir.join(path.file_name()?).slash())
            });
            let real: Vec<String> = real.collect();
            Ok((cut, real))
        });
        self.run(work, window, cx, move |this, (cut, real), window, cx| {
            this.paste_cut(dir, cut, &real, window, cx)
        });
    }

    /// Suite d'un collage, `cut` étant les éléments coupés (vide pour une copie ou une image).
    /// Coupés du projet, ils sont déplacés comme par un renommage : les fichiers ouverts et les
    /// imports suivent. Un fichier modifié et non enregistré, dans n'importe quel projet ouvert,
    /// refuse la coupe.
    pub(super) fn paste_cut(
        &mut self,
        dir: String,
        cut: Vec<String>,
        real: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.tree.as_ref().map(|tree| tree.root().to_string()) else {
            return;
        };
        let moving: Vec<&String> = cut
            .iter()
            .filter(|path| parent(path) != dir.as_str())
            .collect();
        let state = app::state(cx).read(cx);
        let mut unsaved = state.workspaces().flat_map(|w| w.read(cx).unsaved());
        let held = unsaved.find(|file| {
            let mut cut = moving.iter().copied().chain(real);
            cut.any(|path| file.starts_with(path))
        });
        // Copié : la liste emprunte l'état, que la notification reprend.
        let held = held.cloned();
        drop(unsaved);
        if let Some(file) = held {
            let message = t_with("native.files.unsavedCut", &[("path", &file.slash())]);
            return window.push_notification(Notification::warning(message), cx);
        }
        let inside =
            |path: &&String| **path != root && is_under(path, &root) && can_move(path, &dir);
        if !moving.is_empty() && moving.iter().all(inside) {
            let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
            let mut taken = Vec::new();
            for from in moving {
                let name = Path::new(file_name(from));
                let to = clipboard::free_name_beside(Path::new(&dir), name, &taken);
                taken.push(to.clone());
                moves.push((PathBuf::from(from), to));
            }
            self.moving_cut = cut;
            self.workspace.update(cx, |_, cx| cx.emit(MovePaths(moves)));
            return;
        }
        let core = self.workspace.read(cx).core().clone();
        let at = dir.clone();
        let work = executor::spawn(async move { clipboard::paste_into(&core, &at).await });
        self.run(work, window, cx, move |this, created, window, cx| {
            this.pasted(&dir, &created, window, cx)
        });
    }

    /// Des éléments sont arrivés dans `dir`.
    pub(super) fn pasted(
        &mut self,
        dir: &str,
        created: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = &mut self.tree {
            // Sans attendre la surveillance, qui ne voit pas les dossiers ignorés.
            let reads = tree.reload(&[dir]);
            self.read(reads, cx);
        }
        let count = t_count("files.pasted", created.len() as i64, &[]);
        window.push_notification(Notification::info(count), cx);
    }

    /// Copie le contenu d'une image, et non son chemin.
    fn copy_image(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.workspace.read(cx).core().clone();
        let work = executor::spawn(async move { clipboard::copy_image(&core, &path).await });
        self.run(work, window, cx, |_, (), window, cx| {
            window.push_notification(Notification::info(t("files.imageCopied")), cx);
        });
    }

    /// Ajoute le chemin au `.gitignore` du dépôt, ou à `.git/info/exclude` (`local`).
    pub fn ignore(
        &mut self,
        path: String,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = self.workspace.read(cx).core().clone();
        let work = executor::spawn(async move { git_ignore_path(&core, path, local).await });
        self.run(work, window, cx, |this, ignored, window, cx| {
            window.push_notification(ignored_notice(&ignored), cx);
            if let Some(tree) = &mut this.tree {
                let reads = tree.changed(&[ignored.file]);
                this.read(reads, cx);
            }
            this.refresh_git(cx);
            cx.emit(IgnoreChanged);
        });
    }

    /// Met à la corbeille, après confirmation.
    pub fn trash(
        &mut self,
        path: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = self.workspace.read(cx).core().clone();
        let mut message = t_with("files.trash.message", &[("path", &path)]).to_string();
        let unsaved = self.editor.read(cx).unsaved_under(Path::new(&path));
        if unsaved > 0 {
            message.push('\n');
            message.push_str(&t_count("files.trash.dirty", unsaved as i64, &[]));
        }
        let request = Confirm {
            title: t(if is_dir {
                "files.trash.titleDir"
            } else {
                "files.trash.titleFile"
            })
            .into(),
            message,
            accept: t("common.actions.delete").into(),
            cancel: t("common.actions.cancel").into(),
        };
        let asking = core.clone();
        let asked = executor::spawn_blocking(move || Ok(asking.host.confirm(request)));
        self.run(asked, window, cx, move |this, agreed, window, cx| {
            if !agreed {
                return;
            }
            let at = path.clone();
            let work = executor::spawn(async move { fs::fs_trash(&core, &at).await });
            this.run(work, window, cx, move |this, (), window, cx| {
                this.editor.update(cx, |editor, cx| {
                    editor.removed(Path::new(&path), window, cx)
                });
                if let Some(tree) = &mut this.tree {
                    let reads = tree.removed(&path);
                    this.read(reads, cx);
                    cx.notify();
                }
            });
        });
    }

    pub fn copy_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
        let copied = t_with("files.copied", &[("text", path)]);
        window.push_notification(Notification::info(copied), cx);
    }

    /// Chemin relatif à la racine du projet.
    fn relative(&self, path: &str) -> String {
        match &self.tree {
            Some(tree) if is_under(path, tree.root()) => path[tree.root().len()..]
                .trim_start_matches('/')
                .to_string(),
            _ => path.to_string(),
        }
    }

    /// Montre le fichier ou le dossier dans le gestionnaire de fichiers du système.
    pub fn reveal(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.workspace.read(cx).core().clone();
        let path = path.to_string();
        let work = executor::spawn_blocking(move || fs::reveal_path(&core, &path));
        self.run(work, window, cx, |_, (), _, _| {});
    }

    /// Attend un travail du cœur ; son échec est montré en notification.
    pub(super) fn run<T: Send + 'static, E: std::fmt::Display + 'static>(
        &mut self,
        work: impl Future<Output = std::result::Result<Result<T>, E>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = match work.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(value) => done(this, value, window, cx),
                Err(message) => window.push_notification(Notification::error(message), cx),
            });
        })
        .detach();
    }
}

/// Élément de menu qui agit sur l'explorateur.
fn item(
    label: &str,
    view: &WeakEntity<ExplorerView>,
    action: impl Fn(&mut ExplorerView, &mut Window, &mut Context<ExplorerView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
        let _ = view.update(cx, |this, cx| action(this, window, cx));
    })
}

/// « Nouveau fichier » et « Nouveau dossier » dans `dir`.
fn creation_items(menu: PopupMenu, view: &WeakEntity<ExplorerView>, dir: &str) -> PopupMenu {
    let (file_dir, folder_dir) = (dir.to_string(), dir.to_string());
    menu.item(item("files.menu.newFile", view, move |this, window, cx| {
        this.start_create(&file_dir, false, window, cx)
    }))
    .item(item(
        "files.menu.newFolder",
        view,
        move |this, window, cx| this.start_create(&folder_dir, true, window, cx),
    ))
}

fn copy_item(label: &str, view: &WeakEntity<ExplorerView>, path: &str, cut: bool) -> PopupMenuItem {
    let path = path.to_string();
    item(label, view, move |this, window, cx| {
        this.copy_file(path.clone(), cut, window, cx)
    })
}

fn paste_item(view: &WeakEntity<ExplorerView>, dir: &str) -> PopupMenuItem {
    let dir = dir.to_string();
    item("files.menu.paste", view, move |this, window, cx| {
        this.paste(dir.clone(), window, cx)
    })
}

fn ignore_item(
    label: &str,
    view: &WeakEntity<ExplorerView>,
    path: &str,
    local: bool,
) -> PopupMenuItem {
    let path = path.to_string();
    item(label, view, move |this, window, cx| {
        this.ignore(path.clone(), local, window, cx)
    })
}

pub(super) fn entry_menu(
    menu: PopupMenu,
    view: &WeakEntity<ExplorerView>,
    path: &str,
    is_dir: bool,
    ignorable: bool,
) -> PopupMenu {
    let dir = if is_dir { path } else { parent(path) };
    let own = || path.to_string();
    let extension = Path::new(path).extension().unwrap_or_default();
    let is_image = !is_dir && IMAGES.iter().any(|e| extension.eq_ignore_ascii_case(e));
    let mentioned = PathBuf::from(path);
    let (renamed, revealed, copied, relative, trashed) = (own(), own(), own(), own(), own());
    let reveal = if is_dir {
        "files.menu.openInSystem"
    } else {
        "files.menu.revealInSystem"
    };
    creation_items(menu, view, dir)
        .separator()
        .item(item("files.menu.mention", view, move |this, _, cx| {
            let mention = Mention::file(mentioned.clone());
            this.workspace.update(cx, |_, cx| cx.emit(mention));
        }))
        .separator()
        .item(item("files.menu.rename", view, move |this, window, cx| {
            this.start_rename(&renamed, window, cx)
        }))
        .separator()
        .item(copy_item("files.menu.cut", view, path, true))
        .item(copy_item("files.menu.copy", view, path, false))
        .item(paste_item(view, dir))
        .when(is_image, |menu| {
            let image = own();
            menu.item(item(
                "files.menu.copyImage",
                view,
                move |this, window, cx| this.copy_image(image.clone(), window, cx),
            ))
        })
        .separator()
        .item(item(reveal, view, move |this, window, cx| {
            this.reveal(&revealed, window, cx)
        }))
        .item(item(
            "common.actions.copyPath",
            view,
            move |this, window, cx| this.copy_path(&copied, window, cx),
        ))
        .item(item(
            "common.actions.copyRelativePath",
            view,
            move |this, window, cx| {
                let path = this.relative(&relative);
                this.copy_path(&path, window, cx)
            },
        ))
        .when(ignorable, |menu| {
            menu.separator()
                .item(ignore_item("files.menu.gitignore", view, path, false))
                .item(ignore_item("files.menu.gitExclude", view, path, true))
        })
        .separator()
        .item(item(
            "common.actions.delete",
            view,
            move |this, window, cx| this.trash(trashed.clone(), is_dir, window, cx),
        ))
}

pub(super) fn root_menu(menu: PopupMenu, view: &WeakEntity<ExplorerView>, root: &str) -> PopupMenu {
    let shown = root.to_string();
    creation_items(menu, view, root)
        .separator()
        .item(paste_item(view, root))
        .separator()
        .item(item(
            "files.menu.openInSystem",
            view,
            move |this, window, cx| this.reveal(&shown, window, cx),
        ))
}

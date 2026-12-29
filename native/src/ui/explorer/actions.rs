//! Actions de l'explorateur sur les fichiers, et leurs menus. Les textes sont ceux de la version
//! Tauri (mêmes clés), le travail est fait par le cœur, hors du fil principal.

use std::path::{Path, PathBuf};

use gpui::{ClipboardItem, Context, ScrollStrategy, WeakEntity, Window};
use gpui_component::WindowExt;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use ideuh_core::core::{Confirm, executor};
use ideuh_core::error::Result;
use ideuh_core::{fs, guard};

use super::ExplorerView;
use super::tree::{Edit, file_name, is_under, parent};
use crate::ui::i18n::{t, t_with};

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
                Edit::Rename { path } => self.rename(path, name, window, cx),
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
    pub fn rename(
        &mut self,
        path: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name == file_name(&path) {
            return;
        }
        // Le fichier ouvert et modifié garde son nom : ses modifications seraient perdues.
        if self.unsaved_under(&path, cx) {
            window.push_notification(Notification::warning(t("files.saveBeforeRename")), cx);
            return;
        }
        let core = self.workspace.read(cx).core().clone();
        let from = path.clone();
        let work = executor::spawn_blocking(move || {
            if name.contains('/') {
                let to = format!("{}/{name}", parent(&from));
                fs::fs_move(&core, &from, &to)
            } else {
                fs::fs_rename(&core, &from, &name)
            }
        });
        self.run(work, window, cx, move |this, renamed, _, cx| {
            this.editor.update(cx, |editor, cx| {
                editor.renamed(Path::new(&path), Path::new(&renamed), cx)
            });
            if let Some(tree) = &mut this.tree {
                let reads = tree.renamed(&path, &renamed);
                this.follow_cursor = true;
                this.read(reads, cx);
                cx.notify();
            }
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
        if self.unsaved_under(&path, cx) {
            message.push('\n');
            message.push_str(&t_with("files.trash.dirty_one", &[("count", "1")]));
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

    /// Le fichier ouvert dans l'éditeur est sous `path` et n'est pas enregistré.
    fn unsaved_under(&self, path: &str, cx: &Context<Self>) -> bool {
        let editor = self.editor.read(cx);
        editor.is_modified()
            && editor
                .path()
                .is_some_and(|open| open.starts_with(Path::new(path)))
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
    fn run<T: Send + 'static, E: std::fmt::Display + 'static>(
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

pub(super) fn entry_menu(
    menu: PopupMenu,
    view: &WeakEntity<ExplorerView>,
    path: &str,
    is_dir: bool,
) -> PopupMenu {
    let dir = if is_dir { path } else { parent(path) };
    let own = || path.to_string();
    let (renamed, revealed, copied, relative, trashed) = (own(), own(), own(), own(), own());
    let reveal = if is_dir {
        "files.menu.openInSystem"
    } else {
        "files.menu.revealInSystem"
    };
    creation_items(menu, view, dir)
        .separator()
        .item(item("files.menu.rename", view, move |this, window, cx| {
            this.start_rename(&renamed, window, cx)
        }))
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
        .separator()
        .item(item(
            "common.actions.delete",
            view,
            move |this, window, cx| this.trash(trashed.clone(), is_dir, window, cx),
        ))
}

pub(super) fn root_menu(menu: PopupMenu, view: &WeakEntity<ExplorerView>, root: &str) -> PopupMenu {
    let shown = root.to_string();
    creation_items(menu, view, root).separator().item(item(
        "files.menu.openInSystem",
        view,
        move |this, window, cx| this.reveal(&shown, window, cx),
    ))
}

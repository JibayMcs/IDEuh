//! Glisser-déposer dans l'arbre : déplacer un fichier ou un dossier du projet, ou copier ceux
//! qu'un autre programme y dépose.

use std::path::PathBuf;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Bounds, Context, DragMoveEvent, ExternalPaths, IntoElement, ParentElement, Pixels, Point,
    Render, SharedString, Styled, Window, div, px,
};
use gpui_component::ActiveTheme;
use ideuh_core::clipboard;
use ideuh_core::core::executor;

use super::tree::{Row, can_move, file_name};
use super::{ExplorerView, ROW_HEIGHT};

/// Survol d'un dossier fermé avant de le déplier, pour viser plus profond.
const HOVER_OPEN: Duration = Duration::from_millis(700);

/// Entrée de l'arbre en train d'être déplacée.
pub struct DraggedEntry {
    pub path: String,
}

/// Ce qui suit le pointeur : le nom de l'élément.
pub struct Ghost(SharedString);

impl Ghost {
    pub fn new(entry: &DraggedEntry) -> Self {
        Self(file_name(&entry.path).to_string().into())
    }
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            // Dessiné hors de `Root`, qui donne sa police au reste de la fenêtre.
            .font_family(theme.font_family.clone())
            .text_sm()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .child(self.0.clone())
    }
}

/// Où en est le glisser-déposer au-dessus de l'arbre.
#[derive(Default)]
pub(super) struct Hover {
    /// Dossier où l'élément tomberait ; `None` : nulle part.
    target: Option<String>,
    /// Dossier fermé survolé, qui va se déplier.
    closed: Option<String>,
}

impl ExplorerView {
    /// Dossier où tomberait l'élément glissé, à surligner.
    pub(super) fn drop_target(&self, cx: &Context<Self>) -> Option<&str> {
        // Un glisser abandonné ailleurs ne prévient pas l'arbre.
        let target = self.hover.target.as_deref();
        target.filter(|_| cx.has_active_drag())
    }

    pub(super) fn entry_dragged(
        &mut self,
        event: &DragMoveEvent<DraggedEntry>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = event.drag(cx).path.clone();
        self.hovered(event.event.position, event.bounds, Some(&path), cx);
    }

    pub(super) fn files_dragged(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hovered(event.event.position, event.bounds, None, cx);
    }

    /// Le pointeur a bougé pendant un glisser. `moved` : l'entrée de l'arbre déplacée.
    fn hovered(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        moved: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.tree.as_ref() else {
            return;
        };
        let mut hover = Hover::default();
        if bounds.contains(&position) {
            let list = self.scroll.0.borrow().base_handle.clone();
            let y = (position.y - list.bounds().top() - list.offset().y).max(px(0.));
            let row = (y / px(ROW_HEIGHT)) as usize;
            let dir = tree.drop_dir(row);
            let allowed = moved.is_none_or(|path| can_move(path, dir));
            hover.target = allowed.then(|| dir.to_string());
            let entry = tree.rows().get(row).and_then(Row::entry);
            hover.closed = entry
                .filter(|entry| entry.is_dir && !tree.is_expanded(&entry.path))
                .map(|entry| entry.path.clone());
        }
        if hover.closed != self.hover.closed {
            self.opening = hover.closed.clone().map(|dir| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HOVER_OPEN).await;
                    let _ = this.update(cx, |this, cx| {
                        if cx.has_active_drag() && this.hover.closed.as_ref() == Some(&dir) {
                            this.toggle(&dir, cx);
                        }
                    });
                })
            });
        }
        if hover.target != self.hover.target {
            cx.notify();
        }
        self.hover = hover;
    }

    /// Fin du glisser au-dessus de l'arbre : le dossier visé, s'il convient.
    fn dropped(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.opening = None;
        cx.notify();
        std::mem::take(&mut self.hover).target
    }

    pub(super) fn entry_dropped(
        &mut self,
        entry: &DraggedEntry,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = self.dropped(cx) {
            let to = PathBuf::from(dir).join(file_name(&entry.path));
            self.move_to(&entry.path, to, cx);
        }
    }

    pub(super) fn files_dropped(
        &mut self,
        files: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.dropped(cx) else {
            return;
        };
        let core = self.workspace.read(cx).core().clone();
        let (at, paths) = (dir.clone(), files.paths().to_vec());
        let work = executor::spawn(async move { clipboard::copy_into(&core, &at, paths).await });
        self.run(work, window, cx, move |this, created, window, cx| {
            this.pasted(&dir, &created, window, cx);
        });
    }
}

/// Fond d'un dossier où l'élément glissé tomberait.
pub(super) fn highlight<E: Styled + FluentBuilder>(
    element: E,
    on: bool,
    cx: &Context<ExplorerView>,
) -> E {
    element.when(on, |element| element.bg(cx.theme().drop_target))
}

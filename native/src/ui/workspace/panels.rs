//! Volets du dock d'un projet : l'explorateur, l'éditeur et les terminaux. Les conversations ne
//! sont encore qu'un emplacement.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::dock::{
    BasePanel, DockArea, DockLayout, DockPlacement, DockSkin, Panel, PanelEvent, panel_handle,
};
use gpui_component::{ActiveTheme, Icon};

use super::super::explorer::ExplorerView;
use super::super::i18n::{t, t_with};
use super::super::icons::IconName;
use super::super::main_window::project_name;
use super::super::terminal::{Reveal, TerminalsPanel};
use crate::app::commands::OpenFile;
use crate::app::{Status, Workspace};
use crate::editor::EditorView;

#[derive(Clone, Copy)]
enum Kind {
    Editor,
    Claude,
}

impl Kind {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn name(self) -> &'static str {
        match self {
            Self::Editor => "ideuh.editor",
            Self::Claude => "ideuh.claude",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Editor => "native.dock.editor",
            Self::Claude => "native.dock.claude",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Editor => IconName::Folder,
            Self::Claude => IconName::Bot,
        }
    }
}

struct Placeholder {
    kind: Kind,
    workspace: Entity<Workspace>,
    /// L'éditeur, dans le volet central seulement.
    editor: Option<Entity<EditorView>>,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for Placeholder {}

impl Focusable for Placeholder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for Placeholder {
    fn panel_name(&self) -> &'static str {
        self.kind.name()
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for Placeholder {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t(self.kind.title())
    }
}

impl Render for Placeholder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let body = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(muted);
        if !matches!(self.kind, Kind::Editor) {
            return body.child(Icon::new(self.kind.icon()));
        }
        let workspace = self.workspace.read(cx);
        if let Some(editor) = &self.editor
            && *workspace.status() == Status::Ready
        {
            return body.items_stretch().child(editor.clone());
        }
        // Projet pas encore ouvert : son nom et la raison, à la place de l'éditeur.
        let name = workspace.root().map(project_name).unwrap_or_default();
        let state = match workspace.status() {
            Status::Opening => Some(t("native.workspace.opening")),
            Status::Failed(reason) => {
                Some(t_with("native.workspace.failed", &[("reason", reason)]))
            }
            Status::Empty | Status::Ready => None,
        };
        body.child(
            div()
                .text_xl()
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .children(state.map(|text| div().child(text)))
    }
}

/// Ouvre dans l'éditeur les fichiers demandés par Ctrl+P, Ctrl+T et la recherche.
fn open_requested(
    workspace: &Entity<Workspace>,
    editor: &Entity<EditorView>,
    window: &mut Window,
    cx: &mut App,
) {
    let editor = editor.downgrade();
    window
        .subscribe(workspace, cx, move |_, file: &OpenFile, window, cx| {
            let _ = editor.update(cx, |editor, cx| {
                editor.request_open(file.path.clone(), window, cx);
                // Pas si le fichier courant, non enregistré, attend une confirmation.
                if let Some((line, column)) = file.position
                    && editor.path() == Some(file.path.as_path())
                {
                    editor.go_to(line, column, window, cx);
                }
            });
        })
        .detach();
}

/// Déplie le volet du bas quand un terminal demande à être vu.
fn reveal_requested(
    area: &Entity<DockArea>,
    terminals: &Entity<TerminalsPanel>,
    window: &mut Window,
    cx: &mut App,
) {
    let area = area.downgrade();
    window
        .subscribe(terminals, cx, move |_, _: &Reveal, window, cx| {
            let _ = area.update(cx, |area, cx| {
                if !area.is_dock_open(DockPlacement::Bottom) {
                    area.toggle_dock(DockPlacement::Bottom, window, cx);
                }
            });
        })
        .detach();
}

/// Le dock d'un projet : l'éditeur au centre, et ses trois volets. Rend aussi l'éditeur et les
/// terminaux.
pub fn dock(
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<DockArea>, Entity<EditorView>, Entity<TerminalsPanel>) {
    let id = workspace.read(cx).id().to_string();
    let (area, _) = DockSkin::dock_area(format!("projet-{id}"), Some(1), window, cx);
    let editor = cx.new(|cx| EditorView::embedded(window, cx));
    open_requested(workspace, &editor, window, cx);
    let explorer = cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
    let files = DockLayout::tabs().panel_view(panel_handle(explorer), cx);
    let terminals = cx.new(|cx| TerminalsPanel::new(workspace.clone(), window, cx));
    reveal_requested(&area, &terminals, window, cx);
    let bottom = DockLayout::tabs().panel_view(panel_handle(terminals.clone()), cx);
    let layout = |kind: Kind, cx: &mut App| {
        let panel = cx.new(|cx: &mut Context<Placeholder>| {
            cx.observe(workspace, |_, _, cx| cx.notify()).detach();
            Placeholder {
                kind,
                workspace: workspace.clone(),
                editor: matches!(kind, Kind::Editor).then(|| editor.clone()),
                focus: cx.focus_handle(),
            }
        });
        DockLayout::tabs().panel_view(panel_handle(panel), cx)
    };
    let center = layout(Kind::Editor, cx);
    let docks = [
        (DockPlacement::Left, files, 260.),
        (DockPlacement::Right, layout(Kind::Claude, cx), 360.),
        (DockPlacement::Bottom, bottom, 220.),
    ];
    area.update(cx, |area, cx| {
        area.set_center(DockLayout::h_split().child(center, None), window, cx);
        for (placement, layout, size) in docks {
            area.set_dock(placement, layout, window, cx);
            area.set_dock_size(placement, px(size), window, cx);
        }
    });
    (area, editor, terminals)
}

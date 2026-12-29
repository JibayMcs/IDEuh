//! Volets du dock d'un projet. Chacun n'est qu'un emplacement : l'explorateur, l'éditeur, les
//! conversations et les terminaux y prendront la place du titre.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::dock::{
    BasePanel, DockArea, DockLayout, DockPlacement, DockSkin, Panel, PanelEvent, panel_handle,
};
use gpui_component::{ActiveTheme, Icon};

use super::super::i18n::{t, t_with};
use super::super::icons::IconName;
use super::super::main_window::project_name;
use crate::app::commands::OpenFile;
use crate::app::{Status, Workspace};

#[derive(Clone, Copy)]
enum Kind {
    Editor,
    Files,
    Claude,
    Terminal,
}

impl Kind {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn name(self) -> &'static str {
        match self {
            Self::Editor => "ideuh.editor",
            Self::Files => "ideuh.files",
            Self::Claude => "ideuh.claude",
            Self::Terminal => "ideuh.terminal",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Editor => "native.dock.editor",
            Self::Files => "native.dock.files",
            Self::Claude => "native.dock.claude",
            Self::Terminal => "native.dock.terminal",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Editor => IconName::Folder,
            Self::Files => IconName::Files,
            Self::Claude => IconName::Bot,
            Self::Terminal => IconName::SquareTerminal,
        }
    }
}

struct Placeholder {
    kind: Kind,
    workspace: Entity<Workspace>,
    focus: FocusHandle,
    /// Dernier fichier demandé par Ctrl+P ou la recherche (volet de l'éditeur).
    requested: Option<OpenFile>,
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
        // Au centre, faute d'éditeur : le nom du projet et l'état de son ouverture.
        let workspace = self.workspace.read(cx);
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
        .children(self.requested.as_ref().map(|file| {
            let mut path = file.path.to_string_lossy().into_owned();
            if let Some((line, column)) = file.position {
                path = format!("{path}:{line}:{column}");
            }
            div().child(t_with("native.workspace.requestedFile", &[("path", &path)]))
        }))
    }
}

/// Le dock d'un projet : l'éditeur au centre, et ses trois volets.
pub fn dock(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> Entity<DockArea> {
    let id = workspace.read(cx).id().to_string();
    let (area, _) = DockSkin::dock_area(format!("projet-{id}"), Some(1), window, cx);
    let layout = |kind: Kind, cx: &mut App| {
        let panel = cx.new(|cx: &mut Context<Placeholder>| {
            cx.observe(workspace, |_, _, cx| cx.notify()).detach();
            cx.subscribe(
                workspace,
                |this: &mut Placeholder, _, file: &OpenFile, cx| {
                    this.requested = Some(file.clone());
                    cx.notify();
                },
            )
            .detach();
            Placeholder {
                requested: None,
                kind,
                workspace: workspace.clone(),
                focus: cx.focus_handle(),
            }
        });
        DockLayout::tabs().panel_view(panel_handle(panel), cx)
    };
    let center = layout(Kind::Editor, cx);
    let docks = [
        (DockPlacement::Left, layout(Kind::Files, cx), 240.),
        (DockPlacement::Right, layout(Kind::Claude, cx), 360.),
        (DockPlacement::Bottom, layout(Kind::Terminal, cx), 220.),
    ];
    area.update(cx, |area, cx| {
        area.set_center(DockLayout::h_split().child(center, None), window, cx);
        for (placement, layout, size) in docks {
            area.set_dock(placement, layout, window, cx);
            area.set_dock_size(placement, px(size), window, cx);
        }
    });
    area
}

//! Projet d'un onglet : le bandeau du bail, puis l'explorateur et l'éditeur. Les autres volets
//! (terminaux, graphe) prendront place à côté.

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window,
    div, px,
};
use gpui_component::{ActiveTheme, Icon};
use ideuh_core::lease::Holder;

use super::explorer::ExplorerView;
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::main_window::project_name;
use crate::app::{Status, Workspace};
use crate::editor::EditorView;

pub struct WorkspaceView {
    workspace: Entity<Workspace>,
    explorer: Entity<ExplorerView>,
    editor: Entity<EditorView>,
}

impl WorkspaceView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let editor = cx.new(|cx| EditorView::embedded(window, cx));
        let explorer =
            cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
        Self {
            workspace,
            explorer,
            editor,
        }
    }
}

/// ` (application, PID n)`, sans ce que le fichier du bail ne dit pas (encore vide, par exemple).
fn who(holder: &Holder) -> String {
    let app = Some(holder.app.clone()).filter(|app| !app.is_empty());
    let pid = (holder.pid != 0).then(|| format!("PID {}", holder.pid));
    let known: Vec<String> = app.into_iter().chain(pid).collect();
    if known.is_empty() {
        String::new()
    } else {
        format!(" ({})", known.join(", "))
    }
}

/// Bandeau du bail : qui pilote le projet, ou pourquoi on ne le sait pas.
fn banner(workspace: &Workspace) -> Option<(IconName, SharedString)> {
    if let Some(holder) = workspace.driven_elsewhere() {
        let who = who(holder);
        let text = t_with("lease.driven_elsewhere", &[("who", &who)]);
        return Some((IconName::LockKeyhole, text));
    }
    let reason = workspace.lease_warning()?;
    let text = t_with("lease.unavailable", &[("reason", reason)]);
    Some((IconName::TriangleAlert, text))
}

impl Render for WorkspaceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.read(cx);
        let name = workspace.root().map(project_name).unwrap_or_default();
        let state = match workspace.status() {
            Status::Opening => Some(t("workspace.opening")),
            Status::Failed(reason) => Some(t_with("workspace.failed", &[("reason", reason)])),
            Status::Empty | Status::Ready => None,
        };
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner(workspace).map(|(icon, text)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .bg(theme.muted)
                    .child(Icon::new(icon).text_color(theme.warning))
                    .child(text)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(260.))
                            .flex_none()
                            .h_full()
                            .border_r_1()
                            .border_color(theme.border)
                            .child(self.explorer.clone()),
                    )
                    .child(div().flex_1().min_w_0().h_full().map(|center| {
                        match state {
                            // Projet pas encore ouvert : son nom et la raison, à la place de l'éditeur.
                            Some(state) => center
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(div().text_xl().child(name))
                                .child(div().text_color(theme.muted_foreground).child(state)),
                            None => center.child(self.editor.clone()),
                        }
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_holders_are_not_shown() {
        let holder = |pid, app: &str| Holder {
            pid,
            app: app.into(),
        };
        assert_eq!(who(&holder(7, "IDEuh")), " (IDEuh, PID 7)");
        assert_eq!(who(&holder(7, "")), " (PID 7)");
        assert_eq!(who(&holder(0, "")), "");
    }
}

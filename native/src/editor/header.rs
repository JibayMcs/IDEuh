//! En-tête du fichier affiché : où il est, son état, et ce qui agit sur lui (changements, mode
//! Markdown).

use std::path::{Component, Path};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex};
use ideuh_core::platform::Slash;

use super::area::EditorView;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

/// Dossiers montrés au plus : au-delà, le milieu du chemin est abrégé.
const FOLDERS: usize = 3;

/// Dossiers d'un chemin relatif au projet, abrégés s'il est profond : le premier et les derniers
/// disent le mieux où l'on est.
fn folders(relative: &Path) -> Vec<String> {
    let parts = relative.parent().into_iter().flat_map(Path::components);
    let mut found: Vec<String> = parts
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if found.len() > FOLDERS {
        let cut = found.len() - (FOLDERS - 1);
        found.splice(1..cut, ["…".to_string()]);
    }
    found
}

impl EditorView {
    pub(super) fn file_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.path()?.to_path_buf();
        let switch = self.mode_switch(cx);
        let source = self.source_button(cx);
        let changes = self.has_diff(&path, cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let root = self.workspace.read(cx).root().map(Path::to_path_buf);
        let inside = root
            .as_deref()
            .and_then(|root| Some((root.file_name()?, path.strip_prefix(root).ok()?)));
        let mut crumbs = Vec::new();
        match inside {
            Some((project, relative)) => {
                crumbs.push(project.to_string_lossy().into_owned());
                crumbs.extend(folders(relative));
            }
            // Hors du projet : le chemin dit d'où vient le fichier.
            None => crumbs.extend(folders(&path)),
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let separator = || Icon::new(IconName::ChevronRight).xsmall().text_color(muted);
        let crumbs = crumbs.into_iter().flat_map(|crumb| {
            [
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(crumb)
                    .into_any_element(),
                separator().into_any_element(),
            ]
        });
        let gone = self.is_gone(&path);
        let state = match (gone, self.has_conflict(&path), self.is_dirty(&path)) {
            (true, _, _) => Some(("editor.header.gone", theme.warning)),
            (_, true, _) => Some(("editor.header.conflict", theme.warning)),
            (_, _, true) => Some(("editor.header.modified", muted)),
            _ => None,
        };
        let full = SharedString::from(path.slash());
        let place = h_flex()
            .id("chemin-du-fichier")
            .debug_selector(|| "chemin-du-fichier".into())
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .gap_1()
            .child(Icon::new(IconName::FolderOpen).xsmall().text_color(muted))
            .children(crumbs)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_medium()
                    .child(name.into_owned()),
            )
            .children(
                state.map(|(key, color)| div().flex_none().pl_1().text_color(color).child(t(key))),
            )
            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx));
        let changes = changes.then(|| {
            Button::new("changements-du-fichier")
                .ghost()
                .small()
                .icon(IconName::FileDiff)
                .label(t("editor.header.changes"))
                .on_click(cx.listener(move |this, _, _, cx| this.show_diff(&path, cx)))
        });
        let border = cx.theme().border;
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .text_sm()
                .border_b_1()
                .border_color(border)
                .child(place)
                .children(changes)
                .children(source)
                .when_some(switch, |header, switch| header.child(switch))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deep_path_keeps_its_ends() {
        assert!(folders(Path::new("a.rs")).is_empty());
        assert_eq!(folders(Path::new("src/ui/a.rs")), ["src", "ui"]);
        let deep = folders(Path::new("a/b/c/d/e/f.rs"));
        assert_eq!(deep, ["a", "…", "d", "e"]);
    }
}

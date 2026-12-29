//! Choix du dépôt affiché, commun aux vues Git.

use gpui::{App, Entity, IntoElement, SharedString};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Sizable};

use super::GitProject;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

impl GitProject {
    fn repo_label(&self, repo: &str, cx: &App) -> SharedString {
        if !repo.is_empty() {
            return repo.to_string().into();
        }
        let root = self.workspace.read(cx).root();
        let name = root.and_then(|root| root.file_name());
        name.map_or_else(
            || ".".into(),
            |name| name.to_string_lossy().into_owned().into(),
        )
    }
}

/// Bouton du dépôt affiché, si le projet en a plusieurs. `locked` : pas de changement pour l'instant.
pub(super) fn repo_switch(
    project: &Entity<GitProject>,
    locked: bool,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let git = project.read(cx);
    if git.repos().len() < 2 {
        return None;
    }
    let current = git.active().unwrap_or_default().to_string();
    let options: Vec<(SharedString, String)> = git
        .repos()
        .iter()
        .map(|repo| (git.repo_label(&repo.id, cx), repo.id.clone()))
        .collect();
    let label = git.repo_label(&current, cx);
    let locked = locked || git.busy().is_some();
    let project = project.clone();
    Some(
        Button::new("depot")
            .small()
            .outline()
            .icon(IconName::GitFork)
            .label(label)
            .tooltip(t("repos.switchHint"))
            .disabled(locked)
            .dropdown_menu(move |menu, _, _| {
                options.iter().fold(menu, |menu, (name, repo)| {
                    let (git, repo) = (project.clone(), repo.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(repo == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        git.update(cx, |git, cx| git.select(&repo, cx));
                    }))
                })
            }),
    )
}

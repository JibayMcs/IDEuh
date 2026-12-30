//! Icône des projets ouverts : le logo du dépôt s'il en a un, sinon ses initiales sur sa couleur.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Image, ImageFormat, IntoElement, ParentElement,
    Styled, StyledImage, Subscription, div, hsla, img, px,
};
use ideuh_core::core::executor;
use ideuh_core::tabs::project_icon_data;

use crate::app::AppState;

const SIZE: f32 = 16.;

pub struct ProjectIcons {
    /// Par racine de projet, lu une fois ; `None` : pas de logo, ou pas encore lu.
    icons: HashMap<String, Option<Arc<Image>>>,
    _state: Subscription,
}

fn format_of(mime: &str) -> ImageFormat {
    match mime {
        "image/svg+xml" => ImageFormat::Svg,
        "image/x-icon" => ImageFormat::Ico,
        _ => ImageFormat::Png,
    }
}

impl ProjectIcons {
    pub fn new(state: &Entity<AppState>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut this = Self {
                icons: HashMap::new(),
                _state: cx.observe(state, |this: &mut Self, state, cx| this.follow(&state, cx)),
            };
            this.follow(state, cx);
            this
        })
    }

    /// Lit, hors du fil principal, l'icône des projets qui viennent d'être ouverts.
    fn follow(&mut self, state: &Entity<AppState>, cx: &mut Context<Self>) {
        let state = state.read(cx);
        let roots = state.tabs().tabs.iter().filter_map(|tab| tab.root.clone());
        let new: Vec<String> = roots
            .filter(|root| !self.icons.contains_key(root))
            .collect();
        for root in new {
            self.icons.insert(root.clone(), None);
            let (core, path) = (state.core().clone(), root.clone());
            let reading = executor::spawn_blocking(move || project_icon_data(&core, &path));
            cx.spawn(async move |this, cx| {
                let Ok(Some((mime, bytes))) = reading.await else {
                    return;
                };
                let image = Arc::new(Image::from_bytes(format_of(mime), bytes));
                let _ = this.update(cx, |this, cx| {
                    this.icons.insert(root, Some(image));
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn icon(&self, root: &str) -> Option<&Arc<Image>> {
        self.icons.get(root)?.as_ref()
    }
}

/// Teinte d'un projet, entre 0 et 359 : la même que dans la version Tauri.
fn hue(root: &str) -> u32 {
    let units = root.encode_utf16();
    units.fold(0u32, |h, unit| h.wrapping_mul(31).wrapping_add(unit.into())) % 360
}

fn initials(root: &str, name: &str) -> AnyElement {
    let letters: String = name.chars().take(2).collect();
    div()
        .size(px(SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(hsla(hue(root) as f32 / 360., 0.55, 0.46, 1.))
        .text_color(gpui::white())
        .text_size(px(8.))
        .child(letters.to_uppercase())
        .into_any_element()
}

/// Pastille du projet `root`, appelé `name`.
pub fn badge(icons: &ProjectIcons, root: &str, name: &str) -> AnyElement {
    let Some(image) = icons.icon(root) else {
        return initials(root, name);
    };
    // Logo illisible : les initiales.
    let (path, label) = (root.to_string(), name.to_string());
    img(image.clone())
        .size(px(SIZE))
        .flex_none()
        .with_fallback(move || initials(&path, &label))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_keep_their_color() {
        // Valeurs de `projectColor`, reprises de la version Tauri.
        assert_eq!(hue(""), 0);
        assert_eq!(hue("ab"), (97 * 31 + 98) % 360);
        assert_ne!(hue("/p/a"), hue("/p/b"));
    }
}

//! Thèmes clair et sombre : les couleurs de la version Tauri (`src/styles/00-theme.css`, un test
//! compare les deux), posées sur le thème de gpui-component.

use std::rc::Rc;

use gpui::{App, WindowAppearance, px};
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use ideuh_core::settings::{Appearance, Theme as ThemeSetting};
use serde_json::json;

use crate::fonts;

/// Couleurs d'un thème, sous les noms des variables CSS (`--bg-panel` devient `bg_panel`).
macro_rules! palette {
    ($($name:ident),+ $(,)?) => {
        pub struct Palette {
            $(pub $name: &'static str,)+
        }

        #[cfg(test)]
        impl Palette {
            fn variables(&self) -> Vec<(String, &'static str)> {
                vec![$((stringify!($name).replace('_', "-"), self.$name),)+]
            }
        }
    };
}

palette!(
    bg,
    bg_panel,
    bg_hover,
    bg_active,
    border,
    border_soft,
    text,
    text_dim,
    accent,
    git_modified,
    git_added,
    git_untracked,
    git_deleted,
    danger,
    warning,
    git_conflicted,
    test,
    button_hover,
    accent_hover,
    close_hover,
    shadow,
    claude,
    warn_bg,
    warn_border,
    error_bg,
    error_border,
);

/// Thème sombre, inspiré de la New UI JetBrains.
pub const DARK: Palette = Palette {
    bg: "#1e1f22",
    bg_panel: "#2b2d30",
    bg_hover: "#393b40",
    bg_active: "#2e436e",
    border: "#1e1f22",
    border_soft: "#393b40",
    text: "#dfe1e5",
    text_dim: "#868a91",
    accent: "#3574f0",
    git_modified: "#6c9bf3",
    git_added: "#73bd79",
    git_untracked: "#d5756c",
    git_deleted: "#6f737a",
    danger: "#f75464",
    warning: "#e0bb65",
    git_conflicted: "#e55765",
    test: "#3fb7c4",
    button_hover: "#43454a",
    accent_hover: "#4682fa",
    close_hover: "#4e5157",
    shadow: "#00000088",
    claude: "#d97757",
    warn_bg: "#3d3523",
    warn_border: "#5c4e2b",
    error_bg: "#4a2b2e",
    error_border: "#7a3b40",
};

/// Thème clair, inspiré de JetBrains Light.
pub const LIGHT: Palette = Palette {
    bg: "#ffffff",
    bg_panel: "#f7f8fa",
    bg_hover: "#dfe1e5",
    bg_active: "#d5e1ff",
    border: "#ebecf0",
    border_soft: "#dfe1e5",
    text: "#1e1f22",
    text_dim: "#6c707e",
    accent: "#3574f0",
    git_modified: "#0a65d0",
    git_added: "#3c8b3f",
    git_untracked: "#c4392c",
    git_deleted: "#8c8c8c",
    danger: "#c4392c",
    warning: "#a67f00",
    git_conflicted: "#c4392c",
    test: "#0f7d88",
    button_hover: "#ebecf0",
    accent_hover: "#2f66d6",
    close_hover: "#dfe1e5",
    shadow: "#00000033",
    claude: "#c15f3c",
    warn_bg: "#fdf3d8",
    warn_border: "#f0d89a",
    error_bg: "#fde7e7",
    error_border: "#f2b8b8",
};

/// Thème sombre ou clair, d'après le réglage et, pour « system », l'apparence du système.
pub fn mode(setting: ThemeSetting, system: WindowAppearance) -> ThemeMode {
    match setting {
        ThemeSetting::Dark => ThemeMode::Dark,
        ThemeSetting::Light => ThemeMode::Light,
        ThemeSetting::System => system.into(),
    }
}

/// Couleurs du thème affiché, pour ce que gpui-component ne nomme pas (états Git, Claude…).
pub fn palette(cx: &App) -> &'static Palette {
    if Theme::global(cx).mode.is_dark() {
        &DARK
    } else {
        &LIGHT
    }
}

fn config(mode: ThemeMode) -> ThemeConfig {
    let p = if mode.is_dark() { &DARK } else { &LIGHT };
    let white = "#ffffff";
    let clear = "#00000000";
    let colors: serde_json::Map<String, serde_json::Value> = [
        ("background", p.bg),
        ("foreground", p.text),
        ("border", p.border_soft),
        ("window.border", p.border_soft),
        ("muted.background", p.bg_panel),
        ("muted.foreground", p.text_dim),
        ("accent.background", p.bg_hover),
        ("accent.foreground", p.text),
        ("primary.background", p.accent),
        ("primary.foreground", white),
        ("primary.hover.background", p.accent_hover),
        ("primary.active.background", p.accent_hover),
        ("button.background", p.bg_hover),
        ("button.foreground", p.text),
        ("button.hover.background", p.button_hover),
        ("button.active.background", p.button_hover),
        ("button.primary.background", p.accent),
        ("button.primary.foreground", white),
        ("button.primary.hover.background", p.accent_hover),
        ("button.primary.active.background", p.accent_hover),
        ("secondary.background", p.bg_hover),
        ("secondary.foreground", p.text),
        ("secondary.hover.background", p.button_hover),
        ("secondary.active.background", p.button_hover),
        ("input.border", p.border_soft),
        ("ring", p.accent),
        ("link", p.accent),
        ("caret", p.text),
        ("selection.background", p.bg_active),
        ("danger.background", p.danger),
        ("danger.foreground", white),
        ("success.background", p.git_added),
        ("success.foreground", white),
        ("warning.background", p.warning),
        ("info.background", p.accent),
        ("info.foreground", white),
        ("popover.background", p.bg_panel),
        ("popover.foreground", p.text),
        ("list.background", p.bg_panel),
        ("list.hover.background", p.bg_hover),
        ("list.active.background", p.bg_active),
        ("list.active.border", p.accent),
        ("tab_bar.background", p.bg_panel),
        ("tab.background", clear),
        ("tab.foreground", p.text_dim),
        ("tab.active.background", p.bg),
        ("tab.active.foreground", p.text),
        ("title_bar.background", p.bg_panel),
        ("title_bar.border", p.border),
        ("sidebar.background", p.bg_panel),
        ("sidebar.foreground", p.text),
        ("sidebar.border", p.border),
        ("sidebar.accent.background", p.bg_hover),
        ("sidebar.accent.foreground", p.text),
        ("group_box.background", p.bg_panel),
        ("scrollbar.thumb.background", p.bg_hover),
        ("scrollbar.thumb.hover.background", p.close_hover),
        ("switch.background", p.close_hover),
        ("switch.thumb.background", white),
        ("overlay", p.shadow),
        ("base.red", p.danger),
        ("base.green", p.git_added),
        ("base.blue", p.accent),
        ("base.yellow", p.warning),
    ]
    .into_iter()
    .map(|(key, color)| (key.to_string(), color.into()))
    .collect();
    let name = if mode.is_dark() {
        "IDEuh sombre"
    } else {
        "IDEuh clair"
    };
    serde_json::from_value(json!({ "name": name, "mode": mode.name(), "colors": colors }))
        .expect("thème d'IDEuh")
}

/// Applique le thème et la taille du texte des réglages à toutes les fenêtres, avec la police à
/// chasse fixe réglée (éditeur, code).
pub fn apply(appearance: &Appearance, system: WindowAppearance, cx: &mut App) {
    let config = Rc::new(config(mode(appearance.theme, system)));
    let font_size = px(appearance.ui_font_size.clamp(10, 20) as f32);
    let mono = fonts::theme_family(cx);
    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        theme.font_size = font_size;
        if let Some(mono) = mono {
            theme.mono_font_family = mono;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::try_parse_color;

    const CSS: &str = include_str!("../../../src/styles/00-theme.css");

    /// Couleurs hexadécimales d'un bloc CSS, en forme longue (`#0008` devient `#00000088`).
    fn css_colors(selector: &str) -> Vec<(String, String)> {
        let start = CSS.find(selector).expect("bloc CSS") + selector.len();
        let block = &CSS[start..start + CSS[start..].find('}').expect("fin du bloc")];
        block
            .lines()
            .filter_map(|line| {
                let (name, value) = line.trim().strip_prefix("--")?.split_once(':')?;
                let hex = value.trim().strip_suffix(';')?.strip_prefix('#')?;
                let long = match hex.len() {
                    3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
                    _ => hex.to_string(),
                };
                Some((name.to_string(), format!("#{long}")))
            })
            .collect()
    }

    #[test]
    fn palettes_are_those_of_the_web_version() {
        for (selector, palette) in [
            (":root {", &DARK),
            (":root[data-theme=\"light\"] {", &LIGHT),
        ] {
            let ours: Vec<(String, String)> = palette
                .variables()
                .into_iter()
                .map(|(n, v)| (n, v.to_string()))
                .collect();
            let mut css = css_colors(selector);
            let mut ours = ours;
            css.sort();
            ours.sort();
            assert_eq!(ours, css, "{selector}");
        }
    }

    #[gpui::test]
    fn both_themes_reach_the_components(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut appearance = Appearance::default();
            for (setting, system, palette) in [
                (ThemeSetting::Dark, WindowAppearance::Light, &DARK),
                (ThemeSetting::Light, WindowAppearance::Dark, &LIGHT),
                (ThemeSetting::System, WindowAppearance::Dark, &DARK),
                (ThemeSetting::System, WindowAppearance::VibrantLight, &LIGHT),
            ] {
                appearance.theme = setting;
                apply(&appearance, system, cx);
                let theme = Theme::global(cx);
                let color = |hex| try_parse_color(hex).unwrap();
                assert_eq!(theme.background, color(palette.bg));
                assert_eq!(theme.foreground, color(palette.text));
                assert_eq!(theme.primary, color(palette.accent));
                assert_eq!(theme.tab_bar, color(palette.bg_panel));
                assert_eq!(theme.font_size, px(13.));
                assert_eq!(super::palette(cx).bg, palette.bg);
            }
        });
    }
}

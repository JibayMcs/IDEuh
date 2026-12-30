//! Thèmes clair et sombre. Deux jeux de couleurs, posés ensemble sur le thème de gpui-component :
//!
//! - [`Palette`] : les couleurs partagées avec la version Tauri (`src/styles/00-theme.css`, un test
//!   compare les deux), pour ce qui a un sens précis (états Git, Claude, avertissements) ;
//! - [`Roles`] : les surfaces, séparateurs, sélection, focus et tons d'état de l'interface native.

pub mod roles;

use std::rc::Rc;

use gpui::{App, WindowAppearance, px};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use ideuh_core::settings::{Appearance, Theme as ThemeSetting};
use serde_json::json;

use crate::fonts;
use crate::ui::style;
pub use roles::{Roles, color, roles};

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
    let (p, r) = if mode.is_dark() {
        (&DARK, &roles::DARK)
    } else {
        (&LIGHT, &roles::LIGHT)
    };
    let white = "#ffffff";
    let clear = "#00000000";
    let colors: serde_json::Map<String, serde_json::Value> = [
        ("background", r.base),
        ("foreground", r.text),
        ("border", r.separator),
        ("window.border", r.separator),
        ("muted.background", r.panel),
        ("muted.foreground", r.text_dim),
        ("accent.background", r.hover),
        ("accent.foreground", r.text),
        ("primary.background", r.action),
        ("primary.foreground", white),
        ("primary.hover.background", p.accent_hover),
        ("primary.active.background", p.accent_hover),
        ("button.background", r.raised),
        ("button.foreground", r.text),
        ("button.hover.background", r.hover),
        ("button.active.background", r.hover),
        ("button.primary.background", r.action),
        ("button.primary.foreground", white),
        ("button.primary.hover.background", p.accent_hover),
        ("button.primary.active.background", p.accent_hover),
        ("secondary.background", r.raised),
        ("secondary.foreground", r.text),
        ("secondary.hover.background", r.hover),
        ("secondary.active.background", r.hover),
        ("input.border", r.outline),
        ("ring", r.focus),
        ("link", r.focus),
        ("caret", r.text),
        ("selection.background", r.selection),
        ("danger.background", p.danger),
        ("danger.foreground", white),
        ("success.background", p.git_added),
        ("success.foreground", white),
        ("warning.background", p.warning),
        ("info.background", p.accent),
        ("info.foreground", white),
        ("popover.background", r.raised),
        ("popover.foreground", r.text),
        ("list.background", r.panel),
        ("list.hover.background", r.hover),
        ("list.active.background", r.selection),
        ("list.active.border", r.focus),
        ("tab_bar.background", r.bar),
        ("tab.background", clear),
        ("tab.foreground", r.text_dim),
        ("tab.active.background", r.base),
        ("tab.active.foreground", r.text),
        ("title_bar.background", r.bar),
        ("title_bar.border", r.separator),
        ("status_bar.background", r.bar),
        ("status_bar.border", r.separator),
        ("sidebar.background", r.panel),
        ("sidebar.foreground", r.text),
        ("sidebar.border", r.separator),
        ("sidebar.accent.background", r.hover),
        ("sidebar.accent.foreground", r.text),
        ("group_box.background", r.panel),
        ("scrollbar.thumb.background", r.separator),
        ("scrollbar.thumb.hover.background", r.outline),
        ("switch.background", r.outline),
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
    let mut config: ThemeConfig = serde_json::from_value(json!({
        "name": name,
        "mode": mode.name(),
        "radius": style::RADIUS_CONTROL,
        "radius.lg": style::RADIUS_CARD,
        "colors": colors,
    }))
    .expect("thème d'IDEuh");
    // La coloration syntaxique reste celle des composants, mais pas ses surfaces : la gouttière a
    // le fond du code, et la ligne courante s'en détache à peine.
    let mut highlight = if mode.is_dark() {
        HighlightTheme::default_dark()
    } else {
        HighlightTheme::default_light()
    }
    .style
    .clone();
    highlight.editor_background = Some(roles::color(r.base));
    highlight.editor_gutter_background = Some(roles::color(r.base));
    highlight.editor_active_line = Some(roles::color(r.line));
    config.highlight = Some(highlight);
    config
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
            for (setting, system, palette, roles) in [
                (
                    ThemeSetting::Dark,
                    WindowAppearance::Light,
                    &DARK,
                    &roles::DARK,
                ),
                (
                    ThemeSetting::Light,
                    WindowAppearance::Dark,
                    &LIGHT,
                    &roles::LIGHT,
                ),
                (
                    ThemeSetting::System,
                    WindowAppearance::Dark,
                    &DARK,
                    &roles::DARK,
                ),
                (
                    ThemeSetting::System,
                    WindowAppearance::VibrantLight,
                    &LIGHT,
                    &roles::LIGHT,
                ),
            ] {
                appearance.theme = setting;
                apply(&appearance, system, cx);
                let theme = Theme::global(cx);
                let color = |hex| try_parse_color(hex).unwrap();
                assert_eq!(theme.background, color(roles.base));
                let code = &theme.highlight_theme.style;
                assert_eq!(code.editor_background, Some(color(roles.base)));
                assert_eq!(code.editor_gutter_background, Some(color(roles.base)));
                assert_eq!(code.editor_active_line, Some(color(roles.line)));
                assert_eq!(theme.foreground, color(roles.text));
                assert_eq!(theme.primary, color(roles.action));
                assert_eq!(theme.tab_bar, color(roles.bar));
                assert_eq!(theme.border, color(roles.separator));
                assert_eq!(theme.ring, color(roles.focus));
                assert_eq!(theme.selection, color(roles.selection));
                assert_eq!(theme.success, color(palette.git_added));
                assert_eq!(theme.radius, px(5.));
                assert_eq!(theme.radius_lg, px(8.));
                assert_eq!(theme.font_size, px(13.));
                assert_eq!(super::palette(cx).bg, palette.bg);
                assert_eq!(super::roles(cx).base, roles.base);
            }
        });
    }
}

//! Couleurs du terminal (celles de la version Tauri, sombres et claires) et résolution des couleurs
//! d'une cellule : 16 couleurs, cube de 256 et vraies couleurs.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// Couleurs d'un thème.
#[derive(Debug, PartialEq)]
pub struct Palette {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    /// Fond des occurrences de la recherche.
    pub found: u32,
    pub scrollbar: u32,
    /// Les seize couleurs ANSI, normales puis vives.
    ansi: [u32; 16],
}

pub const DARK: Palette = Palette {
    background: 0x1e1f22,
    foreground: 0xbcbec4,
    cursor: 0xced0d6,
    selection: 0x214283,
    found: 0x5c4e2b,
    scrollbar: 0x6f737a,
    ansi: [
        0x1e1f22, 0xf75464, 0x5fb865, 0xe0bb65, 0x548af7, 0xc77dbb, 0x2aacb8, 0xbcbec4, 0x6f737a,
        0xfa6675, 0x7ec482, 0xf2c55c, 0x6ba1ff, 0xd591c9, 0x47c4cf, 0xffffff,
    ],
};

pub const LIGHT: Palette = Palette {
    background: 0xffffff,
    foreground: 0x1e1f22,
    cursor: 0x1e1f22,
    selection: 0xa6d2ff,
    found: 0xf0d89a,
    scrollbar: 0x8c8c8c,
    ansi: [
        0x000000, 0xc4392c, 0x3c8b3f, 0xa67f00, 0x0a65d0, 0x9b3fb5, 0x00838f, 0x8c8c8c, 0x6c707e,
        0xe0503f, 0x4caf50, 0xc79a00, 0x3574f0, 0xb05cc9, 0x0097a7, 0x1e1f22,
    ],
};

pub fn palette(light: bool) -> &'static Palette {
    if light { &LIGHT } else { &DARK }
}

/// Couleur par défaut d'un index de la palette d'alacritty (0..=255, puis les couleurs nommées).
pub fn default_rgb(index: usize, palette: &Palette) -> u32 {
    match index {
        0..16 => palette.ansi[index],
        16..232 => {
            let i = index - 16;
            let level = |v: usize| if v == 0 { 0 } else { (v * 40 + 55) as u32 };
            (level(i / 36) << 16) | (level(i / 6 % 6) << 8) | level(i % 6)
        }
        232..256 => {
            let v = ((index - 232) * 10 + 8) as u32;
            v * 0x01_01_01
        }
        i if i == NamedColor::Background as usize => palette.background,
        i if i == NamedColor::Cursor as usize => palette.cursor,
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => mix(
            palette.ansi[i - NamedColor::DimBlack as usize],
            palette.background,
            DIM_RATIO,
        ),
        i if i == NamedColor::BrightForeground as usize => palette.ansi[15],
        _ => palette.foreground,
    }
}

const DIM_RATIO: f32 = 0.66;

/// Mélange deux couleurs : `ratio` est la part de la première.
fn mix(a: u32, b: u32, ratio: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((a * ratio + b * (1. - ratio)).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub fn pack(rgb: Rgb) -> u32 {
    (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b)
}

/// Couleur effective d'un index, en tenant compte des redéfinitions de l'application (OSC 4...).
fn indexed(index: usize, overrides: &Colors, palette: &Palette) -> u32 {
    overrides[index].map_or_else(|| default_rgb(index, palette), pack)
}

fn lookup(color: Color, overrides: &Colors, palette: &Palette) -> u32 {
    match color {
        Color::Spec(rgb) => pack(rgb),
        Color::Indexed(i) => indexed(usize::from(i), overrides, palette),
        Color::Named(name) => indexed(name as usize, overrides, palette),
    }
}

/// Couleurs (texte, fond) d'une cellule.
pub fn cell_colors(
    fg: Color,
    bg: Color,
    flags: Flags,
    overrides: &Colors,
    palette: &Palette,
) -> (u32, u32) {
    // Convention de xterm : le gras éclaircit les huit couleurs de base.
    let fg = match fg {
        Color::Named(name) if flags.contains(Flags::BOLD) && (name as usize) < 8 => {
            Color::Indexed(name as u8 + 8)
        }
        Color::Indexed(i) if flags.contains(Flags::BOLD) && i < 8 => Color::Indexed(i + 8),
        other => other,
    };
    let mut fg = lookup(fg, overrides, palette);
    let mut bg = lookup(bg, overrides, palette);
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if flags.contains(Flags::DIM) {
        fg = mix(fg, bg, DIM_RATIO);
    }
    if flags.contains(Flags::HIDDEN) {
        fg = bg;
    }
    (fg, bg)
}

#[cfg(test)]
mod tests {
    use super::{DARK, LIGHT, Palette, default_rgb};

    #[test]
    fn cube_and_grays() {
        assert_eq!(default_rgb(16, &DARK), 0x000000);
        assert_eq!(default_rgb(196, &DARK), 0xff0000);
        assert_eq!(default_rgb(231, &LIGHT), 0xffffff);
        assert_eq!(default_rgb(232, &DARK), 0x080808);
        assert_eq!(default_rgb(255, &LIGHT), 0xeeeeee);
    }

    /// Les couleurs sont celles de xterm dans la version Tauri (copie dans `web_palettes.txt`).
    #[test]
    fn palettes_are_those_of_the_web_version() {
        const SOURCE: &str = include_str!("web_palettes.txt");
        const NAMES: [&str; 8] = [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        ];
        for (theme, palette) in [("darkTheme", &DARK), ("lightTheme", &LIGHT)] {
            let start = SOURCE.find(&format!("const {theme} = {{")).unwrap();
            let block = &SOURCE[start..start + SOURCE[start..].find("};").unwrap()];
            let color = |name: &str| {
                let at = block.find(&format!("  {name}: \"#")).expect(name) + name.len() + 6;
                u32::from_str_radix(&block[at..at + 6], 16).unwrap()
            };
            let bright = |name: &str| format!("bright{}{}", name[..1].to_uppercase(), &name[1..]);
            let ansi: Vec<u32> = NAMES
                .iter()
                .map(|name| color(name))
                .chain(NAMES.iter().map(|name| color(&bright(name))))
                .collect();
            let Palette {
                background,
                foreground,
                cursor,
                selection,
                ansi: ours,
                ..
            } = palette;
            assert_eq!(ansi, ours, "{theme}");
            assert_eq!(color("background"), *background);
            assert_eq!(color("foreground"), *foreground);
            assert_eq!(color("cursor"), *cursor);
            assert_eq!(color("selectionBackground"), *selection);
        }
    }
}

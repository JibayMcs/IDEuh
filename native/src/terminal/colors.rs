//! Palette du terminal (celle du thème sombre de la version Tauri) et résolution des couleurs
//! d'une cellule : 16 couleurs, cube de 256 et vraies couleurs.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

pub const BACKGROUND: u32 = 0x1e1f22;
pub const FOREGROUND: u32 = 0xbcbec4;
pub const CURSOR: u32 = 0xced0d6;
pub const SELECTION: u32 = 0x214283;

/// Les seize couleurs ANSI, normales puis vives.
const ANSI: [u32; 16] = [
    0x1e1f22, 0xf75464, 0x5fb865, 0xe0bb65, 0x548af7, 0xc77dbb, 0x2aacb8, 0xbcbec4, 0x6f737a,
    0xfa6675, 0x7ec482, 0xf2c55c, 0x6ba1ff, 0xd591c9, 0x47c4cf, 0xffffff,
];

/// Couleur par défaut d'un index de la palette d'alacritty (0..=255, puis les couleurs nommées).
pub fn default_rgb(index: usize) -> u32 {
    match index {
        0..16 => ANSI[index],
        16..232 => {
            let i = index - 16;
            let level = |v: usize| if v == 0 { 0 } else { (v * 40 + 55) as u32 };
            (level(i / 36) << 16) | (level(i / 6 % 6) << 8) | level(i % 6)
        }
        232..256 => {
            let v = ((index - 232) * 10 + 8) as u32;
            v * 0x01_01_01
        }
        i if i == NamedColor::Background as usize => BACKGROUND,
        i if i == NamedColor::Cursor as usize => CURSOR,
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => mix(
            ANSI[i - NamedColor::DimBlack as usize],
            BACKGROUND,
            DIM_RATIO,
        ),
        i if i == NamedColor::BrightForeground as usize => 0xffffff,
        _ => FOREGROUND,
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
fn indexed(index: usize, overrides: &Colors) -> u32 {
    overrides[index].map_or_else(|| default_rgb(index), pack)
}

fn lookup(color: Color, overrides: &Colors) -> u32 {
    match color {
        Color::Spec(rgb) => pack(rgb),
        Color::Indexed(i) => indexed(usize::from(i), overrides),
        Color::Named(name) => indexed(name as usize, overrides),
    }
}

/// Couleurs (texte, fond) d'une cellule.
pub fn cell_colors(fg: Color, bg: Color, flags: Flags, overrides: &Colors) -> (u32, u32) {
    // Convention de xterm : le gras éclaircit les huit couleurs de base.
    let fg = match fg {
        Color::Named(name) if flags.contains(Flags::BOLD) && (name as usize) < 8 => {
            Color::Indexed(name as u8 + 8)
        }
        Color::Indexed(i) if flags.contains(Flags::BOLD) && i < 8 => Color::Indexed(i + 8),
        other => other,
    };
    let mut fg = lookup(fg, overrides);
    let mut bg = lookup(bg, overrides);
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
    use super::default_rgb;

    #[test]
    fn cube_and_grays() {
        assert_eq!(default_rgb(16), 0x000000);
        assert_eq!(default_rgb(196), 0xff0000);
        assert_eq!(default_rgb(231), 0xffffff);
        assert_eq!(default_rgb(232), 0x080808);
        assert_eq!(default_rgb(255), 0xeeeeee);
    }
}

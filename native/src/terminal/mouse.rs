//! Rapports de souris envoyés au programme quand il les demande (X10, UTF-8 et SGR).

use alacritty_terminal::term::TermMode;
use gpui::{Modifiers, MouseButton};

pub const WHEEL_UP: u8 = 64;
pub const WHEEL_DOWN: u8 = 65;
/// Déplacement sans bouton enfoncé.
pub const NO_BUTTON: u8 = 3;
/// Ajouté au code d'un bouton pour signaler un déplacement.
pub const MOTION: u8 = 32;

pub fn button_code(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        _ => None,
    }
}

/// Encode un événement à la cellule (`column`, `line`), comptées à partir de zéro.
pub fn report(
    button: u8,
    pressed: bool,
    column: usize,
    line: usize,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let button = button
        + 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        let seq = format!("\x1b[<{button};{};{}{end}", column + 1, line + 1);
        return Some(seq.into_bytes());
    }
    // Ancien format : le relâchement ne dit pas quel bouton.
    let button = if pressed { button } else { button | 3 };
    let mut out = b"\x1b[M".to_vec();
    out.push(32 + button);
    let utf8 = mode.contains(TermMode::UTF8_MOUSE);
    for position in [column, line] {
        let value = 33 + position as u32;
        if utf8 && value < 2048 {
            let mut buf = [0; 4];
            out.extend_from_slice(char::from_u32(value)?.encode_utf8(&mut buf).as_bytes());
        } else {
            out.push(u8::try_from(value).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::TermMode;
    use gpui::Modifiers;

    use super::report;

    #[test]
    fn sgr_and_legacy() {
        let none = Modifiers::default();
        assert_eq!(
            report(0, false, 4, 2, none, TermMode::SGR_MOUSE).unwrap(),
            b"\x1b[<0;5;3m"
        );
        assert_eq!(
            report(0, true, 0, 0, none, TermMode::NONE).unwrap(),
            b"\x1b[M !!"
        );
        assert_eq!(report(0, true, 300, 0, none, TermMode::NONE), None);
    }
}

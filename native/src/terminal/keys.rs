//! Traduction des touches spéciales en séquences xterm. Le texte ordinaire (accents, touches
//! mortes, AltGr, IME) n'est pas traité ici : il arrive par le gestionnaire de saisie de gpui.

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

/// Octets à envoyer au programme, ou `None` si la touche doit suivre la saisie de texte.
pub fn encode(key: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = key.modifiers;
    if m.platform {
        return None;
    }
    // Paramètre « modificateurs » de xterm : 1 + Maj + 2 Alt + 4 Ctrl.
    let code = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let esc = |mut bytes: Vec<u8>| {
        if m.alt {
            bytes.insert(0, 0x1b);
        }
        Some(bytes)
    };
    // Curseur, Origine, Fin : `ESC [ A`, `ESC O A` en mode application, `ESC [ 1 ; m A` modifié.
    let cursor = |letter: char| {
        let seq = if code > 1 {
            format!("\x1b[1;{code}{letter}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        };
        Some(seq.into_bytes())
    };
    let tilde = |number: u8| {
        let seq = if code > 1 {
            format!("\x1b[{number};{code}~")
        } else {
            format!("\x1b[{number}~")
        };
        Some(seq.into_bytes())
    };
    let function = |letter: char| {
        let seq = if code > 1 {
            format!("\x1b[1;{code}{letter}")
        } else {
            format!("\x1bO{letter}")
        };
        Some(seq.into_bytes())
    };

    match key.key.as_str() {
        // Maj+Entrée : nouvelle ligne pour Claude Code, comme avec Alt+Entrée.
        "enter" if m.shift && !m.control => Some(b"\x1b\r".to_vec()),
        "enter" => esc(b"\r".to_vec()),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => esc(b"\t".to_vec()),
        "escape" => esc(b"\x1b".to_vec()),
        "backspace" if m.control => esc(vec![0x08]),
        "backspace" => esc(vec![0x7f]),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => function('P'),
        "f2" => function('Q'),
        "f3" => function('R'),
        "f4" => function('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        name if m.control => control_byte(name).and_then(|byte| esc(vec![byte])),
        name if m.alt => {
            let text = match &key.key_char {
                Some(text) => text.clone(),
                None if name == "space" => " ".into(),
                None if name.chars().count() == 1 && m.shift => name.to_uppercase(),
                None if name.chars().count() == 1 => name.into(),
                None => return None,
            };
            esc(text.into_bytes())
        }
        _ => None,
    }
}

/// Caractère de contrôle produit par Ctrl + `name`.
fn control_byte(name: &str) -> Option<u8> {
    if name == "space" {
        return Some(0);
    }
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '/' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Texte collé, prêt à envoyer. En collage encadré, les caractères qui permettraient de sortir
/// du cadre sont retirés.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let text = text.replace(['\x1b', '\x03'], "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::TermMode;
    use gpui::Keystroke;

    use super::{encode, paste};

    fn enc(source: &'static str, mode: TermMode) -> Option<Vec<u8>> {
        encode(&Keystroke::parse(source).unwrap(), mode)
    }

    #[test]
    fn special_keys() {
        let none = TermMode::NONE;
        assert_eq!(enc("up", none).unwrap(), b"\x1b[A");
        assert_eq!(enc("up", TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
        assert_eq!(enc("ctrl-left", none).unwrap(), b"\x1b[1;5D");
        assert_eq!(enc("ctrl-c", none).unwrap(), b"\x03");
        assert_eq!(enc("alt-b", none).unwrap(), b"\x1bb");
        assert_eq!(enc("shift-tab", none).unwrap(), b"\x1b[Z");
        assert_eq!(enc("escape", none).unwrap(), b"\x1b");
        assert_eq!(enc("enter", none).unwrap(), b"\r");
        assert_eq!(enc("delete", none).unwrap(), b"\x1b[3~");
        assert_eq!(enc("a", none), None);
    }

    #[test]
    fn bracketed_paste_cannot_be_escaped() {
        assert_eq!(paste("a\nb", TermMode::NONE), b"a\rb");
        assert_eq!(
            paste("a\x1b[201~b", TermMode::BRACKETED_PASTE),
            b"\x1b[200~a[201~b\x1b[201~"
        );
    }
}

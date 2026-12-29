//! Raccourcis personnalisables, portés de `src/lib/keymap.ts` : chaque commande a ses
//! combinaisons par défaut, que `[keys]` de `settings.toml` remplace ("" = désactivée ; plusieurs
//! combinaisons séparées par des espaces).
//!
//! Une combinaison s'écrit « Ctrl+Shift+P » : modificateurs dans l'ordre Ctrl, Alt, Shift, Meta,
//! puis la touche (lettre en majuscule, chiffre, F1…F12, Enter, ArrowUp…, ou le caractère).

use std::collections::BTreeMap;

use gpui::Keystroke;

use super::{COMMANDS, Command};

/// Disposition du clavier, pour les chiffres : gpui donne le caractère produit, et non la position
/// de la touche. En AZERTY, Alt+1 arrive donc comme « alt-& ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Other,
    French,
    Belgian,
}

impl Layout {
    /// `name` : nom XKB sous Linux, identifiant de disposition sous Windows.
    pub fn from_name(name: &str) -> Self {
        let name = name.to_lowercase();
        if name.contains("belgian") || name.ends_with("080c") || name.ends_with("0813") {
            Self::Belgian
        } else if (name.starts_with("french") && !name.contains("bepo") && !name.contains("bépo"))
            || name.ends_with("040c")
        {
            Self::French
        } else {
            Self::Other
        }
    }

    /// Chiffre de la touche dont `key` est le caractère sans Maj. Les lettres accentuées arrivent
    /// sous leur nom XKB (« eacute ») ou telles quelles, selon le système.
    fn digit(self, key: &str) -> Option<&'static str> {
        if self == Self::Other {
            return None;
        }
        let belgian = self == Self::Belgian;
        Some(match key {
            "&" => "1",
            "é" | "eacute" => "2",
            "\"" => "3",
            "'" => "4",
            "(" => "5",
            "-" if !belgian => "6",
            "§" | "section" if belgian => "6",
            "è" | "egrave" => "7",
            "_" if !belgian => "8",
            "!" if belgian => "8",
            "ç" | "ccedilla" => "9",
            "à" | "agrave" => "0",
            _ => return None,
        })
    }
}

/// Nom d'une touche de gpui dans le format de la version Tauri (celui de `KeyboardEvent.key`).
fn key_name(key: &str, layout: Layout) -> Option<String> {
    if let Some(digit) = layout.digit(key) {
        return Some(digit.into());
    }
    let named = match key {
        "" | "control" | "alt" | "shift" | "platform" | "function" => return None,
        "enter" => "Enter",
        "escape" => "Escape",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        _ => return Some(capitalize(key)),
    };
    Some(named.into())
}

/// Un caractère seul en majuscule, sinon la première lettre.
fn capitalize(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Combinaison d'une frappe (`None` : modificateur seul).
pub fn combo_of(keystroke: &Keystroke, layout: Layout) -> Option<String> {
    let key = key_name(&keystroke.key, layout)?;
    let m = &keystroke.modifiers;
    let held = [
        (m.control, "Ctrl"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
        (m.platform, "Meta"),
    ];
    let mods = held.iter().filter(|(on, _)| *on).map(|(_, name)| *name);
    Some(mods.chain([key.as_str()]).collect::<Vec<_>>().join("+"))
}

const MODIFIERS: [&str; 4] = ["Ctrl", "Alt", "Shift", "Meta"];

fn modifier(alias: &str) -> Option<&'static str> {
    Some(match alias.to_lowercase().as_str() {
        "control" | "ctrl" => "Ctrl",
        "alt" => "Alt",
        "shift" | "maj" => "Shift",
        "meta" | "super" | "cmd" => "Meta",
        _ => return None,
    })
}

/// Forme canonique d'une combinaison saisie (« maj+ctrl+p » → « Ctrl+Shift+P ») ; `None` si
/// invalide.
pub fn normalize_combo(text: &str) -> Option<String> {
    // Séparateur : un « + » suivi d'un caractère ; le dernier « + » de « Ctrl++ » est la touche.
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '+' && i + 1 < text.len() {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts.retain(|part| !part.trim().is_empty());
    let key = parts.pop()?.trim();
    let mods = parts
        .iter()
        .map(|part| modifier(part.trim()))
        .collect::<Option<Vec<_>>>()?;
    let mut combo: Vec<String> = MODIFIERS
        .iter()
        .filter(|m| mods.contains(m))
        .map(|m| m.to_string())
        .collect();
    combo.push(capitalize(key));
    Some(combo.join("+"))
}

/// Combinaisons de chaque commande, réglages compris.
pub struct Keymap(Vec<(&'static Command, Vec<String>)>);

impl Keymap {
    pub fn new(overrides: &BTreeMap<String, String>) -> Self {
        let combos = |command: &Command| match overrides.get(command.id) {
            None => command.defaults.iter().map(|c| c.to_string()).collect(),
            Some(text) => text
                .split_whitespace()
                .filter_map(normalize_combo)
                .collect(),
        };
        Self(COMMANDS.iter().map(|c| (c, combos(c))).collect())
    }

    /// Combinaisons d'une commande (vide : désactivée ou inconnue).
    pub fn combos(&self, id: &str) -> &[String] {
        let found = self.0.iter().find(|(command, _)| command.id == id);
        found.map_or(&[], |(_, combos)| combos)
    }

    /// Commande déclenchée par une combinaison ; `inside` dit si le focus est dans un contexte.
    pub fn command_for(
        &self,
        combo: &str,
        inside: impl Fn(&str) -> bool,
    ) -> Option<&'static Command> {
        let heard = |command: &Command| {
            let scope = command.scope();
            !command.defaults.contains(&combo) || scope.is_none_or(&inside)
        };
        let mut commands = self.0.iter();
        let found = commands.find(|(command, c)| c.iter().any(|c| c == combo) && heard(command));
        found.map(|(command, _)| *command)
    }

    /// Commandes qui partagent une combinaison (conflits à signaler).
    pub fn conflicts(&self) -> BTreeMap<&str, Vec<&'static str>> {
        let mut by_combo: BTreeMap<&str, Vec<&'static str>> = BTreeMap::new();
        for (command, combos) in &self.0 {
            for combo in combos {
                by_combo.entry(combo).or_default().push(command.id);
            }
        }
        by_combo.retain(|_, ids| ids.len() > 1);
        by_combo
    }
}

/// Cas de `src/lib/keymap.test.ts`.
#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn combo(key: &str, mods: &str, layout: Layout) -> Option<String> {
        let keystroke = Keystroke {
            modifiers: Modifiers {
                control: mods.contains('c'),
                alt: mods.contains('a'),
                shift: mods.contains('s'),
                ..Default::default()
            },
            key: key.into(),
            key_char: None,
        };
        combo_of(&keystroke, layout)
    }

    #[test]
    fn reads_combos_with_azerty_digits() {
        use Layout::{French, Other};
        assert_eq!(combo("p", "cs", Other).unwrap(), "Ctrl+Shift+P");
        assert_eq!(combo("&", "a", French).unwrap(), "Alt+1");
        assert_eq!(combo("eacute", "a", French).unwrap(), "Alt+2");
        assert_eq!(combo("\"", "a", French).unwrap(), "Alt+3");
        assert_eq!(combo("1", "a", Other).unwrap(), "Alt+1");
        assert_eq!(combo("&", "a", Other).unwrap(), "Alt+&");
        assert_eq!(combo(",", "c", French).unwrap(), "Ctrl+,");
        assert_eq!(combo("f12", "a", Other).unwrap(), "Alt+F12");
        assert_eq!(combo("control", "c", Other), None);
    }

    #[test]
    fn recognizes_layouts() {
        assert_eq!(Layout::from_name("French (alt.)"), Layout::French);
        assert_eq!(Layout::from_name("0000040C"), Layout::French);
        assert_eq!(Layout::from_name("Belgian"), Layout::Belgian);
        assert_eq!(Layout::from_name("French (BEPO)"), Layout::Other);
        assert_eq!(Layout::from_name("English (US)"), Layout::Other);
    }

    #[test]
    fn normalizes_what_is_typed() {
        assert_eq!(normalize_combo("maj+ctrl+p").unwrap(), "Ctrl+Shift+P");
        assert_eq!(normalize_combo("Ctrl++").unwrap(), "Ctrl++");
        assert_eq!(normalize_combo("Hyper+P"), None);
    }

    #[test]
    fn settings_replace_disable_and_conflict() {
        let overrides = [
            ("file.save", "Ctrl+Alt+S Ctrl+S"),
            ("app.preferences", "Ctrl+, Alt+P"),
            ("palette", ""),
            ("tab.close", "Ctrl+P"),
        ];
        let overrides = overrides.map(|(k, v)| (k.to_string(), v.to_string()));
        let map = Keymap::new(&overrides.into_iter().collect());
        let id = |combo| map.command_for(combo, |_| false).map(|c| c.id);
        assert_eq!(map.combos("file.save"), ["Ctrl+Alt+S", "Ctrl+S"]);
        assert!(map.combos("palette").is_empty());
        assert_eq!(map.combos("app.preferences"), ["Ctrl+,", "Alt+P"]);
        assert_eq!(id("Ctrl+Shift+P"), None);
        assert_eq!(id("Ctrl+Alt+S"), Some("file.save"));
        assert_eq!(id("Alt+1"), Some("view.files"));
        assert_eq!(map.conflicts()["Ctrl+P"], ["file.quickOpen", "tab.close"]);
        assert!(Keymap::new(&BTreeMap::new()).conflicts().is_empty());
    }

    /// Commit et push part du message de commit ; un raccourci choisi vaut partout, et celui par
    /// défaut reste libre ailleurs.
    #[test]
    fn a_scoped_default_is_heard_in_its_context_only() {
        let command = COMMANDS.iter().find(|c| c.id == "git.commitAndPush");
        let default = command.unwrap().defaults[0];
        let found = |keys: &[(&str, &str)], combo: &str, inside: bool| {
            let keys = keys.iter().map(|(k, v)| (k.to_string(), v.to_string()));
            let map = Keymap::new(&keys.collect());
            map.command_for(combo, |_| inside).map(|c| c.id)
        };
        assert_eq!(found(&[], default, true), Some("git.commitAndPush"));
        assert_eq!(found(&[], default, false), None);
        let moved = [("git.commitAndPush", "Ctrl+Alt+P")];
        assert_eq!(
            found(&moved, "Ctrl+Alt+P", false),
            Some("git.commitAndPush")
        );
        assert_eq!(found(&moved, default, true), None);
        let other = [("view.history", default)];
        assert_eq!(found(&other, default, false), Some("view.history"));
    }
}

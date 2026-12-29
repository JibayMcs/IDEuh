//! Console de débogage : sortie du programme, évaluations et messages de la session.

use std::collections::VecDeque;

use gpui::{FollowMode, ListAlignment, ListState, SharedString, px};
use ideuh_core::dap_session::{ConsoleKind, ConsoleLine, ConsoleText};

use super::file_name;
use crate::ui::i18n::{t, t_with};

/// Lignes gardées, comme dans la version Tauri.
const MAX_LINES: usize = 5000;

pub(super) struct Console {
    lines: VecDeque<(ConsoleKind, SharedString)>,
    /// Suit la fin tant que l'on n'a pas défilé vers le haut.
    pub list: ListState,
}

fn text(line: &ConsoleLine) -> SharedString {
    match &line.text {
        ConsoleText::Raw(text) => text.clone().into(),
        ConsoleText::Stopped { reason } => t_with("debug.stopped", &[("reason", reason)]),
        ConsoleText::Exited { code } => {
            let code = code.map_or_else(|| "?".to_string(), |code| code.to_string());
            t_with("debug.exited", &[("code", &code)])
        }
        ConsoleText::Ended => t("debug.ended"),
        ConsoleText::NoSession => t("debug.noSession"),
        ConsoleText::ConditionIgnored { path, line } => {
            let values = [("file", file_name(path)), ("line", &line.to_string())];
            t_with("native.debug.conditionIgnored", &values)
        }
    }
}

impl Console {
    pub fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            lines: VecDeque::new(),
            list,
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.list.reset(0);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    pub fn push(&mut self, line: &ConsoleLine) {
        let end = self.lines.len();
        self.lines.push_back((line.kind, text(line)));
        self.list.splice(end..end, 1);
        if self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.list.splice(0..1, 0);
        }
    }

    pub fn get(&self, index: usize) -> Option<&(ConsoleKind, SharedString)> {
        self.lines.get(index)
    }

    pub fn text(&self) -> String {
        let lines: Vec<&str> = self.lines.iter().map(|(_, text)| text.as_ref()).collect();
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_lines_are_dropped() {
        let mut console = Console::new();
        for n in 0..MAX_LINES + 3 {
            console.push(&ConsoleLine {
                kind: ConsoleKind::Out,
                text: ConsoleText::Raw(n.to_string()),
            });
        }
        assert_eq!(console.get(0).unwrap().1.as_ref(), "3");
        assert_eq!(console.list.item_count(), MAX_LINES);
        console.clear();
        let line = 4;
        let path = "/p/a.rs".to_string();
        for text in [
            ConsoleText::Exited { code: None },
            ConsoleText::ConditionIgnored { path, line },
        ] {
            let kind = ConsoleKind::Info;
            console.push(&ConsoleLine { kind, text });
        }
        let text = console.text();
        assert!(text.contains("(code ?)\na.rs:4"), "{text}");
    }
}

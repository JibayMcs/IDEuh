//! Conversation détaillée d'un agent, reconstruite ligne à ligne depuis le journal de ses tours.
//! Chaque assistant y range ce que disent ses lignes ([`super::Assistant::read_chat`]).

use std::collections::HashMap;

use serde::Serialize;

use super::LogEntry;

/// Un message de la conversation d'un agent : ce qu'il dit, chaque outil appelé (paramètres
/// et résultat), fins de tour et erreurs.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatEntry {
    /// Rang dans toute la conversation : identifiant stable d'un rechargement à l'autre.
    pub seq: usize,
    /// `assistant`, `tool`, `result`, `error` ou `start` (nouveau tour).
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Paramètres de l'outil (JSON lisible).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// Résultat de l'outil.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// Coût du tour (équivalent API), affiché selon les réglages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl ChatEntry {
    pub(super) fn new(kind: &str, text: String) -> Self {
        Self {
            kind: kind.into(),
            text,
            ..Default::default()
        }
    }
}

const CHAT_TEXT: usize = 8_000;

/// Texte limité à ce qu'un message affiche.
pub(super) fn clip(text: &str) -> String {
    let mut out: String = text.chars().take(CHAT_TEXT).collect();
    if text.chars().count() > CHAT_TEXT {
        out.push_str("\n[… tronqué]");
    }
    out
}

/// Conversation en cours de lecture.
#[derive(Default)]
pub struct Chat {
    entries: Vec<ChatEntry>,
    /// Appel d'outil → position de son message, pour y ranger le résultat.
    calls: HashMap<String, usize>,
}

impl Chat {
    pub(super) fn push(&mut self, entry: ChatEntry) {
        let seq = self.entries.len();
        self.entries.push(ChatEntry { seq, ..entry });
    }

    /// Appel d'outil ; `id` : celui que citera son résultat.
    pub(super) fn push_call(&mut self, id: Option<&str>, entry: ChatEntry) {
        if let Some(id) = id {
            self.calls.insert(id.to_string(), self.entries.len());
        }
        self.push(entry);
    }

    /// Résultat de l'appel `id`, rangé dans son message ; sans effet si l'appel est inconnu.
    pub(super) fn answer_call(&mut self, id: &str, output: String, failed: bool) {
        if let Some(entry) = self.calls.get(id).and_then(|i| self.entries.get_mut(*i)) {
            entry.output = Some(output);
            entry.failed = failed;
        }
    }

    /// Étapes résumées d'une ligne, pour un assistant sans lecteur détaillé ; `false` s'il n'y en
    /// a pas.
    pub(super) fn push_steps(&mut self, steps: Vec<LogEntry>) -> bool {
        let any = !steps.is_empty();
        for step in steps {
            let kind = if step.kind == "text" { "assistant" } else { &step.kind };
            self.push(ChatEntry::new(kind, step.text));
        }
        any
    }

    /// Dernier message de l'agent.
    pub(super) fn last_message(&self) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.kind == "assistant")
            .map(|e| e.text.as_str())
    }

    /// Les `limit` derniers messages, à partir du rang `since`.
    pub(crate) fn select(&self, limit: usize, since: usize) -> Vec<ChatEntry> {
        let skip = self.entries.len().saturating_sub(limit).max(since);
        self.entries[skip.min(self.entries.len())..].to_vec()
    }
}

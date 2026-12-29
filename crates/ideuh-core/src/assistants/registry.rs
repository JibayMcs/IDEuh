//! Registre des assistants : un par identifiant, le même pour tout le processus. Aux assistants
//! intégrés s'ajoutent ceux que les réglages déclarent ([`AssistantRegistry::declare`]).

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, LazyLock, RwLock};

use serde_json::Value;

use super::{
    Assistant, AssistantId, Capabilities, Chat, Claude, Codex, Declaration, Declared, HeadlessTurn, Local, LogEntry,
    TEXT_LINE, TurnReader, claude, declared::refusals, some_model,
};
use crate::claude_cli::Oneshot;
use crate::error::{Error, Result};
use crate::settings::Settings;
use crate::tasks::Autonomy;

/// Assistants disponibles, à cloner librement. Dans le contexte : `core.assistants`.
#[derive(Clone)]
pub struct AssistantRegistry;

static BUILTINS: LazyLock<[Arc<dyn Assistant>; 3]> =
    LazyLock::new(|| [Arc::new(Claude), Arc::new(Codex), Arc::new(Local)]);
static DECLARED: RwLock<Vec<Arc<dyn Assistant>>> = RwLock::new(Vec::new());
static REFUSED: RwLock<Vec<Refused>> = RwLock::new(Vec::new());
static SHARED: AssistantRegistry = AssistantRegistry;

/// Déclaration sans place au registre (identifiant intégré, en double ou mal formé) : gardée pour
/// être montrée avec sa raison.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub id: String,
    pub name: String,
    pub problem: String,
}

impl AssistantRegistry {
    /// Le registre du processus. serde et SQLite valident les identifiants sans contexte : il n'y
    /// en a donc qu'un, que `Core` partage.
    pub fn shared() -> &'static Self {
        &SHARED
    }

    /// Remplace les assistants déclarés par ceux des réglages. Une déclaration invalide dont
    /// l'identifiant est utilisable reste au registre, et refuse de tourner ; les autres sont
    /// gardées à part ([`AssistantRegistry::refused`]).
    pub fn declare(&self, declarations: &[Declaration]) {
        let mut seen = HashSet::new();
        let mut list: Vec<Arc<dyn Assistant>> = Vec::new();
        let mut refused = Vec::new();
        for (d, problem) in declarations.iter().zip(refusals(declarations)) {
            let free = |id: &AssistantId| BUILTINS.iter().all(|a| a.id() != *id);
            match AssistantId::stored(&d.id).filter(free).filter(|id| seen.insert(*id)) {
                Some(id) => list.push(Arc::new(Declared::new(id, d.clone()))),
                None => refused.push(Refused {
                    id: d.id.clone(),
                    name: some_model(&d.name).unwrap_or_else(|| d.id.clone()),
                    problem: problem.unwrap_or_default(),
                }),
            }
        }
        *DECLARED.write().unwrap_or_else(|e| e.into_inner()) = list;
        *REFUSED.write().unwrap_or_else(|e| e.into_inner()) = refused;
    }

    /// Déclarations sans place au registre, dans l'ordre des réglages.
    pub fn refused(&self) -> Vec<Refused> {
        REFUSED.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Assistant nommé `id`.
    pub fn get(&self, id: &str) -> Option<Arc<dyn Assistant>> {
        self.iter().find(|a| a.id().as_str() == id)
    }

    /// Assistant d'un identifiant ; s'il n'est plus déclaré, un assistant qui le dit.
    pub fn of(&self, id: AssistantId) -> Arc<dyn Assistant> {
        self.get(id.as_str()).unwrap_or_else(|| Arc::new(Missing::new(id)))
    }

    /// Libellé d'un terminal dont le processus est la session d'un assistant.
    pub fn session_label(&self, process: &str) -> Option<String> {
        self.iter()
            .find(|a| a.process_name().as_deref() == Some(process))
            .map(|a| format!("session {}", a.name()))
    }

    /// Tous les assistants, dans l'ordre d'affichage.
    pub fn iter(&self) -> impl Iterator<Item = Arc<dyn Assistant>> + use<> {
        let declared = DECLARED.read().unwrap_or_else(|e| e.into_inner()).clone();
        BUILTINS.iter().cloned().chain(declared)
    }

    /// Étapes d'une ligne de journal, lues par le premier assistant qui la reconnaît : un journal
    /// ne dit pas qui l'a écrit.
    pub fn log_entries(&self, line: &Value) -> Vec<LogEntry> {
        if line["type"] == TEXT_LINE {
            let text = line["text"].as_str().unwrap_or("").trim();
            return (!text.is_empty())
                .then(|| LogEntry::new("text", text.chars().take(600).collect()))
                .into_iter()
                .collect();
        }
        self.iter()
            .map(|a| a.log_entries(line))
            .find(|e| !e.is_empty())
            .unwrap_or_default()
    }

    /// Range une ligne de journal dans la conversation d'un nœud, par le premier assistant qui la
    /// reconnaît.
    pub fn read_chat(&self, line: &Value, chat: &mut Chat) {
        if line["type"] == TEXT_LINE {
            chat.push_steps(self.log_entries(line));
        } else {
            let _ = self.iter().any(|a| a.read_chat(line, chat));
        }
    }
}

/// Assistant dont la déclaration a été retirée.
struct Missing {
    id: AssistantId,
    problem: String,
}

impl Missing {
    fn new(id: AssistantId) -> Self {
        let problem = format!("l'assistant « {id} » n'est pas déclaré dans les réglages ([[assistants.custom]])");
        Self { id, problem }
    }

    fn error<T>(&self) -> Result<T> {
        Err(Error::msg(self.problem.clone()))
    }
}

impl Assistant for Missing {
    fn id(&self) -> AssistantId {
        self.id
    }

    fn name(&self) -> &str {
        self.id.as_str()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn declared(&self) -> bool {
        true
    }

    fn problem(&self) -> Option<&str> {
        Some(&self.problem)
    }

    fn autonomy_args(&self, _: &Settings, _: Autonomy, _: Option<&Path>) -> Result<Vec<String>> {
        self.error()
    }

    fn turn_command(&self, _: &HeadlessTurn) -> Result<Command> {
        self.error()
    }

    fn reader(&self) -> Box<dyn TurnReader> {
        claude::Claude.reader()
    }

    fn log_entries(&self, _: &Value) -> Vec<LogEntry> {
        vec![]
    }

    fn session_started(&self, _: &Path, _: &str, _: Option<&str>) -> bool {
        false
    }

    fn run_oneshot(&self, _: &Oneshot, _: &Settings, _: &Path, _: &str) -> Result<String> {
        self.error()
    }
}

/// Le registre est commun aux tests d'un même processus : ceux qui le remplacent ou le
/// comptent passent un par un.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids() -> Vec<&'static str> {
        AssistantRegistry::shared().iter().map(|a| a.id().as_str()).collect()
    }

    #[test]
    fn labels_sessions_by_assistant_name() {
        let _lock = test_lock();
        let registry = AssistantRegistry::shared();
        registry.declare(&[Declaration {
            id: "mon-agent".into(),
            name: "Mon agent".into(),
            binary: "/opt/mon-agent".into(),
            interactive_command: vec!["chat".into()],
            ..Default::default()
        }]);
        assert_eq!(registry.session_label("claude").as_deref(), Some("session Claude"));
        assert_eq!(
            registry.session_label("mon-agent").as_deref(),
            Some("session Mon agent")
        );
        assert_eq!(registry.session_label("vim"), None);
        registry.declare(&[]);
    }

    #[test]
    fn finds_assistants_by_id() {
        let _lock = test_lock();
        let registry = AssistantRegistry::shared();
        assert_eq!(ids(), ["claude", "codex", "local"]);
        for id in [AssistantId::CLAUDE, AssistantId::CODEX, AssistantId::LOCAL] {
            assert_eq!(registry.of(id).id(), id);
        }
        assert!(registry.get("gpt").is_none());
    }

    #[test]
    fn loads_declared_assistants() {
        let _lock = test_lock();
        let registry = AssistantRegistry::shared();
        let declare = |id: &str, stream: &str| Declaration {
            id: id.into(),
            name: "Mon agent".into(),
            binary: "agent".into(),
            stream: stream.into(),
            command: vec!["{prompt}".into()],
            interactive_command: vec!["{prompt}".into()],
            ..Default::default()
        };
        registry.declare(&[
            declare("mon-agent", "text"),
            declare("casse", "xml"),
            declare("codex", "text"),
            declare("mon-agent", "codex"),
            declare("Pas un nom", "text"),
        ]);
        assert_eq!(ids(), ["claude", "codex", "local", "mon-agent", "casse"]);
        let id = AssistantId::parse("mon-agent").unwrap();
        assert_eq!(registry.of(id).name(), "Mon agent");
        assert_eq!(serde_json::from_value::<AssistantId>("mon-agent".into()).unwrap(), id);
        // Invalide : connu, mais pas proposé.
        assert_eq!(AssistantId::parse("casse"), None);
        assert!(registry.get("casse").unwrap().problem().unwrap().contains("xml"));
        // Identifiant intégré, en double ou mal formé : gardé à part, avec sa raison.
        let refused = registry.refused();
        let expected = [
            ("codex", "réservé à un assistant intégré"),
            ("mon-agent", "déjà déclaré"),
            ("Pas un nom", "invalide"),
        ];
        assert_eq!(refused.len(), expected.len(), "{refused:?}");
        for (r, (id, problem)) in refused.iter().zip(expected) {
            assert_eq!((r.id.as_str(), r.name.as_str()), (id, "Mon agent"));
            assert!(r.problem.contains(problem), "{r:?}");
        }
        // Une conversation se propose aux déclarés valides, pas au modèle local, mené par Codex.
        let offered = crate::assistants::for_conversations(registry);
        let offered: Vec<_> = offered.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(offered, ["claude", "codex", "mon-agent"]);
        // La liste de l'interface les montre toutes avec leur erreur.
        let listed: Vec<_> = crate::assistants::list_with(registry, &Default::default())
            .into_iter()
            .map(|a| (a.id, a.problem.is_some()))
            .collect();
        let listed: Vec<_> = listed.iter().map(|(id, refused)| (id.as_str(), *refused)).collect();
        assert_eq!(
            listed,
            [
                ("claude", false),
                ("codex", false),
                ("local", false),
                ("mon-agent", false),
                ("casse", true),
                ("codex", true),
                ("mon-agent", true),
                ("Pas un nom", true),
            ]
        );
        registry.declare(&[]);
        assert!(registry.refused().is_empty());
        assert_eq!(ids(), ["claude", "codex", "local"]);
        assert_eq!(registry.of(id).id(), id);
    }

    #[test]
    fn reads_logs_of_any_assistant() {
        let registry = AssistantRegistry::shared();
        let claude = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Fait."}]}});
        assert_eq!(registry.log_entries(&claude)[0].text, "Fait.");
        let codex = json!({"type": "item.completed", "item": {"type": "agent_message", "text": "Corrigé"}});
        // Codex et le modèle local ont le même format : une seule étape, pas deux.
        assert_eq!(registry.log_entries(&codex).len(), 1);
        assert_eq!(
            registry.log_entries(&json!({"type": TEXT_LINE, "text": "lu"}))[0].text,
            "lu"
        );
        assert!(registry.log_entries(&json!({"type": "autre"})).is_empty());
        // Conversation : mêmes lignes, chacune lue une seule fois.
        let mut chat = Chat::default();
        for line in [
            &claude,
            &codex,
            &json!({"type": TEXT_LINE, "text": "lu"}),
            &json!({"type": "autre"}),
        ] {
            registry.read_chat(line, &mut chat);
        }
        let chat: Vec<_> = chat
            .select(10, 0)
            .into_iter()
            .map(|e| (e.seq, e.kind, e.text))
            .collect();
        let said = |seq, text: &str| (seq, "assistant".to_string(), text.to_string());
        assert_eq!(chat, [said(0, "Fait."), said(1, "Corrigé"), said(2, "lu")]);
    }

    /// Seul Claude applique les verrous des autres tâches (hooks d'IDEuh).
    #[test]
    fn only_claude_enforces_write_locks() {
        let locks = |id: AssistantId| AssistantRegistry::shared().of(id).capabilities().write_locks;
        assert!(locks(AssistantId::CLAUDE));
        assert!(!locks(AssistantId::CODEX) && !locks(AssistantId::LOCAL));
        let id = AssistantId::stored("mon-agent").unwrap();
        assert!(!Declared::new(id, Declaration::default()).capabilities().write_locks);
    }
}

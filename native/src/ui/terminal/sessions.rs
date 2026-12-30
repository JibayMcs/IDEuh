//! Conversations et sessions de tâches retrouvées à la réouverture du projet, dans la session
//! qu'écrivait aussi la version Tauri (`claudeTabs` et `activeClaude`, `ideuh_core::local_store`).
//!
//! Leurs onglets reviennent arrêtés, sans rien lancer : une session relancée consommerait du quota.
//! Entrée dans l'onglet, ou la conversation choisie dans son panneau, la reprend.

use std::collections::HashMap;

use gpui::{Context, Focusable, SharedString, Window};
use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::local_store::{self, OpenConversations};
use ideuh_core::tasks;
use ideuh_core::{conversations, core::executor};

use super::{RESTORED_MAX, TerminalsPanel};
use crate::app::saver::Saver;
use crate::terminal::hosted::Launch;

/// Sessions ouvertes la dernière fois, et qui existent encore.
pub(super) struct Earlier {
    core: Core,
    root: String,
    sessions: Vec<(String, SharedString, Launch)>,
    active: Option<String>,
}

/// Lit les sessions ouvertes la dernière fois ; `None` si ce n'est pas possible : rien n'est alors
/// enregistré, pour ne pas les perdre.
pub(super) async fn earlier(core: Core, root: String) -> Option<Earlier> {
    let read = read(&core, &root).await;
    let (sessions, active) = read
        .inspect_err(|e| eprintln!("[ideuh] conversations ouvertes non retrouvées : {e}"))
        .ok()?;
    Some(Earlier {
        core,
        root,
        sessions,
        active,
    })
}

type Found = (Vec<(String, SharedString, Launch)>, Option<String>);

async fn read(core: &Core, root: &str) -> Result<Found> {
    let (reader, asked) = (core.clone(), root.to_string());
    let open = executor::spawn_blocking(move || local_store::open_conversations(&reader, &asked));
    let open = open
        .await
        .map_err(|e| ideuh_core::error::Error::msg(e.to_string()))??;
    if open.ids.is_empty() {
        return Ok((Vec::new(), None));
    }
    let mut known = HashMap::new();
    for conversation in conversations::conversations(core, root).await? {
        let launch = Launch::Conversation {
            root: root.to_string(),
            id: conversation.id.clone(),
        };
        known.insert(conversation.id, (conversation.title.into(), launch));
    }
    // Le worktree d'une tâche demande sa propre commande.
    for task in tasks::task_list(core, root).await? {
        let launch = Launch::Task {
            root: root.to_string(),
            id: task.id,
            cwd: task.cwd,
        };
        known.insert(task.session_id, (task.title.into(), launch));
    }
    let sessions = open.ids.into_iter().filter_map(|id| {
        let (title, launch) = known.remove(&id)?;
        Some((id, title, launch))
    });
    Ok((sessions.collect(), open.active))
}

impl TerminalsPanel {
    /// Rouvre, arrêtés, les onglets des sessions d'avant, après les autres. Celui de la
    /// conversation active est affiché si l'utilisateur n'a pas encore choisi le sien.
    pub(super) fn restore_sessions(
        &mut self,
        earlier: Earlier,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Earlier {
            core,
            root,
            mut sessions,
            active,
        } = earlier;
        let held = sessions.split_off(sessions.len().min(RESTORED_MAX as usize));
        self.held_sessions = held.into_iter().map(|(id, _, _)| id).collect();
        let early = self.tabs.iter().any(|tab| tab.session.is_some());
        for (session, title, launch) in sessions {
            // Déjà rouverte par l'utilisateur.
            if self.of_session(&session).is_some() {
                continue;
            }
            let tab = self.tab(launch, Some(title), Some(session), window, cx);
            // Avant son premier affichage : elle ne démarrera pas d'elle-même.
            tab.view.update(cx, |view, cx| view.stop(cx));
            self.tabs.push(tab);
        }
        let shown = active.as_deref().and_then(|id| self.of_session(id));
        let focused = self.focus_handle(cx).contains_focused(window, cx);
        match shown {
            Some(index) if !self.chosen && !focused => {
                self.active = index;
                self.announce(cx);
            }
            _ if self.last_session.is_none() => self.last_session = active,
            _ => {}
        }
        // Une session ouverte entre-temps est à enregistrer.
        self.saved_sessions = Some(match early {
            true => OpenConversations::default(),
            false => self.open_sessions(),
        });
        self.sessions_saver = Some(Saver::new("conversations ouvertes", move |open| {
            local_store::save_open_conversations(&core, &root, &open)
        }));
        self.changed(cx);
    }

    fn open_sessions(&self) -> OpenConversations {
        let mut ids: Vec<String> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.session.clone())
            .collect();
        // Puis celles sans onglet.
        let held = self.held_sessions.iter();
        let held: Vec<String> = held.filter(|id| !ids.contains(id)).cloned().collect();
        ids.extend(held);
        let active = self.last_session.clone().filter(|id| ids.contains(id));
        OpenConversations { ids, active }
    }

    /// Enregistre les sessions ouvertes et la dernière montrée, si elles ont changé.
    pub(super) fn save_sessions(&mut self) {
        let open = self.open_sessions();
        if let (Some(saved), Some(saver)) = (&mut self.saved_sessions, &self.sessions_saver)
            && *saved != open
        {
            saved.clone_from(&open);
            saver.save(open);
        }
    }
}

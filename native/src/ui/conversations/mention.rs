//! « Envoyer à Claude » : un fichier, ou des lignes de ce fichier, mentionnés dans une conversation
//! au format de la version Tauri (`@src/a.rs#L3-7 `). Rien n'est validé : l'utilisateur complète sa
//! demande.
//!
//! La mention va à la session active, sinon à une autre session ouverte, sinon à une nouvelle
//! conversation. Une session qui s'ouvre la reçoit quand son assistant est prêt.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Action, App, Context, EventEmitter, KeyBinding, Window, actions};
use ideuh_core::conversations;
use ideuh_core::core::executor;
use ideuh_core::handoff;
use ideuh_core::platform::Slash;

use super::ConversationsView;
use crate::app::Workspace;

actions!(ideuh_mention, [SendToClaude, SendActiveFile]);

/// Le raccourci de la version Tauri, dans l'éditeur seulement.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "ctrl-alt-k",
        SendToClaude,
        Some("IdeuhFiles"),
    )]);
}

/// Identifiant, clé du titre, raccourci et action.
type Command = (
    &'static str,
    &'static str,
    Option<&'static str>,
    Box<dyn Action>,
);

/// Commandes proposées par la palette, en plus de celles du registre.
pub fn commands() -> [Command; 2] {
    [
        (
            "claude.sendSelection",
            "editor.sendToClaude",
            Some("Ctrl+Alt+K"),
            Box::new(SendToClaude),
        ),
        (
            "claude.sendActiveFile",
            "palette.cmd.sendActiveFile",
            None,
            Box::new(SendActiveFile),
        ),
    ]
}

/// Le champ de saisie de l'assistant s'affiche un peu après l'annonce de la session.
const SETTLE: Duration = Duration::from_millis(400);
/// Au-delà, un assistant qui n'annonce rien (sans hooks) est supposé prêt.
const SILENT: Duration = Duration::from_secs(6);

/// Demande d'envoi à une conversation, émise par le [`Workspace`] du projet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub path: PathBuf,
    /// Première et dernière lignes, à partir de 1 ; `None` : tout le fichier.
    pub lines: Option<(u32, u32)>,
}

impl EventEmitter<Mention> for Workspace {}

impl Mention {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lines: None,
        }
    }

    /// Texte à taper, terminé par une espace. Le chemin part de la racine du projet ; ailleurs, il
    /// est complet.
    fn text(&self, root: &Path) -> String {
        let path = self.path.strip_prefix(root).unwrap_or(&self.path).slash();
        // Un retour à la ligne dans un nom de fichier validerait la saisie.
        let path: String = path.chars().filter(|c| !c.is_control()).collect();
        let lines = match self.lines {
            Some((first, last)) if first == last => format!("#L{first}"),
            Some((first, last)) => format!("#L{first}-{last}"),
            None => String::new(),
        };
        format!("@{path}{lines} ")
    }
}

/// Lignes (à partir de 1) d'une sélection donnée par ses positions (à partir de 0). Une sélection
/// qui finit au début d'une ligne ne la contient pas.
pub fn selected_lines(start: (u32, u32), end: (u32, u32)) -> Option<(u32, u32)> {
    if start == end {
        return None;
    }
    let last = match end {
        (line, 0) if line > start.0 => line - 1,
        (line, _) => line,
    };
    Some((start.0 + 1, last + 1))
}

impl ConversationsView {
    pub(super) fn mention(
        &mut self,
        mention: &Mention,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let text = mention.text(Path::new(&root));
        if let Some(waiting) = &mut self.creating {
            waiting.push_str(&text);
            return;
        }
        if let Some(id) = self.mention_target() {
            self.type_into(id, &text, window, cx);
            return;
        }
        self.creating = Some(text);
        let work =
            executor::spawn(async move { conversations::create(&core, &root, None, None).await });
        self.run_or(
            work,
            window,
            cx,
            |this, id, window, cx| {
                let text = this.creating.take().unwrap_or_default();
                this.type_into(id, &text, window, cx);
            },
            |this| this.creating = None,
        );
    }

    /// Session active, ouverte ou qui s'ouvre, sinon la première ouverte de la liste.
    fn mention_target(&self) -> Option<String> {
        let usable = |id: &&str| self.open.contains_key(*id) || self.is_opening(id);
        let active = self.active.as_deref().filter(usable);
        let mut listed = self.list.iter().map(|c| c.id.as_str());
        active.or_else(|| listed.find(usable)).map(String::from)
    }

    /// Tape `text` dans la session, ouverte au besoin, dès qu'elle est prête.
    fn type_into(&mut self, id: String, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ready(&id, cx) {
            self.insert_command(&id, text, cx);
            return;
        }
        // Les mentions suivantes s'ajoutent à la première.
        self.pending.entry(id.clone()).or_default().push_str(text);
        if !self.is_opening(&id) {
            self.open(id, window, cx);
        }
        self.settle(cx);
    }

    fn is_ready(&self, id: &str, cx: &Context<Self>) -> bool {
        if self.is_opening(id) || self.pending.contains_key(id) {
            return false;
        }
        match handoff::open_sessions(self.workspace.read(cx).core()).get(id) {
            Some(Some(_)) => true,
            Some(None) => self.waited(id, cx) >= SILENT,
            None => false,
        }
    }

    /// Temps écoulé depuis que la session est ouverte.
    fn waited(&self, id: &str, cx: &Context<Self>) -> Duration {
        let now = cx.background_executor().now();
        let since = self.opened_at.get(id);
        since.map_or(Duration::ZERO, |at| now.duration_since(*at))
    }

    /// Programme l'envoi des mentions en attente des sessions maintenant ouvertes.
    pub(super) fn settle(&mut self, cx: &mut Context<Self>) {
        let waiting = self.pending.keys().filter(|id| !self.is_opening(id));
        let due: Vec<(String, Duration)> = waiting
            .filter_map(|id| {
                let delay = match self.open.get(id)? {
                    Some(_) => SETTLE,
                    None => SILENT.saturating_sub(self.waited(id, cx)),
                };
                Some((id.clone(), delay))
            })
            .collect();
        for (id, delay) in due {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| {
                    // Relancée entre-temps : elle recevra le texte une fois rouverte.
                    if this.is_opening(&id) {
                        return;
                    }
                    if let Some(text) = this.pending.remove(&id) {
                        // Sans reprendre le focus : l'utilisateur est peut-être ailleurs.
                        handoff::insert(this.workspace.read(cx).core(), &id, &text);
                    }
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_is_written_like_the_tauri_version() {
        let root = Path::new("/projet");
        let text = |path: &str, lines| {
            let path = path.into();
            Mention { path, lines }.text(root)
        };
        assert_eq!(text("/projet/src/a.rs", None), "@src/a.rs ");
        assert_eq!(text("/projet/src/a.rs", Some((3, 3))), "@src/a.rs#L3 ");
        assert_eq!(text("/projet/src/a.rs", Some((3, 7))), "@src/a.rs#L3-7 ");
        assert_eq!(text("/ailleurs/b.rs", None), "@/ailleurs/b.rs ");
        assert_eq!(text("/projet/a\r\nb", None), "@ab ");
    }

    #[test]
    fn a_selection_gives_its_lines() {
        assert_eq!(selected_lines((4, 2), (4, 2)), None);
        assert_eq!(selected_lines((4, 2), (4, 5)), Some((5, 5)));
        assert_eq!(selected_lines((4, 0), (6, 1)), Some((5, 7)));
        assert_eq!(selected_lines((4, 0), (6, 0)), Some((5, 6)));
    }
}

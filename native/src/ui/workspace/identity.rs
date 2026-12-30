//! Ce qui fait reconnaître un panneau partout où il est nommé : barre d'activité, onglets du bas,
//! infobulles. Son icône, son nom, et la commande du registre qui l'affiche ou le replie.

use gpui::{Action, SharedString};

use super::arrangement::View;
use crate::app::commands::{self, Command};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

impl View {
    pub fn icon(self) -> IconName {
        match self {
            Self::Editor => IconName::CodeXml,
            Self::Files => IconName::Files,
            Self::Search => IconName::Search,
            Self::Changes => IconName::GitBranch,
            Self::History => IconName::RotateCcwClock,
            Self::Tasks => IconName::Workflow,
            Self::Claude => IconName::MessagesSquare,
            Self::Terminal => IconName::SquareTerminal,
            Self::Problems => IconName::CircleAlert,
            Self::Debug => IconName::Bug,
        }
    }

    /// Nom de la vue, le même partout.
    pub fn label(self) -> SharedString {
        t(self.title())
    }

    /// Identifiant de la commande qui affiche la vue, ou replie sa zone. Celle de la recherche
    /// l'affiche toujours et y place le curseur.
    pub fn command(self) -> &'static str {
        match self {
            Self::Editor => "layout.editor",
            Self::Files => "view.files",
            Self::Search => "search.files",
            Self::Changes => "view.changes",
            Self::History => "view.history",
            Self::Tasks => "view.tasks",
            Self::Claude => "view.claude",
            Self::Terminal => "view.terminal",
            Self::Problems => "view.problems",
            Self::Debug => "view.debug",
        }
    }

    pub fn action(self) -> Option<Box<dyn Action>> {
        commands::find(self.command()).map(Command::action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_view_has_its_command_and_its_own_icon() {
        let mut icons = Vec::new();
        for view in View::ALL {
            assert!(view.action().is_some(), "{view:?}");
            assert!(!icons.contains(&view.icon()), "{view:?}");
            icons.push(view.icon());
        }
    }
}

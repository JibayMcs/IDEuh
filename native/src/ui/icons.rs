//! Icônes de l'application : des SVG de Lucide, embarqués un par un dans le binaire. Jamais
//! d'emoji ni de symbole Unicode en guise d'icône.
//!
//! Le catalogue complet est dans `gpui-kit-assets` : ajouter le nom de l'icône à la liste
//! ci-dessous (`folder-open.svg` devient `FolderOpen`), puis l'utiliser par
//! `IconName::FolderOpen`.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};
pub use gpui_kit_assets::IconName;

gpui_kit_assets::icon_assets!(
    AppIcons,
    [
        ArrowRightLeft,
        Bot,
        CaseSensitive,
        ChevronDown,
        ChevronRight,
        ChevronUp,
        Circle,
        CircleCheck,
        CircleDot,
        CircleQuestionMark,
        Clock,
        File,
        Files,
        GitFork,
        HardDrive,
        ListChecks,
        LockKeyhole,
        RefreshCw,
        Regex,
        Search,
        Settings,
        SquareSlash,
        SquareTerminal,
        Trash,
        WholeWord,
        X
    ]
);

/// Icônes de l'application, puis celles dont les composants de gpui-component ont besoin.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        // Icônes de fichiers de l'explorateur, en couleurs.
        if let Some(icon) = super::explorer::load_icon(path) {
            return Ok(Some(Cow::Borrowed(icon)));
        }
        match AppIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = AppIcons.list(path)?;
        names.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une icône absente du binaire laisserait un vide à l'écran, sans erreur.
    #[test]
    fn icons_used_by_the_views_are_embedded() {
        for icon in [
            IconName::ArrowRightLeft,
            IconName::SquareSlash,
            IconName::Bot,
            IconName::CaseSensitive,
            IconName::ChevronDown,
            IconName::ChevronRight,
            IconName::ChevronUp,
            IconName::GitFork,
            IconName::Search,
            IconName::Circle,
            IconName::CircleCheck,
            IconName::CircleDot,
            IconName::CircleQuestionMark,
            IconName::ListChecks,
            IconName::File,
            IconName::Regex,
            IconName::WholeWord,
            IconName::Clock,
            IconName::Files,
            IconName::Folder,
            IconName::FolderOpen,
            IconName::HardDrive,
            IconName::LockKeyhole,
            IconName::Plus,
            IconName::Settings,
            IconName::RefreshCw,
            IconName::SquareTerminal,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::X,
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().is_some(), "{path}");
        }
    }
}

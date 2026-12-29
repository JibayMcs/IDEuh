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
        Archive,
        ArrowBigRight,
        ArrowDown,
        ArrowDownToDot,
        ArrowRightLeft,
        ArrowUp,
        ArrowUpFromDot,
        BadgeCheck,
        Ban,
        Bell,
        Bot,
        Bug,
        CaseSensitive,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        Circle,
        CircleAlert,
        CircleCheck,
        CircleDot,
        CircleQuestionMark,
        CircleX,
        Clock,
        CodeXml,
        Columns2,
        Copy,
        Cpu,
        ExternalLink,
        Eye,
        EyeOff,
        File,
        FileArchive,
        FileDiff,
        FileText,
        FileType,
        Files,
        Film,
        Flag,
        FlaskConical,
        FolderOpen,
        GitBranch,
        GitFork,
        GitMerge,
        HardDrive,
        Image,
        Info,
        Lightbulb,
        ListChecks,
        ListOrdered,
        LoaderCircle,
        LockKeyhole,
        Maximize,
        MemoryStick,
        Music,
        Network,
        Pause,
        Pencil,
        Play,
        Plus,
        RedoDot,
        RefreshCw,
        Regex,
        Rows2,
        ScanEye,
        Search,
        Settings,
        ShieldCheck,
        ShieldOff,
        Square,
        SquareSlash,
        SquareTerminal,
        Tag,
        Target,
        Telescope,
        Terminal,
        Trash,
        TriangleAlert,
        Unlink,
        UserPen,
        WholeWord,
        Workflow,
        Box,
        Braces,
        Hash,
        List,
        ListChevronsDownUp,
        Package,
        PanelBottom,
        PanelLeft,
        PanelRight,
        PanelsTopLeft,
        Puzzle,
        Replace,
        ReplaceAll,
        SquareFunction,
        Undo2,
        UnfoldVertical,
        Variable,
        Zap,
        ZoomIn,
        ZoomOut,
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
            IconName::ArrowUpFromDot,
            IconName::BadgeCheck,
            IconName::Ban,
            IconName::Bell,
            IconName::Check,
            IconName::CodeXml,
            IconName::Columns2,
            IconName::Eye,
            IconName::EyeOff,
            IconName::PanelBottom,
            IconName::PanelLeft,
            IconName::PanelRight,
            IconName::PanelsTopLeft,
            IconName::ShieldCheck,
            IconName::ShieldOff,
            IconName::FileDiff,
            IconName::ListOrdered,
            IconName::Rows2,
            IconName::UnfoldVertical,
            IconName::CircleAlert,
            IconName::CircleX,
            IconName::Copy,
            IconName::Cpu,
            IconName::MemoryStick,
            IconName::Flag,
            IconName::FlaskConical,
            IconName::GitBranch,
            IconName::GitMerge,
            IconName::Image,
            IconName::Info,
            IconName::Lightbulb,
            IconName::LoaderCircle,
            IconName::Maximize,
            IconName::Network,
            IconName::Pause,
            IconName::Pencil,
            IconName::Play,
            IconName::ScanEye,
            IconName::Tag,
            IconName::Target,
            IconName::Telescope,
            IconName::Terminal,
            IconName::Unlink,
            IconName::UserPen,
            IconName::Workflow,
            IconName::ArrowDownToDot,
            IconName::ArrowRightLeft,
            IconName::Square,
            IconName::SquareSlash,
            IconName::Archive,
            IconName::ArrowBigRight,
            IconName::ArrowDown,
            IconName::ArrowUp,
            IconName::Bot,
            IconName::Bug,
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
            IconName::RedoDot,
            IconName::RefreshCw,
            IconName::SquareTerminal,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::Box,
            IconName::Braces,
            IconName::Hash,
            IconName::List,
            IconName::ListChevronsDownUp,
            IconName::Package,
            IconName::Puzzle,
            IconName::Replace,
            IconName::ReplaceAll,
            IconName::SquareFunction,
            IconName::Undo2,
            IconName::Variable,
            IconName::Zap,
            IconName::ChevronLeft,
            IconName::ExternalLink,
            IconName::FileArchive,
            IconName::FileText,
            IconName::FileType,
            IconName::Film,
            IconName::Music,
            IconName::ZoomIn,
            IconName::ZoomOut,
            IconName::X,
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().is_some(), "{path}");
        }
    }
}

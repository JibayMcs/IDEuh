//! Icône d'une commande de la palette : la sienne, sinon celle de sa catégorie.

use crate::app::commands::{Category, Command};
use crate::ui::icons::IconName;

pub(super) fn of(command: &Command) -> IconName {
    match command.id {
        "view.files" => IconName::Files,
        "view.claude" => IconName::MessagesSquare,
        "claude.new" => IconName::Plus,
        "app.preferences" => IconName::Settings,
        "app.home" => IconName::House,
        "app.help" => IconName::CircleQuestionMark,
        "theme.dark" => IconName::Moon,
        "theme.light" | "theme.system" | "theme.toggle" => IconName::Sun,
        "file.quickOpen" => IconName::File,
        "symbol.search" | "symbol.file" => IconName::Braces,
        "search.files" | "editor.find" | "terminal.search" => IconName::Search,
        "editor.replace" => IconName::Replace,
        "project.open" => IconName::FolderOpen,
        "tab.close" | "tab.closeAll" | "app.quit" => IconName::X,
        "layout.left" => IconName::PanelLeft,
        "layout.right" => IconName::PanelRight,
        "layout.bottom" => IconName::PanelBottom,
        "debug.start" => IconName::Play,
        "debug.pause" => IconName::Pause,
        "debug.stop" => IconName::Square,
        "debug.restart" => IconName::RefreshCw,
        "debug.stepOver" => IconName::RedoDot,
        "debug.stepIn" => IconName::ArrowDownToDot,
        "debug.stepOut" => IconName::ArrowUpFromDot,
        "debug.toggleBreakpoint" => IconName::CircleDot,
        "run.start" => IconName::CirclePlay,
        "run.stop" => IconName::CircleStop,
        "orchestrator.open" => IconName::Workflow,
        _ => match command.category {
            Category::File => IconName::FileText,
            Category::View => IconName::AppWindow,
            Category::Claude => IconName::Bot,
            Category::Terminal => IconName::SquareTerminal,
            Category::Debug => IconName::Bug,
            Category::Git => IconName::GitBranch,
            Category::Analysis => IconName::ScanEye,
        },
    }
}

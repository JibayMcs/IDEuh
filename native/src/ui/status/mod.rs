//! Widgets de la barre d'état ([`super::statusbar`]) : serveurs MCP du projet et ressources de la
//! machine. Les mesures sont au cœur (`claude_cli::mcp_list`, `sysmon::system_stats`), lancées
//! hors du fil principal.

pub mod mcp;
pub mod system;

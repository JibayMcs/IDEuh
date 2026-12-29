//! Terminaux demandés par une autre vue que leur volet (panneau des conversations). La demande est
//! émise par le [`Workspace`] du projet ; le volet terminal s'y abonne, comme l'éditeur à
//! `OpenFile`.

use gpui::{EventEmitter, SharedString};

use super::Workspace;

/// Demande adressée au volet terminal d'un projet.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalRequest {
    /// Ouvre un onglet qui lance cette commande, le montre et lui donne le focus.
    Run(TerminalCommand),
    /// Montre l'onglet de cette session, déjà ouverte, et lui donne le focus.
    Show { session: String },
    /// Ouvre (ou montre) la session d'une tâche, dans son worktree (`tasks::task_launch`).
    Task {
        id: String,
        cwd: String,
        title: SharedString,
        session: String,
        /// Lancée sans demande de permissions.
        bypass: bool,
    },
    /// Ferme l'onglet d'une session : l'utilisateur rend la main à l'agent.
    Close { session: String },
}

/// Commande à lancer dans un nouvel onglet, préparée par le cœur.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalCommand {
    /// Titre de l'onglet.
    pub title: SharedString,
    /// Conversation ou tâche à laquelle l'onglet appartient. Un onglet fini de la même session est
    /// remplacé.
    pub session: Option<String>,
    pub program: String,
    pub args: Vec<String>,
    /// Dossier de travail.
    pub cwd: String,
    /// Variables en plus de celles du terminal ; elles rattachent le terminal à sa session.
    pub env: Vec<(String, String)>,
    /// Session lancée sans demande de permissions.
    pub bypass: bool,
    /// Relance : l'onglet de la session est remplacé même si elle tourne encore.
    pub replace: bool,
}

/// L'onglet d'une session vient d'être affiché : elle devient la session active du projet.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionShown {
    pub session: String,
    pub title: SharedString,
}

impl EventEmitter<TerminalRequest> for Workspace {}
impl EventEmitter<SessionShown> for Workspace {}

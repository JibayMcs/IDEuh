//! Ce que le cœur demande à l'interface qui l'héberge (Tauri aujourd'hui, gpui demain).
//!
//! Les méthodes s'appellent depuis n'importe quel fil. Le presse-papiers n'y est pas : le cœur
//! le lit et l'écrit lui-même (`clipboard.rs`, par `arboard`).
//!
//! Verrou des onglets : `EventSink::send` (`event.rs`), donc `Core::emit` et `tabs::emit_project`,
//! ne doit jamais être appelé en tenant `core.tabs`. Pour un événement de projet, l'interface
//! cherche les onglets destinataires par `tabs::loaded_on`, qui reprend ce verrou, non réentrant :
//! le fil se bloquerait. Seule exception, interne à `tabs.rs` : `TabsChanged`, de portée `App`, que
//! `send` doit donc transmettre sans revenir vers `tabs`.

use std::path::{Path, PathBuf};

use super::WorkspaceId;
use crate::error::Result;

/// Dialogue d'enregistrement d'un fichier.
#[derive(Debug, Clone)]
pub struct SaveFile {
    pub title: String,
    pub file_name: String,
    /// Type de fichier proposé : son nom et ses extensions, sans le point.
    pub filter: Option<(String, Vec<String>)>,
}

/// Question à deux réponses.
#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    pub accept: String,
    pub cancel: String,
}

/// Interface qui héberge le cœur : dialogues, alertes, fenêtre principale, système.
pub trait Host: Views {
    /// Choix d'un dossier ; `None` si l'utilisateur annule. Bloquant : hors du fil principal.
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>>;

    /// Choix du fichier à écrire ; `None` si l'utilisateur annule. Bloquant : hors du fil
    /// principal.
    fn save_file(&self, request: SaveFile) -> Result<Option<PathBuf>>;

    /// Vrai si l'utilisateur accepte. Bloquant : hors du fil principal.
    fn confirm(&self, request: Confirm) -> bool;

    /// Notification de bureau.
    fn notify(&self, title: &str, body: &str) -> Result<()>;

    /// Signale la fenêtre dans la barre des tâches.
    fn request_attention(&self);

    /// La fenêtre principale a le focus.
    fn is_focused(&self) -> bool;

    /// Affiche la fenêtre principale, dé-réduite ; faux si elle n'existe pas.
    fn show_window(&self) -> bool;

    /// Met la fenêtre principale au premier plan avec le focus clavier (voir `focus.rs`).
    fn raise_window(&self);

    /// Ouvre une adresse (http, https, mailto) avec l'application du système.
    fn open_url(&self, url: &str) -> Result<()>;

    /// Montre un fichier ou un dossier dans le gestionnaire de fichiers du système.
    fn reveal(&self, path: &Path) -> Result<()>;

    /// Ouvre un fichier avec l'application par défaut du système. Bloquant : hors du fil principal.
    fn open_path(&self, path: &Path) -> Result<()> {
        crate::open::open_path(path)
    }

    /// Autorise l'interface à lire les médias (images, vidéos, sons) sous `root`.
    fn allow_media(&self, root: &Path) -> Result<()>;
}

/// Vues des onglets de projet et pages web natives posées sur elles. L'état des onglets est au
/// cœur (`tabs.rs`), qui appelle ces méthodes en tenant son verrou : elles ne doivent jamais
/// revenir vers `tabs`.
pub trait Views: Send + Sync {
    /// Crée la vue d'un onglet, sur son projet ou sur l'écran d'accueil.
    fn open_workspace(&self, id: &WorkspaceId, root: Option<&str>) -> Result<()>;

    /// Affiche la vue d'un onglet et lui donne le focus.
    fn show_workspace(&self, id: &WorkspaceId);

    fn hide_workspace(&self, id: &WorkspaceId);

    fn close_workspace(&self, id: &WorkspaceId);

    /// Ferme les pages web d'un onglet de projet (pas les onglets globaux).
    fn close_pages_of(&self, id: &WorkspaceId);

    /// Masque les pages web d'un onglet qui passe en arrière-plan.
    fn hide_pages_of(&self, id: &WorkspaceId);

    /// Masque les onglets globaux, sauf la page `except`.
    fn hide_global_pages(&self, except: Option<&str>);

    /// Ferme une page web, quel que soit son propriétaire.
    fn close_page(&self, page: &str);
}

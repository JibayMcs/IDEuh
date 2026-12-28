//! Règles des pages web natives, communes aux onglets (`tabs.rs`) et à l'interface qui les affiche :
//! adresses permises, navigation, nouvelles fenêtres, identifiants et propriété des pages. Les vues
//! elles-mêmes sont à l'interface (`core::Views`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use url::Url;

use crate::core::WorkspaceId;
use crate::error::{Error, Result};

/// Adresse à charger : http ou https, avec un hôte et sans identifiants incorporés.
pub fn parse_url(raw: &str) -> Result<Url> {
    let raw = raw.trim();
    let url = Url::parse(raw).map_err(|_| Error::msg(format!("adresse invalide : {raw}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::msg(format!(
            "seules les adresses http et https sont permises : {raw}"
        )));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(Error::msg(format!("adresse sans hôte : {raw}")));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::msg("adresse avec identifiants refusée"));
    }
    Ok(url)
}

/// Identifiant d'une page : lettres, chiffres, `-` et `_` (il entre dans le nom de la vue).
pub fn checked_id(id: &str) -> Result<&str> {
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(Error::msg(format!("identifiant de page invalide : {id}")));
    }
    Ok(id)
}

/// Navigation permise dans la vue : `about:blank` (page vide) et les adresses qu'accepte
/// `parse_url` (http ou https, avec un hôte, sans identifiants). Tout le reste (`file:`,
/// `javascript:`, schémas d'application) est bloqué.
pub fn navigation_allowed(url: &Url) -> bool {
    url.as_str() == "about:blank" || parse_url(url.as_str()).is_ok()
}

/// Ce qu'on fait d'une demande de nouvelle fenêtre d'une page (`window.open`, `target=_blank`).
#[derive(Debug, PartialEq, Eq)]
pub enum NewWindow {
    /// Adresse http(s) : chargée dans la même vue. Jamais dans le navigateur du système sans
    /// geste de l'utilisateur (une page pourrait sinon y ouvrir des onglets à volonté).
    SameView(Url),
    /// Tout le reste (schéma interne, `javascript:`, `file:`…) : refusé.
    Deny,
}

/// Décision pour une nouvelle fenêtre : jamais une fenêtre d'IDEuh, qui échapperait au filtre
/// de navigation de la vue.
pub fn new_window_decision(url: &Url) -> NewWindow {
    match parse_url(url.as_str()) {
        Ok(url) => NewWindow::SameView(url),
        Err(_) => NewWindow::Deny,
    }
}

/// Propriétaire de chaque page ouverte : l'onglet de projet, ou aucun pour un onglet global.
#[derive(Default, Clone)]
pub struct WebOwners(Arc<Mutex<HashMap<String, Option<WorkspaceId>>>>);

impl WebOwners {
    pub fn set_owner(&self, id: &str, owner: Option<WorkspaceId>) {
        self.0.lock().unwrap().insert(id.to_string(), owner);
    }

    /// `None` : page inconnue ; `Some(None)` : page d'un onglet global.
    pub fn owner_of(&self, id: &str) -> Option<Option<WorkspaceId>> {
        self.0.lock().unwrap().get(id).cloned()
    }

    pub fn forget(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    /// Pages retenues par `keep` (identifiant, propriétaire), retirées de la table si `forget`.
    pub fn pages_where(&self, keep: impl Fn(&str, Option<&WorkspaceId>) -> bool, forget: bool) -> Vec<String> {
        let mut owners = self.0.lock().unwrap();
        let ids: Vec<String> = owners
            .iter()
            .filter(|(id, owner)| keep(id, owner.as_ref()))
            .map(|(id, _)| id.clone())
            .collect();
        if forget {
            for id in &ids {
                owners.remove(id);
            }
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_http_and_https() {
        assert!(parse_url("https://example.com/a?b=1#c").is_ok());
        assert!(parse_url("  http://localhost:3000  ").is_ok());
        for bad in [
            "",
            "example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<b>x</b>",
            "ftp://example.com",
            "ideuh://localhost/index.html",
            "https://",
            "https://user:pw@example.com",
            "mailto:a@b.c",
        ] {
            assert!(parse_url(bad).is_err(), "{bad} devrait être refusée");
        }
    }

    #[test]
    fn page_ids_are_safe_view_names() {
        assert!(checked_id("page-1_a").is_ok());
        for bad in ["", "a b", "a/b", "../x", "é"] {
            assert!(checked_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn new_windows_open_in_the_same_view_or_are_denied() {
        let decide = |raw: &str| new_window_decision(&Url::parse(raw).unwrap());
        assert_eq!(
            decide("https://example.com/a?b=1"),
            NewWindow::SameView(Url::parse("https://example.com/a?b=1").unwrap())
        );
        assert!(matches!(decide("http://localhost:3000/"), NewWindow::SameView(_)));
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "about:blank",
            "ideuh://localhost/index.html",
            "mailto:a@b.c",
            "https://user:pw@example.com/",
        ] {
            assert_eq!(decide(bad), NewWindow::Deny, "{bad}");
        }
    }

    #[test]
    fn navigation_stays_on_the_web() {
        let allowed = |raw: &str| navigation_allowed(&Url::parse(raw).unwrap());
        assert!(allowed("https://example.com/a"));
        assert!(allowed("http://localhost:3000/"));
        assert!(allowed("about:blank"));
        for bad in [
            "about:config",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "ideuh://localhost/index.html",
            "tauri://localhost/",
            "mailto:a@b.c",
            "https://user:mdp@example.com/",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn pages_follow_their_owner() {
        let owners = WebOwners::default();
        let tab = WorkspaceId::tab(1);
        owners.set_owner("a", Some(tab.clone()));
        owners.set_owner("g", None);
        assert_eq!(owners.owner_of("a"), Some(Some(tab.clone())));
        assert_eq!(owners.owner_of("g"), Some(None));
        assert_eq!(owners.owner_of("x"), None);
        assert_eq!(owners.pages_where(|_, o| o.is_none(), false), ["g"]);
        assert_eq!(owners.pages_where(|_, o| o == Some(&tab), true), ["a"]);
        assert_eq!(owners.owner_of("a"), None);
        owners.forget("g");
        assert_eq!(owners.owner_of("g"), None);
    }
}

//! Règles des pages web natives, communes aux onglets (`tabs.rs`) et à l'interface qui les affiche :
//! adresses permises et identifiants. Les vues elles-mêmes sont à l'interface (`core::Views`).

use url::Url;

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
}

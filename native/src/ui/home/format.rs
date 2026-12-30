//! Textes d'une ligne de l'accueil : chemin raccourci et date du dernier usage.

use chrono::DateTime;
use gpui::SharedString;
use ideuh_core::i18n::dates::relative_time;

use super::super::i18n::{lang, t_with};

/// Dossiers gardés à la fin d'un chemin raccourci.
const KEPT: usize = 2;

pub fn home_dir() -> Option<String> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    home.into_string().ok()
}

/// Le dossier personnel devient `~`, et le milieu d'un chemin profond est élidé. Les séparateurs
/// sont montrés en `/`.
pub fn short_path(path: &str, home: Option<&str>) -> String {
    let path = path.replace('\\', "/");
    let home = home.map(|home| home.replace('\\', "/"));
    let home = home.as_deref().map(|home| home.trim_end_matches('/'));
    let inside = home
        .filter(|home| !home.is_empty())
        .and_then(|home| path.strip_prefix(home))
        .filter(|rest| rest.is_empty() || rest.starts_with('/'));
    let path = match inside {
        Some(rest) => format!("~{rest}"),
        None => path,
    };
    let parts: Vec<&str> = path.split('/').collect();
    // La racine (`~`, `C:` ou vide) et au moins deux dossiers à élider.
    if parts.len() <= KEPT + 2 {
        return path;
    }
    format!("{}/…/{}", parts[0], parts[parts.len() - KEPT..].join("/"))
}

/// Dernière activité dans les fichiers du projet (secondes Unix). Ce n'est pas sa dernière
/// ouverture : le texte le dit.
pub fn last_activity(at: i64) -> SharedString {
    let when = DateTime::from_timestamp(at, 0).map(|at| relative_time(at, lang()));
    t_with(
        "native.home.activity",
        &[("when", &when.unwrap_or_default())],
    )
}

#[cfg(test)]
mod tests {
    use ideuh_core::settings::Language;

    use super::*;
    use crate::ui::i18n::set_language;

    #[test]
    fn paths_are_shortened() {
        let home = Some("/home/u");
        for (path, short) in [
            ("/home/u", "~"),
            ("/home/u/dev/atlas", "~/dev/atlas"),
            ("/home/u/dev/clients/acme/portail", "~/…/acme/portail"),
            ("/home/user2/dev", "/home/user2/dev"),
            ("/tmp/a/b/c/proj", "/…/c/proj"),
            ("/srv/proj", "/srv/proj"),
        ] {
            assert_eq!(short_path(path, home), short, "{path}");
        }
        assert_eq!(
            short_path(r"C:\Users\u\dev\x\a\b", Some(r"C:\Users\u")),
            "~/…/a/b"
        );
        assert_eq!(short_path("/a/b", None), "/a/b");
    }

    #[test]
    fn dates_are_relative_then_written() {
        let ago = |seconds: i64| last_activity(chrono::Utc::now().timestamp() - seconds);
        set_language(Language::Fr);
        assert_eq!(ago(120), "Activité : il y a 2 min");
        assert_eq!(ago(90_000), "Activité : hier");
        // Au-delà d'une semaine, la date et non un nombre de jours (midi : même jour partout).
        let noon = 1_765_540_800;
        assert_eq!(last_activity(noon), "Activité : 12 déc. 2025");
        set_language(Language::En);
        assert_eq!(last_activity(noon), "Last activity: Dec 12, 2025");
    }
}

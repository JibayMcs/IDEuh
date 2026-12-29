//! Textes d'une ligne de l'accueil : chemin raccourci et date du dernier usage.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::SharedString;

use super::super::i18n::{t, t_with};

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

pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

/// Ancienneté d'un instant (secondes Unix).
pub fn ago(at: i64, now: i64) -> SharedString {
    let count = |key: &str, n: i64| t_with(key, &[("n", &n.to_string())]);
    match now.saturating_sub(at) {
        ..60 => t("common.time.justNow"),
        s @ 60..3_600 => count("common.time.minutesAgo", s / 60),
        s @ 3_600..86_400 => count("common.time.hoursAgo", s / 3_600),
        86_400..172_800 => t("common.time.yesterday"),
        s => count("common.time.daysAgo", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ages_change_unit() {
        let text = |seconds: i64| ago(1_000_000 - seconds, 1_000_000);
        assert_eq!(text(-5), t("common.time.justNow"));
        assert_eq!(text(120), t_with("common.time.minutesAgo", &[("n", "2")]));
        assert_eq!(text(7_200), t_with("common.time.hoursAgo", &[("n", "2")]));
        assert_eq!(text(90_000), t("common.time.yesterday"));
        assert_eq!(text(260_000), t_with("common.time.daysAgo", &[("n", "3")]));
    }
}

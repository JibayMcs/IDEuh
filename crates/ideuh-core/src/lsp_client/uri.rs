//! Chemins de fichiers et URI `file:` du protocole. Les serveurs n'encodent pas tous pareil
//! (`file:///c%3A/x`, espaces ou accents bruts) : on compare toujours des chemins, jamais des URI.

use std::path::{Path, PathBuf};

use url::Url;

/// URI d'un chemin absolu.
pub fn path_to_uri(path: &Path) -> String {
    Url::from_file_path(path)
        .map(String::from)
        // Chemin relatif : jamais en pratique, les chemins viennent du projet ouvert.
        .unwrap_or_else(|()| format!("file:{}", path.display()))
}

/// Chemin d'une URI de fichier ; `None` pour les documents virtuels (`jdt:`, `csharp:`…).
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok().filter(|u| u.scheme() == "file")?;
    let path = url.to_file_path().ok()?;
    #[cfg(windows)]
    {
        // Lettre de lecteur en majuscule et séparateurs `/`, comme partout dans IDEuh.
        use crate::platform::Slash;
        let mut text = path.slash();
        if text.as_bytes().get(1) == Some(&b':') {
            text[..1].make_ascii_uppercase();
        }
        Some(PathBuf::from(text))
    }
    #[cfg(not(windows))]
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn paths_survive_the_round_trip() {
        for path in ["/home/moi/a b/été 🦀.rs", "/x/100%/#1?.ts", "/x/[slug]/a+b.php"] {
            assert_eq!(uri_to_path(&path_to_uri(Path::new(path))), Some(path.into()), "{path}");
        }
        assert_eq!(path_to_uri(Path::new("/a b/é.rs")), "file:///a%20b/%C3%A9.rs");
        assert_eq!(uri_to_path("file:///a b/é.rs"), Some("/a b/é.rs".into()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_drives_are_normalized() {
        for uri in ["file:///c%3A/x/a.ts", "file:///c:/x/a.ts", "file:///C:/x/a.ts"] {
            assert_eq!(uri_to_path(uri), Some("C:/x/a.ts".into()), "{uri}");
        }
    }

    #[test]
    fn virtual_documents_have_no_path() {
        assert_eq!(uri_to_path("jdt://contents/rt.jar/java.lang/String.class"), None);
        assert_eq!(uri_to_path("pas une uri"), None);
    }
}

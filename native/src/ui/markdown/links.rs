//! Cibles des liens et des images d'un texte Markdown.

use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    /// À ouvrir dans le navigateur du système.
    Web(String),
    /// Titre du même document.
    Anchor(String),
    /// Fichier, et ligne à partir de 1 (`#L12`).
    File(PathBuf, Option<u32>),
}

/// Image à lire, voir `images.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Picture {
    /// Fichier, pas encore vérifié : il peut être hors du projet.
    File(PathBuf),
    /// Adresse `data:`, qui porte l'image.
    Data(String),
}

/// Où se trouve un document : ses chemins relatifs partent de son dossier, ceux qui commencent
/// par `/` de la racine du projet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Place {
    pub dir: PathBuf,
    pub root: Option<PathBuf>,
}

/// Protocole d'une adresse (`https`, `javascript`…).
fn scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    let letters = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let valid =
        scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(letters);
    valid.then_some(scheme)
}

fn decode(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

impl Place {
    pub fn of(document: &Path, root: Option<&Path>) -> Self {
        Self {
            dir: document.parent().unwrap_or(document).to_path_buf(),
            root: root.map(Path::to_path_buf),
        }
    }

    /// Chemin d'une cible, `..` résolus, sans regarder le disque.
    fn path(&self, target: &str) -> Option<PathBuf> {
        let target = decode(target.split(['?', '#']).next()?);
        let absolute = Path::new(&target);
        if let Some(root) = &self.root
            && absolute.is_absolute()
            && absolute.starts_with(root)
        {
            return Some(absolute.to_path_buf());
        }
        let mut path = match (target.starts_with('/'), &self.root) {
            (true, Some(root)) => root.clone(),
            (true, None) => return Some(PathBuf::from(target)),
            (false, _) => self.dir.clone(),
        };
        for part in target.split(|c| c == '/' || (cfg!(windows) && c == '\\')) {
            match part {
                "" | "." => {}
                ".." => {
                    path.pop();
                }
                // `C:` remplacerait tout le chemin.
                part if cfg!(windows) && part.contains(':') => return None,
                part => path.push(part),
            }
        }
        Some(path)
    }

    /// Ce que désigne un lien ; `None` s'il ne s'ouvre pas (`javascript:`, `file:`…).
    pub fn link(&self, url: &str) -> Option<Link> {
        let url = url.trim();
        if let Some(anchor) = url.strip_prefix('#') {
            return Some(Link::Anchor(decode(anchor)));
        }
        if url.starts_with("//") {
            return Some(Link::Web(format!("https:{url}")));
        }
        if let Some(scheme) = scheme(url) {
            // Chemin absolu de Windows dans le projet.
            if cfg!(windows) && scheme.len() == 1 {
                let path = self.path(url)?;
                return Some(Link::File(path, line_of(url)));
            }
            let web = ["http", "https", "mailto"];
            let web = web.iter().any(|known| scheme.eq_ignore_ascii_case(known));
            return web.then(|| Link::Web(url.to_string()));
        }
        (!url.is_empty())
            .then(|| self.path(url))
            .flatten()
            .map(|path| Link::File(path, line_of(url)))
    }

    /// Image désignée par une adresse ; `None` pour celles du web.
    pub fn image(&self, url: &str) -> Option<Picture> {
        match scheme(url) {
            Some(scheme) if scheme.eq_ignore_ascii_case("data") => Some(Picture::Data(url.into())),
            Some(scheme) if !(cfg!(windows) && scheme.len() == 1) => None,
            _ if url.starts_with("//") => None,
            _ => self.path(url).map(Picture::File),
        }
    }
}

/// Ligne d'une ancre `#L12` ou `#L12-L20`.
fn line_of(url: &str) -> Option<u32> {
    let anchor = url.split_once("#L")?.1;
    let digits = anchor.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|line| *line > 0)
}

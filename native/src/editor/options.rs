//! Options de ligne de commande du volet : `--open <chemin>` et `--bench-editor`.

use std::path::PathBuf;

const OPEN: &str = "--open";
const OPEN_EQUALS: &str = "--open=";
const BENCH: &str = "--bench-editor";

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub open: Option<PathBuf>,
    pub bench: bool,
}

impl Options {
    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg == BENCH {
                options.bench = true;
            } else if arg == OPEN {
                options.open = args.next().map(PathBuf::from);
            } else if let Some(path) = arg.strip_prefix(OPEN_EQUALS) {
                options.open = Some(path.into());
            }
        }
        options
    }

    fn owns(&self, arg: &str) -> bool {
        arg == BENCH
            || arg == OPEN
            || arg.starts_with(OPEN_EQUALS)
            || self
                .open
                .as_ref()
                .is_some_and(|path| path.as_os_str() == arg)
    }
}

/// Vrai si l'argument appartient au volet Éditeur : `main` ne doit pas le refuser.
pub fn owns_arg(arg: &str) -> bool {
    Options::from_env().owns(arg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Options {
        Options::parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn reconnait_ses_options_et_la_valeur_de_open() {
        let options = parse(&["--open", "src/main.rs", "--bench-editor"]);
        assert_eq!(options.open, Some("src/main.rs".into()));
        assert!(options.bench);
        assert!(options.owns("src/main.rs"));
        assert!(!options.owns("--inconnue"));
        assert_eq!(parse(&["--open=a.json"]).open, Some("a.json".into()));
    }
}

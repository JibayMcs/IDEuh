//! Langages indexés : grammaire tree-sitter et requête « tags » (définitions) de chacun.
//! Les requêtes viennent des grammaires, complétées ou remplacées par celles de `queries/`.
//! Dans une requête, le premier motif qui nomme un nœud l'emporte : les compléments placés
//! avant précisent (méthode plutôt que fonction), ceux placés après ne font que combler.

use std::sync::OnceLock;

use tree_sitter_tags::TagsConfiguration;

pub struct Lang {
    /// Identifiant (celui de Monaco quand il existe).
    pub id: &'static str,
    pub extensions: &'static [&'static str],
    grammar: fn() -> tree_sitter::Language,
    query: fn() -> String,
    config: OnceLock<Option<TagsConfiguration>>,
}

impl Lang {
    /// Configuration compilée à la première utilisation (quelques dizaines de ms).
    pub fn config(&self) -> Option<&TagsConfiguration> {
        self.config
            .get_or_init(|| match TagsConfiguration::new((self.grammar)(), &(self.query)(), "") {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("[index] requête {} invalide : {e:?}", self.id);
                    None
                }
            })
            .as_ref()
    }
}

macro_rules! lang {
    ($id:literal, [$($ext:literal),*], $grammar:expr, $query:expr) => {
        Lang {
            id: $id,
            extensions: &[$($ext),*],
            grammar: || $grammar.into(),
            query: || $query,
            config: OnceLock::new(),
        }
    };
}

const JS_EXTRA: &str = include_str!("queries/javascript.scm");

pub static LANGS: [Lang; 14] = [
    lang!(
        "rust",
        ["rs"],
        tree_sitter_rust::LANGUAGE,
        include_str!("queries/rust.scm").into()
    ),
    lang!(
        "typescript",
        ["ts", "mts", "cts"],
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        ts_query()
    ),
    lang!(
        "typescriptreact",
        ["tsx"],
        tree_sitter_typescript::LANGUAGE_TSX,
        ts_query()
    ),
    lang!(
        "javascript",
        ["js", "mjs", "cjs", "jsx"],
        tree_sitter_javascript::LANGUAGE,
        format!("{}\n{JS_EXTRA}", tree_sitter_javascript::TAGS_QUERY)
    ),
    lang!(
        "python",
        ["py", "pyi"],
        tree_sitter_python::LANGUAGE,
        tree_sitter_python::TAGS_QUERY.into()
    ),
    lang!(
        "go",
        ["go"],
        tree_sitter_go::LANGUAGE,
        tree_sitter_go::TAGS_QUERY.into()
    ),
    lang!(
        "java",
        ["java"],
        tree_sitter_java::LANGUAGE,
        format!("{}\n{}", include_str!("queries/java.scm"), tree_sitter_java::TAGS_QUERY)
    ),
    lang!(
        "csharp",
        ["cs"],
        tree_sitter_c_sharp::LANGUAGE,
        include_str!("queries/csharp.scm").into()
    ),
    lang!(
        "php",
        ["php"],
        tree_sitter_php::LANGUAGE_PHP,
        format!("{}\n{}", include_str!("queries/php.scm"), tree_sitter_php::TAGS_QUERY)
    ),
    lang!(
        "c",
        ["c", "h"],
        tree_sitter_c::LANGUAGE,
        tree_sitter_c::TAGS_QUERY.into()
    ),
    lang!(
        "cpp",
        ["cpp", "cc", "cxx", "hpp", "hh", "hxx"],
        tree_sitter_cpp::LANGUAGE,
        tree_sitter_cpp::TAGS_QUERY.into()
    ),
    lang!(
        "ruby",
        ["rb"],
        tree_sitter_ruby::LANGUAGE,
        tree_sitter_ruby::TAGS_QUERY.into()
    ),
    lang!(
        "gdscript",
        ["gd"],
        tree_sitter_gdscript::LANGUAGE,
        include_str!("queries/gdscript.scm").into()
    ),
    lang!(
        "kotlin",
        ["kt", "kts"],
        tree_sitter_kotlin_ng::LANGUAGE,
        include_str!("queries/kotlin.scm").into()
    ),
];

fn ts_query() -> String {
    format!(
        "{}\n{}\n{}\n{JS_EXTRA}",
        include_str!("queries/typescript.scm"),
        tree_sitter_javascript::TAGS_QUERY,
        tree_sitter_typescript::TAGS_QUERY
    )
}

/// Langage d'un fichier, d'après son extension.
pub fn for_path(path: &std::path::Path) -> Option<&'static Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    LANGS.iter().find(|l| l.extensions.contains(&ext.as_str()))
}

#[cfg(test)]
pub fn by_id(id: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.id == id)
}

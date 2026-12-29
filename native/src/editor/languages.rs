//! Langage de chaque fichier, et grammaires que gpui-component n'apporte pas.
//!
//! Go, Kotlin et Python existent dans gpui-component, mais dans d'autres versions que celles du
//! cœur, aux mêmes symboles C : ce sont celles du cœur qui servent ici. GDScript vient aussi du
//! cœur. JavaScript est la même version dans les deux : une seule grammaire dans le binaire.
//! `gdscript.scm` et `kotlin.scm` sont écrits pour IDEuh, leurs crates n'ayant pas de requête de
//! coloration.

use std::path::Path;
use std::sync::Once;

use gpui::App;
use gpui_component::highlighter::{GrammarConfig, LanguageRegistry};
use gpui_component::input::language_config::LanguageConfig;
use gpui_component::input::{IndentationRules, set_language_config};
use ideuh_core::lsp_client::document::editor_language;
use regex::Regex;

use super::lines::{DOTENV, INI};

const PLAIN: &str = "plaintext";

/// Déclare les grammaires et les règles d'indentation. Sans effet la seconde fois.
pub fn init(cx: &mut App) {
    static GRAMMARS: Once = Once::new();
    GRAMMARS.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for grammar in grammars() {
            registry.register(&grammar.name, &grammar);
        }
    });
    // Un bloc GDScript s'ouvre par deux-points, comme en Python.
    if let (Ok(increase), Ok(decrease)) =
        (Regex::new(r"[\{\(\[:]\s*$"), Regex::new(r"^\s*[\}\)\]]"))
    {
        let rules = IndentationRules::new(increase, decrease);
        set_language_config(
            "gdscript",
            LanguageConfig::default().indentation_rules(rules),
            cx,
        );
    }
}

fn grammars() -> [GrammarConfig; 5] {
    let plain = |name: &'static str, language, highlights| {
        GrammarConfig::new(name, language, Vec::new(), highlights, "", "")
    };
    let javascript = [
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
    ]
    .join("\n");
    [
        plain(
            "go",
            tree_sitter_go::LANGUAGE.into(),
            tree_sitter_go::HIGHLIGHTS_QUERY,
        ),
        plain(
            "python",
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY,
        ),
        plain(
            "kotlin",
            tree_sitter_kotlin_ng::LANGUAGE.into(),
            include_str!("kotlin.scm"),
        ),
        plain(
            "gdscript",
            tree_sitter_gdscript::LANGUAGE.into(),
            include_str!("gdscript.scm"),
        ),
        GrammarConfig::new(
            "javascript",
            tree_sitter_javascript::LANGUAGE.into(),
            vec!["jsdoc".into()],
            &javascript,
            tree_sitter_javascript::INJECTIONS_QUERY,
            tree_sitter_javascript::LOCALS_QUERY,
        ),
    ]
}

/// Extensions de langages connus : `.env.ts` ou `.env.json` sont des fichiers de ces langages, pas
/// des fichiers d'environnement (`src/lib/languages/dotenv.ts`).
const CODE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "jsonc", "yaml", "yml", "toml", "xml", "ini",
    "md", "txt", "html", "css", "scss", "py", "rb", "php", "rs", "go", "java", "kt", "cs", "sh",
    "ps1", "sql", "vue", "svelte",
];

/// Langage d'un fichier, d'après son nom. Sans grammaire, le texte n'est pas colorié.
pub fn of(path: &Path) -> &'static str {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match name.as_str() {
        ".env" => return DOTENV,
        "makefile" | "gnumakefile" => return "make",
        "cmakelists.txt" => return "cmake",
        "gemfile" | "rakefile" | "podfile" => return "ruby",
        "cargo.lock" | "poetry.lock" => return "toml",
        "composer.lock" => return "json",
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".envrc" => return "bash",
        ".editorconfig" | ".gitconfig" | ".gitmodules" | ".npmrc" => return INI,
        _ => {}
    }
    if name.starts_with(".env.") && !CODE_EXTENSIONS.contains(&extension) {
        return DOTENV;
    }
    if name.ends_with(".html.erb") {
        return "erb";
    }
    // Une grammaire à part, là où les serveurs de langage n'en font qu'un.
    if extension == "tsx" {
        return "tsx";
    }
    if let Some(language) = editor_language(path) {
        return language;
    }
    match extension {
        "env" => DOTENV,
        "astro" => "astro",
        "sh" | "bash" | "zsh" => "bash",
        "c" | "h" => "c",
        "cmake" => "cmake",
        "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "inl" => "cpp",
        "css" | "scss" | "less" => "css",
        "diff" | "patch" => "diff",
        "ejs" => "ejs",
        "ex" | "exs" => "elixir",
        "erb" => "erb",
        "gd" => "gdscript",
        "go" => "go",
        "graphql" | "gql" => "graphql",
        // Pas de grammaire XML ni Vue : leurs balises sont celles du HTML.
        "html" | "htm" | "xml" | "xsd" | "xsl" | "svg" | "vue" | "csproj" | "props" | "targets"
        | "xaml" | "plist" => "html",
        "ini" | "cfg" | "conf" | "properties" | "desktop" | "service" | "tscn" | "tres"
        | "godot" | "import" => INI,
        "json" | "jsonc" | "json5" | "webmanifest" | "ipynb" => "json",
        "lua" => "lua",
        "mk" | "mak" => "make",
        "md" | "markdown" | "mdx" => "markdown",
        "proto" => "proto",
        "py" | "pyi" | "pyw" => "python",
        "rb" | "rake" | "gemspec" => "ruby",
        "scala" | "sc" | "sbt" => "scala",
        "sql" => "sql",
        "svelte" => "svelte",
        "swift" => "swift",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "zig" => "zig",
        _ => PLAIN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_follow_the_file_name() {
        let of = |name: &str| super::of(Path::new(name));
        assert_eq!(of("/p/src/main.rs"), "rust");
        assert_eq!(of("/p/MAKEFILE"), "make");
        assert_eq!(of("/p/joueur.gd"), "gdscript");
        assert_eq!(of("/p/scene.tscn"), INI);
        assert_eq!(of("/p/LICENSE"), PLAIN);
        for name in [".env", ".env.local", ".env.example", "prod.env"] {
            assert_eq!(of(name), DOTENV, "{name}");
        }
        assert_eq!(of(".env.d.ts"), "typescript");
        assert_eq!(of("/p/Page.TSX"), "tsx");
        assert_eq!(of("/p/index.phtml"), "php");
        assert_eq!(of(".env.json"), "json");
    }

    /// Chaque requête vaut pour la version de sa grammaire, et colorie quelque chose.
    #[test]
    fn our_grammars_and_their_queries_agree() {
        let samples = [
            ("go", "package a\nfunc f() {}\n"),
            ("python", "def f():\n    return 1\n"),
            (
                "kotlin",
                "class A {\n    fun f(x: Int): String = \"a $x\"\n}\n",
            ),
            (
                "gdscript",
                "class_name A\nextends Node\nfunc f(x: int) -> void:\n\tprint(\"a\", $B)\n",
            ),
            ("javascript", "const a = <b>{1}</b>;\n"),
        ];
        for (grammar, (name, source)) in grammars().into_iter().zip(samples) {
            assert_eq!(grammar.name, name);
            let language = grammar.language.clone().unwrap();
            let query = tree_sitter::Query::new(&language, &grammar.highlights)
                .unwrap_or_else(|e| panic!("{name} : {e}"));
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(&language).unwrap();
            let tree = parser.parse(source, None).unwrap();
            assert!(!tree.root_node().has_error(), "{name}");
            let mut cursor = tree_sitter::QueryCursor::new();
            let mut found = cursor.matches(&query, tree.root_node(), source.as_bytes());
            let mut count = 0;
            while tree_sitter::StreamingIterator::next(&mut found).is_some() {
                count += 1;
            }
            assert!(count > 2, "{name}");
        }
    }

    /// Un petit fichier JavaScript et un petit fichier TypeScript s'analysent sans erreur, et leur
    /// requête de coloration trouve des captures. Le symbole C de la grammaire JavaScript est unique
    /// dans le binaire (une seule version de la crate), sans quoi ce test ne lierait pas.
    #[test]
    fn javascript_and_typescript_files_are_colored() {
        fn captures(language: &tree_sitter::Language, query: &str, source: &str) -> usize {
            let query = tree_sitter::Query::new(language, query).unwrap();
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(language).unwrap();
            let tree = parser.parse(source, None).unwrap();
            assert!(!tree.root_node().has_error(), "{source}");
            let mut cursor = tree_sitter::QueryCursor::new();
            let mut found = cursor.matches(&query, tree.root_node(), source.as_bytes());
            let mut count = 0;
            while tree_sitter::StreamingIterator::next(&mut found).is_some() {
                count += 1;
            }
            count
        }
        let javascript = grammars().into_iter().nth(4).unwrap();
        let language = javascript.language.clone().unwrap();
        let source = "import { f } from './f.js';\nconst a = f(1, `x${2}`);\n\
                      class B { m() { return a > 1; } }\n";
        assert!(captures(&language, &javascript.highlights, source) > 5);

        let typescript: tree_sitter::Language = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
        let source = "interface A { x: number }\nconst b: A = { x: 1 };\n\
                      export function f(a: string): A { return b; }\n";
        assert!(
            captures(
                &typescript,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
                source
            ) > 5
        );
    }

    /// Tout langage rendu par [`of`] a une grammaire (ou une coloration par ligne) dans ce binaire.
    #[gpui::test]
    fn every_language_is_available(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            init(cx);
        });
        let extensions = "astro sh c cmake cpp cs css diff ejs ex erb gd go graphql html java js \
                          json kt lua mk md php proto py rb rs scala sql svelte swift toml tsx ts \
                          yaml zig";
        for extension in extensions.split_whitespace() {
            let language = of(Path::new(&format!("a.{extension}")));
            assert_ne!(language, PLAIN, "{extension}");
            assert!(
                LanguageRegistry::singleton().language(language).is_some(),
                "{language}"
            );
        }
    }
}

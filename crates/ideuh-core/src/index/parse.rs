//! Extraction des définitions d'un fichier (requêtes « tags » de tree-sitter), avec leur
//! conteneur (classe, module, bloc impl…) déduit de l'imbrication.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tree_sitter_tags::TagsContext;

use super::languages::Lang;

/// Au-delà, un fichier est sans doute généré (liaisons, tables) : on n'en garde que le début.
const MAX_SYMBOLS_PER_FILE: usize = 5000;

/// Genre de définition (suffixe des captures `@definition.<genre>` des requêtes).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Class,
    Struct,
    Enum,
    EnumMember,
    Interface,
    Function,
    Method,
    Constructor,
    Module,
    Macro,
    Type,
    Constant,
    Variable,
    Field,
    Property,
    Event,
    /// Bloc `impl` de Rust : conteneur des méthodes, pas un symbole.
    #[serde(rename = "_impl")]
    Impl,
}

impl Kind {
    fn parse(name: &str) -> Option<Kind> {
        Some(match name {
            "class" => Kind::Class,
            "struct" => Kind::Struct,
            "enum" => Kind::Enum,
            "enummember" => Kind::EnumMember,
            "interface" => Kind::Interface,
            "function" => Kind::Function,
            "method" => Kind::Method,
            "constructor" => Kind::Constructor,
            "module" => Kind::Module,
            "macro" => Kind::Macro,
            "type" => Kind::Type,
            "constant" => Kind::Constant,
            "variable" => Kind::Variable,
            "field" => Kind::Field,
            "property" => Kind::Property,
            "event" => Kind::Event,
            "_impl" => Kind::Impl,
            _ => return None,
        })
    }

    /// Contient d'autres définitions.
    fn is_container(self) -> bool {
        matches!(
            self,
            Kind::Class | Kind::Struct | Kind::Enum | Kind::Interface | Kind::Module | Kind::Impl
        )
    }

    /// Désigne un type (classé avant les membres à score égal).
    pub fn is_type(self) -> bool {
        matches!(
            self,
            Kind::Class | Kind::Struct | Kind::Enum | Kind::Interface | Kind::Type
        )
    }
}

/// Compact : les gros projets en comptent des centaines de milliers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Symbol {
    pub name: Box<str>,
    pub kind: Kind,
    /// Définition englobante la plus proche (classe, module, type d'un bloc impl),
    /// partagée par les symboles qu'elle contient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<Arc<str>>,
    /// Ligne (à partir de 1) et colonnes du nom (UTF-16, à partir de 1, comme Monaco).
    pub line: u32,
    pub col: u32,
    pub end_col: u32,
}

/// Définitions du texte, dans l'ordre du fichier.
pub fn symbols(lang: &Lang, source: &[u8], ctx: &mut TagsContext) -> Vec<Symbol> {
    let Some(config) = lang.config() else {
        return vec![];
    };
    let Ok((tags, _)) = ctx.generate_tags(config, source, None) else {
        return vec![];
    };
    let mut defs: Vec<(std::ops::Range<usize>, Symbol)> = tags
        .filter_map(Result::ok)
        .filter(|t| t.is_definition)
        .take(MAX_SYMBOLS_PER_FILE)
        .filter_map(|t| {
            let name = std::str::from_utf8(&source[t.name_range.clone()]).ok()?.trim();
            if name.is_empty() {
                return None;
            }
            Some((
                t.range.clone(),
                Symbol {
                    name: name.into(),
                    kind: Kind::parse(config.syntax_type_name(t.syntax_type_id))?,
                    container: None,
                    line: t.span.start.row as u32 + 1,
                    col: t.utf16_column_range.start as u32 + 1,
                    end_col: t.utf16_column_range.end as u32 + 1,
                },
            ))
        })
        .collect();
    // Englobants d'abord à position égale.
    defs.sort_by(|a, b| a.0.start.cmp(&b.0.start).then(b.0.end.cmp(&a.0.end)));
    let mut open: Vec<(usize, Arc<str>)> = Vec::new();
    let mut out = Vec::with_capacity(defs.len());
    for (range, mut symbol) in defs {
        while open.last().is_some_and(|(end, _)| *end <= range.start) {
            open.pop();
        }
        symbol.container = open.last().map(|(_, name)| name.clone());
        if symbol.kind.is_container() {
            open.push((range.end, Arc::from(&*symbol.name)));
        }
        if symbol.kind != Kind::Impl {
            out.push(symbol);
        }
    }
    out.sort_by_key(|s| (s.line, s.col));
    out.shrink_to_fit();
    out
}

#[cfg(test)]
mod tests {
    use super::super::languages::by_id;
    use super::*;

    fn defs(lang: &str, src: &str) -> Vec<String> {
        let mut ctx = TagsContext::new();
        symbols(by_id(lang).unwrap(), src.as_bytes(), &mut ctx)
            .into_iter()
            .map(|s| {
                let kind = serde_json::to_value(s.kind).unwrap();
                let kind = kind.as_str().unwrap();
                match s.container {
                    Some(c) => format!("{kind} {c}.{}@{}:{}", s.name, s.line, s.col),
                    None => format!("{kind} {}@{}:{}", s.name, s.line, s.col),
                }
            })
            .collect()
    }

    #[test]
    fn every_query_compiles() {
        for lang in &super::super::languages::LANGS {
            assert!(lang.config().is_some(), "requête {} invalide", lang.id);
        }
    }

    #[test]
    fn rust_definitions() {
        let src = "struct Foo { a: i32 }\nimpl Foo {\n    fn bar(&self) {}\n}\nenum E { A }\nconst C: i32 = 1;\nmod m {\n    fn f() {}\n}\ntrait T { fn t(); }\n";
        assert_eq!(
            defs("rust", src),
            [
                "struct Foo@1:8",
                "field Foo.a@1:14",
                "method Foo.bar@3:8",
                "enum E@5:6",
                "enummember E.A@5:10",
                "constant C@6:7",
                "module m@7:5",
                "function m.f@8:8",
                "interface T@10:7",
                "method T.t@10:14",
            ]
        );
    }

    #[test]
    fn csharp_definitions() {
        let src = "namespace N;\npublic partial class Main : Node {\n    private int _a, _b;\n    public override void _Ready() { Foo(); }\n    public int P { get; set; }\n    public Main() {}\n}\nenum E { A }\n";
        assert_eq!(
            defs("csharp", src),
            [
                "module N@1:11",
                "class Main@2:22",
                "field Main._a@3:17",
                "field Main._b@3:21",
                "method Main._Ready@4:26",
                "property Main.P@5:16",
                "constructor Main.Main@6:12",
                "enum E@8:6",
                "enummember E.A@8:10",
            ]
        );
    }

    #[test]
    fn typescript_and_others() {
        let ts = "export interface I { x: number }\ntype A = string;\nexport class C {\n  n = 1;\n  m() { f(); }\n}\nexport function f() {}\nexport const g = () => 1;\nexport const api = { a: 1 };\nenum E { A }\n";
        assert_eq!(
            defs("typescript", ts),
            [
                "interface I@1:18",
                "type A@2:6",
                "class C@3:14",
                "property C.n@4:3",
                "method C.m@5:3",
                "function f@7:17",
                "function g@8:14",
                "variable api@9:14",
                "enum E@10:6",
            ]
        );
        assert_eq!(
            defs(
                "gdscript",
                "class_name Joueur\nconst MAX = 3\nvar vie = 3\nsignal mort\nfunc _ready():\n\tvar locale = 1\n"
            ),
            [
                "class Joueur@1:12",
                "constant MAX@2:7",
                "variable vie@3:5",
                "event mort@4:8",
                "function _ready@5:6",
            ]
        );
        assert_eq!(
            defs("kotlin", "class C {\n    fun m() {}\n    val p = 1\n}\nfun f() {}\n"),
            ["class C@1:7", "method C.m@2:9", "property C.p@3:9", "function f@5:5"]
        );
        assert_eq!(
            defs(
                "php",
                "<?php\nclass C {\n    public function m() {}\n}\nfunction f() {}\n"
            ),
            ["class C@2:7", "method C.m@3:21", "function f@5:10"]
        );
        assert_eq!(
            defs("python", "X = 1\nclass C:\n    def m(self):\n        pass\n"),
            ["constant X@1:1", "class C@2:7", "function C.m@3:9"]
        );
    }

    #[test]
    fn utf16_columns() {
        // « é » : 2 octets, 1 unité UTF-16.
        assert_eq!(defs("rust", "/* é */ fn f() {}\n"), ["function f@1:12"]);
    }
}

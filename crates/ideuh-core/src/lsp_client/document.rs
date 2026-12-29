//! Documents ouverts dans l'éditeur. Le registre est partagé par le gestionnaire et ses clients :
//! il survit aux serveurs, qui y retrouvent les documents de leur langage à chaque démarrage.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::position::{Encoding, Text, TextEdit};

/// Document ouvert.
#[derive(Debug, Clone)]
pub struct Document {
    /// Langage de l'éditeur (`rust`, `typescript`…).
    pub language: String,
    /// Augmente à chaque modification.
    pub version: i32,
    /// Instantané partagé : une requête garde celui sur lequel elle a été posée.
    pub text: Arc<Text>,
}

impl Document {
    pub fn new(language: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            language: language.into(),
            version: 1,
            text: Arc::new(Text::new(text)),
        }
    }

    /// Applique des modifications, chacune exprimée sur le texte laissé par la précédente, et rend
    /// leur forme LSP (`contentChanges` incrémentaux).
    pub(crate) fn apply(&mut self, changes: &[TextEdit], encoding: Encoding) -> Vec<Value> {
        self.version += 1;
        changes
            .iter()
            .map(|change| {
                let range = self.text.range_to_wire(change.range, encoding);
                Arc::make_mut(&mut self.text).replace(change.range, &change.new_text);
                json!({ "range": range.json(), "text": change.new_text })
            })
            .collect()
    }

    pub(crate) fn set_text(&mut self, text: impl Into<String>) {
        self.version += 1;
        self.text = Arc::new(Text::new(text));
    }
}

/// Registre des documents ouverts, par chemin.
pub type Documents = Arc<Mutex<BTreeMap<PathBuf, Document>>>;

/// Langage de l'éditeur d'un fichier, d'après son extension, parmi ceux qu'un serveur sert.
pub fn editor_language(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "php" | "phtml" => "php",
        "cs" | "csx" => "csharp",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        _ => return None,
    })
}

/// Identifiant de langage LSP d'un document : celui du serveur, sauf pour TypeScript et
/// JavaScript, où il dit au serveur si le fichier contient du JSX (sinon `.tsx` est en erreur).
pub fn document_language_id<'a>(server_language: &'a str, path: &Path) -> &'a str {
    if server_language != "typescript" {
        return server_language;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    match ext.to_ascii_lowercase().as_str() {
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        _ => "typescript",
    }
}

#[cfg(test)]
mod tests {
    use super::super::position::{Position, Range};
    use super::*;

    #[test]
    fn changes_are_relative_to_the_previous_one() {
        let mut doc = Document::new("rust", "é🦀x");
        let before = doc.text.clone();
        let at = |a, b, t: &str| TextEdit {
            range: Range::new(Position::new(0, a), Position::new(0, b)),
            new_text: t.into(),
        };
        let wire = doc.apply(&[at(6, 7, "🦀y"), at(10, 11, "z")], Encoding::Utf16);
        assert_eq!(doc.text.as_str(), "é🦀🦀z");
        assert_eq!(before.as_str(), "é🦀x", "l'instantané ne bouge pas");
        assert_eq!(doc.version, 2);
        assert_eq!(wire[0]["range"]["start"]["character"], 3);
        assert_eq!(wire[0]["range"]["end"]["character"], 4);
        assert_eq!(wire[1]["range"]["start"]["character"], 5);
    }

    #[test]
    fn languages_follow_the_extension() {
        assert_eq!(editor_language(Path::new("/x/a.TSX")), Some("typescript"));
        assert_eq!(editor_language(Path::new("/x/Makefile")), None);
        assert_eq!(
            document_language_id("typescript", Path::new("a.tsx")),
            "typescriptreact"
        );
        assert_eq!(document_language_id("typescript", Path::new("a.cjs")), "javascript");
        assert_eq!(document_language_id("rust", Path::new("a.rs")), "rust");
    }
}

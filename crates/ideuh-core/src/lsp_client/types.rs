//! Ce que le client rend à l'éditeur : positions en octets, chemins au lieu d'URI, énumérations au
//! lieu de numéros. Et la lecture des réponses du protocole, tolérante : un élément mal formé est
//! ignoré sans perdre les autres.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::position::{Encoding, Position, Range, Text, TextEdit, WireRange};
use super::uri::uri_to_path;

/// Énumération numérotée à partir de 1 dans le protocole.
macro_rules! wire_enum {
    ($(#[$doc:meta])* $name:ident, $default:ident, [$($variant:ident),* $(,)?]) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($variant),* }

        impl $name {
            /// Valeur LSP ; inconnue ou absente, la valeur par défaut.
            pub fn from_lsp(n: Option<u64>) -> Self {
                const ALL: &[$name] = &[$($name::$variant),*];
                n.and_then(|n| ALL.get((n as usize).checked_sub(1)?).copied()).unwrap_or($name::$default)
            }
        }
    };
}

wire_enum!(
    CompletionKind,
    Text,
    [
        Text,
        Method,
        Function,
        Constructor,
        Field,
        Variable,
        Class,
        Interface,
        Module,
        Property,
        Unit,
        Value,
        Enum,
        Keyword,
        Snippet,
        Color,
        File,
        Reference,
        Folder,
        EnumMember,
        Constant,
        Struct,
        Event,
        Operator,
        TypeParameter,
    ]
);

wire_enum!(
    SymbolKind,
    Variable,
    [
        File,
        Module,
        Namespace,
        Package,
        Class,
        Method,
        Property,
        Field,
        Constructor,
        Enum,
        Interface,
        Function,
        Variable,
        Constant,
        String,
        Number,
        Boolean,
        Array,
        Object,
        Key,
        Null,
        EnumMember,
        Struct,
        Event,
        Operator,
        TypeParameter,
    ]
);

wire_enum!(Severity, Hint, [Error, Warning, Info, Hint]);

wire_enum!(HighlightKind, Text, [Text, Read, Write]);

/// Texte à afficher (survol, documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Markup {
    Plain(String),
    Markdown(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub range: Range,
    pub severity: Severity,
    pub code: Option<String>,
    /// Page qui explique le code.
    pub code_link: Option<String>,
    pub source: Option<String>,
    pub message: String,
    /// Code inutile (à estomper).
    pub unnecessary: bool,
    pub deprecated: bool,
    /// Tel que reçu : le serveur l'attend pour proposer ses correctifs.
    pub(crate) raw: Value,
}

impl Diagnostic {
    /// Le diagnostic touche-t-il ces lignes (numérotées comme dans le protocole) ?
    pub(crate) fn touches_lines(&self, range: WireRange) -> bool {
        WireRange::parse(&self.raw["range"])
            .is_some_and(|r| r.end.line >= range.start.line && r.start.line <= range.end.line)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub range: Range,
    /// Ce qui est souligné à l'endroit du clic, si le serveur le dit.
    pub origin: Option<Range>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub title: String,
    pub command: String,
    pub arguments: Vec<Value>,
}

/// Une étape d'une édition du projet, à appliquer dans l'ordre.
#[derive(Debug, Clone, PartialEq)]
pub enum FileEdit {
    Edit {
        path: PathBuf,
        /// Version du document sur laquelle le serveur a calculé ses éditions.
        version: Option<i32>,
        edits: Vec<TextEdit>,
    },
    Create {
        path: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Delete {
        path: PathBuf,
        recursive: bool,
        ignore_if_missing: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkspaceEdit {
    pub steps: Vec<FileEdit>,
}

impl WorkspaceEdit {
    /// Touche-t-elle un autre fichier que `path`, ou l'arborescence ? Elle mérite alors un aperçu.
    pub fn reaches_beyond(&self, path: &Path) -> bool {
        self.steps
            .iter()
            .any(|step| !matches!(step, FileEdit::Edit { path: edited, .. } if edited == path))
    }
}

/// Réponse d'origine, renvoyée au serveur pour la compléter, et le texte auquel elle se rapporte.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    pub raw: Value,
    pub path: PathBuf,
    pub text: Arc<Text>,
}

#[derive(Debug, Clone)]
pub struct CompletionItem {
    pub label: String,
    /// Suite du libellé (signature) et précision (module d'origine).
    pub label_detail: Option<String>,
    pub label_description: Option<String>,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub documentation: Option<Markup>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    pub preselect: bool,
    pub deprecated: bool,
    pub new_text: String,
    /// `new_text` est un modèle (`$1`, `${2:nom}`…).
    pub snippet: bool,
    /// Plage remplacée si l'on insère, ou si l'on remplace le mot entier.
    pub insert: Range,
    pub replace: Range,
    pub commit_characters: Vec<String>,
    /// Autres éditions du document (imports).
    pub additional_edits: Vec<TextEdit>,
    pub command: Option<Command>,
    pub(crate) origin: Origin,
}

#[derive(Debug, Clone, Default)]
pub struct CompletionList {
    pub items: Vec<CompletionItem>,
    /// À redemander à la frappe suivante.
    pub incomplete: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hover {
    pub contents: Vec<Markup>,
    pub range: Option<Range>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    pub active: usize,
    pub active_parameter: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Signature {
    pub label: String,
    pub documentation: Option<Markup>,
    pub parameters: Vec<Parameter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    /// Octets du paramètre dans le libellé de la signature.
    pub label: Option<std::ops::Range<usize>>,
    pub documentation: Option<Markup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Highlight {
    pub range: Range,
    pub kind: HighlightKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub container: Option<String>,
    pub deprecated: bool,
    pub range: Range,
    /// Nom du symbole dans `range`.
    pub selection: Range,
    pub children: Vec<DocumentSymbol>,
}

/// Symbole trouvé dans le projet (Ctrl+T).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub container: Option<String>,
    pub path: PathBuf,
    /// Absente si le serveur ne la donne pas (LSP 3.17) : ouvrir le fichier en haut.
    pub range: Option<Range>,
}

#[derive(Debug, Clone)]
pub struct CodeAction {
    pub title: String,
    pub kind: Option<String>,
    pub preferred: bool,
    /// Pourquoi l'action n'est pas possible ici.
    pub disabled: Option<String>,
    /// Absente tant que l'action n'est pas complétée (`resolve_code_action`).
    pub edit: Option<WorkspaceEdit>,
    pub command: Option<Command>,
    /// `None` : simple commande, rien à compléter.
    pub(crate) origin: Option<Origin>,
}

#[derive(Debug, Clone)]
pub struct CodeLens {
    pub range: Range,
    /// Absente tant que la ligne n'est pas complétée (`resolve_code_lens`).
    pub command: Option<Command>,
    pub(crate) origin: Origin,
}

/// Ce qui sera renommé à une position.
#[derive(Debug, Clone, PartialEq)]
pub enum RenameTarget {
    /// Le serveur ne sait pas le dire : prendre le mot.
    Unknown,
    /// Rien n'y est renommable, avec la raison si le serveur la donne.
    Refused(Option<String>),
    At {
        range: Range,
        text: String,
    },
}

// ---------------------------------------------------------------------------
// Lecture des réponses
// ---------------------------------------------------------------------------

/// Présent et ni `null` ni `false`.
pub(crate) fn is_set(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false))
}

pub(crate) fn string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

pub(crate) fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(crate) fn strings(v: &Value) -> Vec<String> {
    list(v).iter().filter_map(string).collect()
}

fn has_tag(v: &Value, tag: u64) -> bool {
    list(&v["tags"]).iter().any(|t| t.as_u64() == Some(tag))
}

/// Chaîne, `MarkupContent` ou `MarkedString`.
pub(crate) fn markup(v: &Value) -> Option<Markup> {
    if let Some(text) = v.as_str() {
        return (!text.is_empty()).then(|| Markup::Markdown(text.into()));
    }
    let value = v["value"].as_str().filter(|t| !t.is_empty())?;
    Some(if let Some(language) = v["language"].as_str() {
        Markup::Markdown(format!("```{language}\n{value}\n```"))
    } else if v["kind"] == "plaintext" {
        Markup::Plain(value.into())
    } else {
        Markup::Markdown(value.into())
    })
}

pub(crate) fn command(v: &Value) -> Option<Command> {
    Some(Command {
        title: string(&v["title"]).unwrap_or_default(),
        command: string(&v["command"])?,
        arguments: list(&v["arguments"]).to_vec(),
    })
}

/// Fichiers dont il faut le texte pour lire une réponse : le chemin qu'elle cite, et celui du
/// fichier à lire (différent si l'édition commence par le renommer).
pub(crate) type Sources = Vec<(PathBuf, PathBuf)>;

pub(crate) fn sources_of_locations<'a>(locations: impl IntoIterator<Item = &'a Value>) -> Sources {
    locations
        .into_iter()
        .filter_map(|l| uri_to_path(l["targetUri"].as_str().or(l["uri"].as_str())?))
        .map(|p| (p.clone(), p))
        .collect()
}

pub(crate) fn sources_of_edit(edit: &Value) -> Sources {
    let mut sources = Sources::new();
    if let Some(steps) = edit["documentChanges"].as_array() {
        let mut renamed: HashMap<PathBuf, PathBuf> = HashMap::new();
        for step in steps {
            let path = |v: &Value| v.as_str().and_then(uri_to_path);
            if step["kind"] == "rename" {
                if let (Some(from), Some(to)) = (path(&step["oldUri"]), path(&step["newUri"])) {
                    let source = renamed.remove(&from).unwrap_or(from);
                    renamed.insert(to, source);
                }
            } else if let Some(p) = path(&step["textDocument"]["uri"]) {
                let source = renamed.get(&p).unwrap_or(&p).clone();
                sources.push((p, source));
            }
        }
    } else if let Some(changes) = edit["changes"].as_object() {
        sources.extend(changes.keys().filter_map(|u| uri_to_path(u)).map(|p| (p.clone(), p)));
    }
    sources
}

/// Textes des fichiers cités par une réponse, pour convertir ses colonnes.
pub(crate) struct Texts {
    pub encoding: Encoding,
    pub by_path: HashMap<PathBuf, Arc<Text>>,
}

impl Texts {
    /// Un seul document : la plupart des requêtes.
    pub fn single(encoding: Encoding, path: &Path, text: &Arc<Text>) -> Self {
        Self {
            encoding,
            by_path: HashMap::from([(path.to_path_buf(), text.clone())]),
        }
    }

    pub fn range(&self, path: &Path, v: &Value) -> Option<Range> {
        let wire = WireRange::parse(v)?;
        Some(match self.by_path.get(path) {
            Some(text) => text.range_from_wire(wire, self.encoding),
            // Fichier illisible : exact en UTF-8, et sur une ligne sans accent ni emoji.
            None => Range::new(
                Position::new(wire.start.line, wire.start.character),
                Position::new(wire.end.line, wire.end.character),
            ),
        })
    }

    pub fn edits(&self, path: &Path, v: &Value) -> Vec<TextEdit> {
        list(v)
            .iter()
            .filter_map(|e| {
                Some(TextEdit {
                    range: self.range(path, &e["range"])?,
                    new_text: string(&e["newText"])?,
                })
            })
            .collect()
    }

    /// `Location`, `Location[]` ou `LocationLink[]`. Les documents virtuels sont ignorés : l'éditeur
    /// ne saurait pas les ouvrir.
    pub fn locations(&self, v: &Value, origin: &Path) -> Vec<Location> {
        let one = std::slice::from_ref(v);
        let all = if v.is_object() { one } else { list(v) };
        all.iter()
            .filter_map(|l| {
                if let Some(uri) = l["targetUri"].as_str() {
                    let path = uri_to_path(uri)?;
                    let range = self
                        .range(&path, &l["targetSelectionRange"])
                        .or_else(|| self.range(&path, &l["targetRange"]))?;
                    let origin = self.range(origin, &l["originSelectionRange"]);
                    return Some(Location { path, range, origin });
                }
                let path = uri_to_path(l["uri"].as_str()?)?;
                let range = self.range(&path, &l["range"])?;
                Some(Location {
                    path,
                    range,
                    origin: None,
                })
            })
            .collect()
    }

    /// `documentChanges` s'il est là (il dit tout), sinon `changes`.
    pub fn workspace_edit(&self, v: &Value) -> WorkspaceEdit {
        let path = |v: &Value| v.as_str().and_then(uri_to_path);
        let steps = if let Some(steps) = v["documentChanges"].as_array() {
            steps
                .iter()
                .filter_map(|step| {
                    let option = |name: &str| step["options"][name].as_bool().unwrap_or(false);
                    Some(match step["kind"].as_str() {
                        Some("create") => FileEdit::Create {
                            path: path(&step["uri"])?,
                            overwrite: option("overwrite"),
                            ignore_if_exists: option("ignoreIfExists"),
                        },
                        Some("rename") => FileEdit::Rename {
                            from: path(&step["oldUri"])?,
                            to: path(&step["newUri"])?,
                            overwrite: option("overwrite"),
                            ignore_if_exists: option("ignoreIfExists"),
                        },
                        Some("delete") => FileEdit::Delete {
                            path: path(&step["uri"])?,
                            recursive: option("recursive"),
                            ignore_if_missing: option("ignoreIfNotExists"),
                        },
                        _ => {
                            let path = path(&step["textDocument"]["uri"])?;
                            FileEdit::Edit {
                                version: step["textDocument"]["version"].as_i64().map(|v| v as i32),
                                edits: self.edits(&path, &step["edits"]),
                                path,
                            }
                        }
                    })
                })
                .collect()
        } else {
            v["changes"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(uri, edits)| {
                    let path = uri_to_path(uri)?;
                    Some(FileEdit::Edit {
                        version: None,
                        edits: self.edits(&path, edits),
                        path,
                    })
                })
                .collect()
        };
        WorkspaceEdit { steps }
    }

    pub fn diagnostic(&self, path: &Path, v: &Value) -> Option<Diagnostic> {
        let code = match &v["code"] {
            Value::Object(o) => o.get("value").cloned().unwrap_or_default(),
            other => other.clone(),
        };
        let code = match code {
            Value::Null => None,
            Value::String(s) => Some(s),
            other => Some(other.to_string()),
        };
        Some(Diagnostic {
            range: self.range(path, &v["range"])?,
            severity: Severity::from_lsp(v["severity"].as_u64()),
            code,
            code_link: string(&v["codeDescription"]["href"]).or_else(|| string(&v["code"]["target"])),
            source: string(&v["source"]),
            message: string(&v["message"]).unwrap_or_default(),
            unnecessary: has_tag(v, 1),
            deprecated: has_tag(v, 2),
            raw: v.clone(),
        })
    }

    /// `DocumentSymbol` (en arbre) ou `SymbolInformation` (à plat).
    pub fn symbol(&self, path: &Path, v: &Value) -> Option<DocumentSymbol> {
        let range = self
            .range(path, &v["range"])
            .or_else(|| self.range(path, &v["location"]["range"]))?;
        Some(DocumentSymbol {
            name: string(&v["name"])?,
            detail: string(&v["detail"]),
            kind: SymbolKind::from_lsp(v["kind"].as_u64()),
            container: string(&v["containerName"]),
            deprecated: has_tag(v, 1) || v["deprecated"] == true,
            range,
            selection: self.range(path, &v["selectionRange"]).unwrap_or(range),
            children: list(&v["children"])
                .iter()
                .filter_map(|c| self.symbol(path, c))
                .collect(),
        })
    }
}

impl Origin {
    fn texts(&self, encoding: Encoding) -> Texts {
        Texts::single(encoding, &self.path, &self.text)
    }
}

impl CompletionItem {
    /// `defaults` : `itemDefaults` de la liste. `word` : début du mot tapé jusqu'au curseur, que
    /// l'élément remplace s'il ne dit rien.
    pub(crate) fn parse(origin: Origin, defaults: &Value, word: Range, encoding: Encoding) -> Option<Self> {
        let texts = origin.texts(encoding);
        let v = &origin.raw;
        let label = string(&v["label"])?;
        let plain = string(&v["insertText"]).unwrap_or_else(|| label.clone());
        // `TextEdit` ou `InsertReplaceEdit`, ou les mêmes plages par défaut de la liste.
        let ranges = |e: &Value| {
            let range = |v| texts.range(&origin.path, v);
            range(&e["range"])
                .or_else(|| range(e))
                .map(|r| (r, r))
                .or_else(|| Some((range(&e["insert"])?, range(&e["replace"])?)))
        };
        let (new_text, (insert, replace)) = if let Some(found) = ranges(&v["textEdit"]) {
            (string(&v["textEdit"]["newText"]).unwrap_or(plain), found)
        } else if let Some(found) = ranges(&defaults["editRange"]) {
            (string(&v["textEditText"]).unwrap_or(plain), found)
        } else {
            (plain, (word, word))
        };
        let or_default = |name: &str| if v[name].is_null() { &defaults[name] } else { &v[name] };
        Some(Self {
            label_detail: string(&v["labelDetails"]["detail"]),
            label_description: string(&v["labelDetails"]["description"]),
            kind: CompletionKind::from_lsp(v["kind"].as_u64()),
            detail: string(&v["detail"]),
            documentation: markup(&v["documentation"]),
            sort_text: string(&v["sortText"]),
            filter_text: string(&v["filterText"]),
            preselect: v["preselect"] == true,
            deprecated: has_tag(v, 1) || v["deprecated"] == true,
            snippet: or_default("insertTextFormat").as_u64() == Some(2),
            commit_characters: strings(or_default("commitCharacters")),
            additional_edits: texts.edits(&origin.path, &v["additionalTextEdits"]),
            command: command(&v["command"]),
            label,
            new_text,
            insert,
            replace,
            origin,
        })
    }

    /// Reprend ce que `completionItem/resolve` a ajouté.
    pub(crate) fn complete(&mut self, v: &Value, encoding: Encoding) {
        if let Some(detail) = string(&v["detail"]) {
            self.detail = Some(detail);
        }
        if let Some(documentation) = markup(&v["documentation"]) {
            self.documentation = Some(documentation);
        }
        if v["additionalTextEdits"].is_array() {
            let texts = self.origin.texts(encoding);
            self.additional_edits = texts.edits(&self.origin.path, &v["additionalTextEdits"]);
        }
    }
}

impl SignatureHelp {
    pub(crate) fn parse(v: &Value) -> Option<Self> {
        let raw = list(&v["signatures"]);
        if raw.is_empty() {
            return None;
        }
        let index = |v: &Value| v.as_u64().map(|n| n as usize);
        let active = index(&v["activeSignature"]).filter(|&i| i < raw.len()).unwrap_or(0);
        Some(Self {
            active,
            active_parameter: index(&raw[active]["activeParameter"])
                .or_else(|| index(&v["activeParameter"]))
                .unwrap_or(0),
            signatures: raw.iter().filter_map(Signature::parse).collect(),
        })
    }
}

impl Signature {
    fn parse(v: &Value) -> Option<Self> {
        let label = string(&v["label"])?;
        let mut after = 0;
        let parameters = list(&v["parameters"])
            .iter()
            .map(|p| {
                let found = match &p["label"] {
                    // Cherché après le précédent : `a` dans `(a, aa)` ne désigne que le premier.
                    Value::String(name) => label[after..]
                        .find(name.as_str())
                        .map(|at| after + at..after + at + name.len()),
                    // Toujours en UTF-16, quelle que soit l'unité négociée pour les positions.
                    Value::Array(offsets) => match offsets.as_slice() {
                        [a, b] => a.as_u64().zip(b.as_u64()).map(|(a, b)| {
                            let start = Encoding::Utf16.byte(&label, a as usize);
                            start..Encoding::Utf16.byte(&label, b as usize).max(start)
                        }),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(range) = &found {
                    after = range.end;
                }
                Parameter {
                    label: found,
                    documentation: markup(&p["documentation"]),
                }
            })
            .collect();
        Some(Self {
            documentation: markup(&v["documentation"]),
            label,
            parameters,
        })
    }
}

/// Ce que ce client sait faire, annoncé à l'initialisation.
pub(crate) fn client_capabilities() -> Value {
    let fixed = json!({ "dynamicRegistration": false });
    let link = json!({ "dynamicRegistration": false, "linkSupport": true });
    let docs = json!(["markdown", "plaintext"]);
    json!({
        "general": { "positionEncodings": ["utf-8", "utf-16"] },
        "window": {
            "workDoneProgress": true,
            "showMessage": { "messageActionItem": { "additionalPropertiesSupport": false } },
            "showDocument": { "support": true },
        },
        "workspace": {
            "applyEdit": true,
            "workspaceEdit": { "documentChanges": true, "resourceOperations": ["create", "rename", "delete"] },
            "fileOperations": { "willRename": true, "didRename": true },
            "configuration": true,
            "workspaceFolders": true,
            "didChangeConfiguration": fixed,
            "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": false },
            "executeCommand": fixed,
            "symbol": fixed,
            "diagnostics": { "refreshSupport": true },
            "codeLens": { "refreshSupport": true },
        },
        "textDocument": {
            "synchronization": {
                "dynamicRegistration": false, "didSave": true, "willSave": false, "willSaveWaitUntil": false,
            },
            "completion": {
                "dynamicRegistration": false,
                "contextSupport": true,
                "completionItem": {
                    "snippetSupport": true,
                    "commitCharactersSupport": true,
                    "documentationFormat": docs,
                    "deprecatedSupport": true,
                    "preselectSupport": true,
                    "tagSupport": { "valueSet": [1] },
                    "insertReplaceSupport": true,
                    "labelDetailsSupport": true,
                    "resolveSupport": { "properties": ["documentation", "detail", "additionalTextEdits"] },
                },
                "completionList": { "itemDefaults": ["commitCharacters", "editRange", "insertTextFormat"] },
            },
            "hover": { "dynamicRegistration": false, "contentFormat": docs },
            "signatureHelp": {
                "dynamicRegistration": false,
                "signatureInformation": {
                    "documentationFormat": docs,
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true,
                },
            },
            "definition": link,
            "declaration": link,
            "typeDefinition": link,
            "implementation": link,
            "references": fixed,
            "documentHighlight": fixed,
            "documentSymbol": { "dynamicRegistration": false, "hierarchicalDocumentSymbolSupport": true },
            "formatting": fixed,
            "rangeFormatting": fixed,
            "rename": { "dynamicRegistration": false, "prepareSupport": true },
            "codeLens": fixed,
            "codeAction": {
                "dynamicRegistration": false,
                "isPreferredSupport": true,
                "disabledSupport": true,
                "dataSupport": true,
                "resolveSupport": { "properties": ["edit"] },
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": [
                    "", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite",
                    "source", "source.organizeImports",
                ] } },
            },
            "publishDiagnostics": {
                "relatedInformation": false,
                "tagSupport": { "valueSet": [1, 2] },
                "versionSupport": false,
                "codeDescriptionSupport": true,
                "dataSupport": true,
            },
            "diagnostic": { "dynamicRegistration": false, "relatedDocumentSupport": false },
        },
    })
}

//! Plans de refactoring : rien n'est écrit ici. Les colonnes sont en octets, comme partout dans
//! le client LSP du cœur.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use crate::error::Result;
use crate::lsp_client::position::{Position, Range, Text, TextEdit, apply_edits};
use crate::lsp_client::types::{FileEdit, WorkspaceEdit};
use crate::search::{SearchQuery, search_alone};

/// Suite ordonnée des changements d'un refactoring.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub title: String,
    pub steps: Vec<FileEdit>,
    /// Renommage textuel : occurrences trouvées par recherche, à vérifier.
    pub textual: bool,
}

/// Un changement cochable : une édition d'une étape, ou une opération sur fichier entière.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub step: usize,
    /// Rang de l'édition ; `None` pour une création, un renommage ou une suppression.
    pub edit: Option<usize>,
}

impl Key {
    pub const fn edit(step: usize, edit: usize) -> Self {
        Self { step, edit: Some(edit) }
    }

    pub const fn step(step: usize) -> Self {
        Self { step, edit: None }
    }
}

/// Aperçu d'une édition : la ou les lignes touchées, avant et après.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPreview {
    /// Ligne de départ (à partir de 1).
    pub line: u32,
    pub before: String,
    pub after: String,
}

/// Longueur maximale d'un aperçu, en caractères.
const MAX_PREVIEW: usize = 160;
/// Caractères gardés avant le changement dans une ligne recentrée.
const LEAD: usize = 40;

impl Plan {
    /// Plan d'une édition LSP, dans l'ordre (les créations précèdent les éditions qui s'y
    /// appliquent). Les éditions vides sont écartées.
    pub fn from_workspace_edit(edit: WorkspaceEdit, title: impl Into<String>) -> Self {
        let steps = edit
            .steps
            .into_iter()
            .filter(|step| !matches!(step, FileEdit::Edit { edits, .. } if edits.is_empty()))
            .collect();
        Self {
            title: title.into(),
            steps,
            textual: false,
        }
    }

    /// Renommage ou déplacement d'un fichier (ou dossier), précédé des éditions que les serveurs
    /// proposent (imports, modules) : elles visent les fichiers à leur ancienne place.
    pub fn move_path(
        title: impl Into<String>,
        edits: impl IntoIterator<Item = WorkspaceEdit>,
        from: &Path,
        to: &Path,
    ) -> Self {
        let mut plan = Self::from_workspace_edit(
            WorkspaceEdit {
                steps: edits.into_iter().flat_map(|e| e.steps).collect(),
            },
            title,
        );
        plan.steps.push(FileEdit::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            overwrite: false,
            ignore_if_exists: false,
        });
        plan
    }

    /// Fichiers touchés, sans doublon, dans l'ordre du plan.
    pub fn touched_paths(&self) -> Vec<PathBuf> {
        let mut seen = BTreeSet::new();
        self.steps
            .iter()
            .flat_map(|step| match step {
                FileEdit::Rename { from, to, .. } => vec![from, to],
                FileEdit::Edit { path, .. } | FileEdit::Create { path, .. } | FileEdit::Delete { path, .. } => {
                    vec![path]
                }
            })
            .filter(|path| seen.insert(path.as_path()))
            .cloned()
            .collect()
    }

    /// Le plan ne fait qu'éditer ce fichier (appliqué sur place, sans aperçu).
    pub fn only_edits(&self, path: &Path) -> bool {
        !self.steps.is_empty()
            && self
                .steps
                .iter()
                .all(|step| matches!(step, FileEdit::Edit { path: edited, .. } if edited == path))
    }

    /// Toutes les clés (tout est coché par défaut).
    pub fn all_keys(&self) -> BTreeSet<Key> {
        let mut keys = BTreeSet::new();
        for (i, step) in self.steps.iter().enumerate() {
            match step {
                FileEdit::Edit { edits, .. } => keys.extend((0..edits.len()).map(|j| Key::edit(i, j))),
                _ => {
                    keys.insert(Key::step(i));
                }
            }
        }
        keys
    }

    /// Le plan réduit aux changements cochés.
    pub fn select(&self, keys: &BTreeSet<Key>) -> Plan {
        let steps = self
            .steps
            .iter()
            .enumerate()
            .filter_map(|(i, step)| match step {
                FileEdit::Edit { path, version, edits } => {
                    let edits: Vec<_> = edits
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| keys.contains(&Key::edit(i, *j)))
                        .map(|(_, e)| e.clone())
                        .collect();
                    (!edits.is_empty()).then(|| FileEdit::Edit {
                        path: path.clone(),
                        version: *version,
                        edits,
                    })
                }
                other => keys.contains(&Key::step(i)).then(|| other.clone()),
            })
            .collect();
        Plan {
            title: self.title.clone(),
            steps,
            textual: self.textual,
        }
    }

    /// Aperçus des éditions, par rang d'étape. `text` donne le texte actuel d'un fichier (document
    /// ouvert ou disque) ; illisible, il compte comme vide.
    pub fn previews(&self, mut text: impl FnMut(&Path) -> Option<String>) -> BTreeMap<usize, Vec<EditPreview>> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, step)| {
                let FileEdit::Edit { path, edits, .. } = step else {
                    return None;
                };
                let text = Text::new(text(path).unwrap_or_default());
                Some((i, edits.iter().map(|e| preview_edit(&text, e)).collect()))
            })
            .collect()
    }
}

/// Lignes avant et après une édition, recentrées sur le changement si elles sont longues.
pub fn preview_edit(text: &Text, edit: &TextEdit) -> EditPreview {
    let Range { start, end } = edit.range;
    let original: Vec<&str> = (start.line..=end.line.max(start.line)).map(|l| text.line(l)).collect();
    let original = Text::new(original.join("\n"));
    let local = TextEdit {
        range: Range::new(
            Position::new(0, start.column),
            Position::new(end.line.saturating_sub(start.line), end.column),
        ),
        new_text: edit.new_text.clone(),
    };
    let before = original.as_str().trim_end().to_string();
    let after = apply_edits(&original, std::slice::from_ref(&local))
        .unwrap_or_else(|| before.clone())
        .trim_end()
        .to_string();
    // Indentation commune retirée, puis coupe autour du changement.
    let indent_of = |s: &str| s.chars().take_while(|c| c.is_whitespace()).count();
    let indent = indent_of(&before).min(indent_of(&after));
    let first = original.line(0);
    let column = first[..first.floor_char_boundary(start.column as usize)]
        .chars()
        .count();
    let from = column.saturating_sub(indent + LEAD);
    let cut = from > 0 || before.chars().count() - indent > MAX_PREVIEW;
    let window = |s: &str| {
        let chars = s.chars().skip(indent);
        if !cut {
            return chars.collect();
        }
        let ellipsis = if from > 0 { "…" } else { "" };
        ellipsis
            .chars()
            .chain(chars.skip(from).take(MAX_PREVIEW))
            .collect::<String>()
    };
    EditPreview {
        line: start.line + 1,
        before: window(&before),
        after: window(&after),
    }
}

/// Caractère d'identifiant (lettres et chiffres de toutes les langues, `_`, `$`).
fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Occurrences du mot entier (sensible à la casse) dans un texte : éditions de renommage.
pub fn word_edits(text: &str, word: &str, new_name: &str) -> Vec<TextEdit> {
    if word.is_empty() {
        return Vec::new();
    }
    let text = Text::new(text);
    let mut edits = Vec::new();
    for i in 0..text.line_count() as u32 {
        let line = text.line(i);
        for (at, _) in line.match_indices(word) {
            let end = at + word.len();
            if line[..at].chars().next_back().is_some_and(is_ident) || line[end..].chars().next().is_some_and(is_ident)
            {
                continue;
            }
            edits.push(TextEdit {
                range: Range::new(Position::new(i, at as u32), Position::new(i, end as u32)),
                new_text: new_name.to_string(),
            });
        }
    }
    edits
}

/// Nouveau chemin d'après le nom saisi : un nom simple reste dans le dossier, `a/b.ts` s'y
/// déplace, `..` remonte.
pub fn target_path(path: &Path, input: &str) -> PathBuf {
    let mut out = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for part in Path::new(input).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
            _ => {}
        }
    }
    out
}

/// Document ouvert dans l'éditeur : son texte, éventuellement non enregistré, fait foi.
#[derive(Debug, Clone)]
pub struct OpenDocument {
    pub path: PathBuf,
    pub text: String,
    /// Du même langage que le fichier où le renommage est demandé.
    pub same_language: bool,
}

/// Renommage textuel, quand aucun serveur de langage ne répond.
#[derive(Debug, Clone)]
pub struct TextualRename<'a> {
    pub title: String,
    pub word: &'a str,
    pub new_name: &'a str,
    /// Fichier où le renommage est demandé : montré en premier.
    pub current: &'a Path,
    /// Fichiers du même langage (`*.ts, *.tsx`) ; vide : tout le projet.
    pub include: String,
    pub open: Vec<OpenDocument>,
}

impl TextualRename<'_> {
    /// Plan du renommage dans le projet `root`, et s'il est tronqué (trop d'occurrences).
    /// Bloquant.
    pub fn plan(&self, root: &Path) -> Result<(Plan, bool)> {
        let ident_edges = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let query = SearchQuery {
            query: self.word.to_string(),
            regex: false,
            case_sensitive: true,
            // `\b` ne sait pas encadrer un mot qui commence ou finit par `$` ; `word_edits` trie.
            whole_word: ident_edges(self.word.chars().next()) && ident_edges(self.word.chars().next_back()),
            include: self.include.clone(),
            exclude: String::new(),
            replace: None,
        };
        let found = search_alone(root, &query)?;
        let mut by_path = BTreeMap::new();
        for file in &found.files {
            let path = PathBuf::from(&file.path);
            // Un fichier qui n'est pas en UTF-8 ne peut pas être réécrit sans l'abîmer.
            if let Ok(text) = std::fs::read_to_string(&path) {
                by_path.insert(path, word_edits(&text, self.word, self.new_name));
            }
        }
        for document in &self.open {
            if !document.same_language && !by_path.contains_key(&document.path) {
                continue;
            }
            by_path.insert(
                document.path.clone(),
                word_edits(&document.text, self.word, self.new_name),
            );
        }
        let mut files: Vec<_> = by_path.into_iter().filter(|(_, edits)| !edits.is_empty()).collect();
        // Le fichier courant d'abord (tri stable : les autres restent par chemin).
        files.sort_by_key(|(path, _)| path != self.current);
        let steps = files
            .into_iter()
            .map(|(path, edits)| FileEdit::Edit {
                path,
                version: None,
                edits,
            })
            .collect();
        let plan = Plan {
            title: self.title.clone(),
            steps,
            textual: true,
        };
        Ok((plan, found.truncated))
    }
}

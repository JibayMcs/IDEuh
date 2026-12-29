//! Points d'extension de l'éditeur de gpui-component, servis par les serveurs de langage du
//! projet : complétion, survol, définition, correctifs, signature des appels.
//!
//! L'éditeur appelle ces fonctions pendant sa propre mise à jour, avant que la frappe n'ait été
//! transmise au serveur : la requête ne part donc que de la tâche rendue, une fois la frappe
//! traitée. Une tâche abandonnée annule sa requête.
//!
//! Unités des colonnes : octets pour le cœur, caractères pour le composant (`columns.rs`).

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use anyhow::Result;
use gpui::{App, AsyncApp, Entity, SharedString, Task, WeakEntity, Window};
use gpui_component::WindowExt;
use gpui_component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, EditorState, HoverProvider, Lsp,
    Rope, RopeExt, SignatureHelpProvider,
};
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::index::index_definitions;
use ideuh_core::lsp_client::jsonrpc::RpcError;
use ideuh_core::lsp_client::position::{Encoding, Position, Range as TextRange, Text};
use ideuh_core::lsp_client::types::{CodeAction, CompletionItem, Markup, SignatureHelp};
use ideuh_core::lsp_client::uri::{path_to_uri, uri_to_path};
use ideuh_core::lsp_client::{CompletionTrigger, Goto};
use ideuh_core::lsp_client::{LanguageClient, document};
use ideuh_core::platform::Slash;

use super::area::{EditorView, Target};
use super::columns;
use crate::ui::i18n::t;
use crate::ui::lsp::LspProject;

/// Propositions montrées, au plus : la liste est refaite à chaque lettre.
const MAX_COMPLETIONS: usize = 200;
/// Propositions complétées avant d'être montrées. L'import d'un symbole n'arrive souvent que dans
/// ce complément, et l'éditeur ne le demande pas au moment d'insérer.
const RESOLVED: usize = 12;
const RESOLVE_TIME: Duration = Duration::from_millis(300);
/// Longueur du détail affiché à droite d'une proposition.
const DETAIL_CHARS: usize = 60;

/// Fichier d'un onglet, partagé avec ses fournisseurs : un renommage le change.
pub(super) type SharedPath = Rc<RefCell<PathBuf>>;

#[derive(Clone)]
struct Provider {
    path: SharedPath,
    lsp: WeakEntity<LspProject>,
    editor: WeakEntity<EditorView>,
    /// Correctifs de la dernière demande, et son numéro.
    actions: Rc<RefCell<Vec<CodeAction>>>,
    asked: Rc<Cell<u64>>,
}

/// Branche les serveurs du projet sur l'éditeur d'un fichier.
pub(super) fn install(
    state: &mut EditorState,
    path: SharedPath,
    lsp: WeakEntity<LspProject>,
    editor: WeakEntity<EditorView>,
) {
    let provider = Rc::new(Provider {
        path,
        lsp,
        editor,
        actions: Rc::default(),
        asked: Rc::default(),
    });
    let opener = provider.clone();
    let lsp: &mut Lsp = state.lsp_mut();
    lsp.completion_provider = Some(provider.clone());
    lsp.hover_provider = Some(provider.clone());
    lsp.definition_provider = Some(provider.clone());
    lsp.signature_help_provider = Some(provider.clone());
    lsp.code_action_providers = vec![provider];
    lsp.show_document = Some(Rc::new(move |params, window, cx| {
        opener.show(params, window, cx)
    }));
}

impl Provider {
    fn client(&self, cx: &App) -> Option<LanguageClient> {
        self.lsp.upgrade()?.read(cx).client_for(&self.path.borrow())
    }

    fn client_later(&self, cx: &AsyncApp) -> Option<LanguageClient> {
        cx.update(|cx| self.client(cx))
    }

    /// Ouvre une définition dans son onglet. Les colonnes sont ici en octets : c'est
    /// [`Provider::definitions`] qui les a écrites, et le composant les rend telles quelles.
    fn show(
        &self,
        params: &lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(path) = uri_to_path(params.uri.as_str()) else {
            return false;
        };
        let target = params.selection.map(|range| {
            let position = |p: lsp_types::Position| Position::new(p.line, p.character);
            let start = position(range.start);
            Target::from_lsp(TextRange::new(start, start))
        });
        let editor = self.editor.clone();
        // L'éditeur est en pleine mise à jour.
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| editor.open_at(path, target, window, cx));
        });
        true
    }
}

fn markup(text: Markup) -> String {
    match text {
        Markup::Markdown(text) => text,
        // Les retours à la ligne d'un texte simple comptent.
        Markup::Plain(text) => text.replace('\n', "  \n"),
    }
}

fn markdown(value: String) -> lsp_types::MarkupContent {
    lsp_types::MarkupContent {
        kind: lsp_types::MarkupKind::Markdown,
        value,
    }
}

// ---------------------------------------------------------------------------
// Complétion
// ---------------------------------------------------------------------------

/// Ressemblance de `candidate` avec ce qui est tapé, la meilleure en tête ; `None` : à écarter.
fn rank(candidate: &str, typed: &str) -> Option<u8> {
    if candidate.starts_with(typed) {
        return Some(0);
    }
    let (candidate, typed) = (candidate.to_lowercase(), typed.to_lowercase());
    if candidate.starts_with(&typed) {
        return Some(1);
    }
    // Les lettres dans l'ordre, pas forcément à la suite.
    let mut letters = candidate.chars();
    if !typed.chars().all(|c| letters.any(|l| l == c)) {
        return None;
    }
    let first = typed.chars().next();
    Some(if candidate.starts_with(|c| Some(c) == first) {
        2
    } else {
        3
    })
}

/// Propositions qui répondent à ce qui est tapé, dans l'ordre où les montrer. Le composant ne trie
/// ni ne filtre.
fn sorted(items: Vec<CompletionItem>, text: &Rope, offset: usize) -> Vec<CompletionItem> {
    let mut found: Vec<(u8, CompletionItem)> = items
        .into_iter()
        .filter_map(|item| {
            let start = columns::offset(text, item.insert.start).min(offset);
            let typed = text.slice(start..offset).to_string();
            let candidate = item.filter_text.as_ref().unwrap_or(&item.label);
            Some((rank(candidate, &typed)?, item))
        })
        .collect();
    found.sort_by(|(a_rank, a), (b_rank, b)| {
        fn order(item: &CompletionItem) -> (bool, &str) {
            let text = item.sort_text.as_ref().unwrap_or(&item.label);
            (!item.preselect, text)
        }
        a_rank.cmp(b_rank).then_with(|| order(a).cmp(&order(b)))
    });
    found.truncate(MAX_COMPLETIONS);
    found.into_iter().map(|(_, item)| item).collect()
}

fn completion(item: CompletionItem, text: &Rope) -> lsp_types::CompletionItem {
    let detail = item.label_description.or(item.detail).map(|detail| {
        let mut chars = detail.chars();
        let shown: String = chars.by_ref().take(DETAIL_CHARS).collect();
        let cut = chars.next().is_some();
        shown.replace('\n', " ") + if cut { "…" } else { "" }
    });
    let edit = |range: TextRange, new_text: String| lsp_types::TextEdit {
        range: columns::to_editor(text, range),
        new_text,
    };
    let additional = item.additional_edits.into_iter();
    lsp_types::CompletionItem {
        label: item.label + item.label_detail.as_deref().unwrap_or_default(),
        detail,
        documentation: item
            .documentation
            .map(|doc| lsp_types::Documentation::MarkupContent(markdown(markup(doc)))),
        deprecated: Some(item.deprecated),
        insert_text_format: Some(match item.snippet {
            true => lsp_types::InsertTextFormat::SNIPPET,
            false => lsp_types::InsertTextFormat::PLAIN_TEXT,
        }),
        text_edit: Some(edit(item.insert, item.new_text).into()),
        additional_text_edits: Some(additional.map(|e| edit(e.range, e.new_text)).collect()),
        ..Default::default()
    }
}

/// Complète les premières propositions (import, documentation), sans faire attendre la liste.
async fn resolved(
    client: &LanguageClient,
    items: Vec<CompletionItem>,
    cx: &AsyncApp,
) -> Vec<CompletionItem> {
    let resolving: Vec<Task<CompletionItem>> = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            if index >= RESOLVED {
                return Task::ready(item);
            }
            let client = client.clone();
            let timer = cx.background_executor().timer(RESOLVE_TIME);
            cx.background_executor().spawn(async move {
                let known = item.clone();
                let resolve = async {
                    let mut item = item;
                    let _ = client.resolve_completion(&mut item).await;
                    item
                };
                smol::future::or(resolve, async {
                    timer.await;
                    known
                })
                .await
            })
        })
        .collect();
    let mut items = Vec::with_capacity(resolving.len());
    for item in resolving {
        items.push(item.await);
    }
    items
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: lsp_types::CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::CompletionResponse>> {
        let (this, text) = (self.clone(), text.clone());
        cx.spawn(async move |cx| {
            let nothing = lsp_types::CompletionResponse::Array(Vec::new());
            let Some(client) = this.client_later(cx) else {
                return Ok(nothing);
            };
            let before = text.slice(..offset).chars().last();
            let word: String = {
                let line = text.offset_to_point(offset);
                let start = text.line_start_offset(line.row);
                let line = text.slice(start..offset).to_string();
                let is_word = |c: char| c.is_alphanumeric() || c == '_';
                line[line.trim_end_matches(is_word).len()..].to_string()
            };
            // Un nombre n'est pas un nom.
            if word.starts_with(|c: char| c.is_ascii_digit()) {
                return Ok(nothing);
            }
            let triggers = client.completion_triggers();
            let trigger = before
                .filter(|c| triggers.contains(&c.to_string()))
                .map_or(CompletionTrigger::Invoked, CompletionTrigger::Character);
            let path = this.path.borrow().clone();
            let position = columns::position(&text, offset);
            let list = client.completion(&path, position, trigger).await?;
            let items = sorted(list.items, &text, offset);
            let items = resolved(&client, items, cx).await;
            let items = items.into_iter().map(|item| completion(item, &text));
            Ok(lsp_types::CompletionResponse::Array(items.collect()))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, cx: &mut App) -> bool {
        let mut chars = new_text.chars();
        let (Some(typed), None) = (chars.next(), chars.next()) else {
            return false;
        };
        let Some(client) = self.client(cx) else {
            return false;
        };
        typed.is_alphanumeric()
            || typed == '_'
            || client.completion_triggers().iter().any(|t| t == new_text)
    }
}

// ---------------------------------------------------------------------------
// Survol, définition, signature
// ---------------------------------------------------------------------------

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let (this, text) = (self.clone(), text.clone());
        cx.spawn(async move |cx| {
            let Some(client) = this.client_later(cx) else {
                return Ok(None);
            };
            let path = this.path.borrow().clone();
            let found = client
                .hover(&path, columns::position(&text, offset))
                .await?;
            Ok(found
                .filter(|hover| !hover.contents.is_empty())
                .map(|hover| {
                    let contents: Vec<String> = hover.contents.into_iter().map(markup).collect();
                    lsp_types::Hover {
                        contents: lsp_types::HoverContents::Markup(markdown(contents.join("\n\n"))),
                        range: hover.range.map(|range| columns::to_editor(&text, range)),
                    }
                }))
        })
    }
}

/// Définition trouvée : fichier, plage en octets, et ce qui y mène dans le fichier affiché.
struct Found {
    path: PathBuf,
    range: TextRange,
    origin: Option<TextRange>,
}

impl Provider {
    /// Sans serveur : les définitions de l'index qui portent ce nom, celles du langage d'abord.
    async fn indexed(&self, text: &Rope, offset: usize, cx: &AsyncApp) -> Vec<Found> {
        let Some(word) = text.word_range(offset) else {
            return Vec::new();
        };
        let name = text.slice(word).to_string();
        let language = document::editor_language(&self.path.borrow()).map(String::from);
        let project = cx.update(|cx| {
            let editor = self.editor.upgrade()?;
            let editor = editor.read(cx);
            let root = editor.workspace.read(cx).root()?.slash();
            Some((editor.core.clone(), root))
        });
        let Some((core, root)) = project else {
            return Vec::new();
        };
        let searching = executor::spawn(async move {
            let hits = index_definitions(&core, &root, name, language).await;
            // L'index compte en UTF-16 ; le texte dit combien d'octets cela fait.
            let found = hits.unwrap_or_default().into_iter().map(|hit| {
                let content = std::fs::read_to_string(&hit.path).unwrap_or_default();
                let (line, column) = (hit.symbol.line - 1, hit.symbol.col.saturating_sub(1));
                let start = Text::new(content).position_from(line, column, Encoding::Utf16);
                Found {
                    path: hit.path.into(),
                    range: TextRange::new(start, start),
                    origin: None,
                }
            });
            // Une seule sert : la première.
            found.take(1).collect()
        });
        searching.await.unwrap_or_default()
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let (this, text) = (self.clone(), text.clone());
        cx.spawn(async move |cx| {
            let path = this.path.borrow().clone();
            let found = match this.client_later(cx) {
                Some(client) => {
                    let position = columns::position(&text, offset);
                    let found = client.goto(Goto::Definition, &path, position).await?;
                    let found = found.into_iter().map(|location| Found {
                        path: location.path,
                        range: location.range,
                        origin: location.origin,
                    });
                    found.collect()
                }
                None => this.indexed(&text, offset, cx).await,
            };
            let links = found.into_iter().filter_map(|found| {
                // En octets, pour `Provider::show`.
                let position = |p: Position| lsp_types::Position::new(p.line, p.column);
                let range =
                    lsp_types::Range::new(position(found.range.start), position(found.range.end));
                Some(lsp_types::LocationLink {
                    origin_selection_range: found.origin.map(|o| columns::to_editor(&text, o)),
                    target_uri: path_to_uri(&found.path).parse().ok()?,
                    target_range: range,
                    target_selection_range: range,
                })
            });
            Ok(links.collect())
        })
    }
}

/// Le composant attend les paramètres en unités UTF-16 du libellé.
fn signature(help: SignatureHelp) -> lsp_types::SignatureHelp {
    let documentation = |doc: Option<Markup>| {
        doc.map(|doc| lsp_types::Documentation::MarkupContent(markdown(markup(doc))))
    };
    let active_parameter = Some(help.active_parameter as u32);
    let signatures = help.signatures.into_iter().map(|signature| {
        // Une position fausse, ou au milieu d'un caractère, montre tout le libellé.
        let units = |byte: usize| {
            let label = &signature.label;
            Encoding::Utf16.len(label.get(..byte).unwrap_or(label)) as u32
        };
        let parameters = signature.parameters.iter().map(|parameter| {
            let label = parameter.label.clone().unwrap_or_default();
            lsp_types::ParameterInformation {
                label: lsp_types::ParameterLabel::LabelOffsets([
                    units(label.start),
                    units(label.end),
                ]),
                documentation: documentation(parameter.documentation.clone()),
            }
        });
        lsp_types::SignatureInformation {
            parameters: Some(parameters.collect()),
            documentation: documentation(signature.documentation.clone()),
            label: signature.label.clone(),
            active_parameter,
        }
    });
    lsp_types::SignatureHelp {
        signatures: signatures.collect(),
        active_signature: Some(help.active as u32),
        active_parameter,
    }
}

impl SignatureHelpProvider for Provider {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        _: lsp_types::SignatureHelpContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::SignatureHelp>>> {
        let (this, text) = (self.clone(), text.clone());
        cx.spawn(async move |cx| {
            let Some(client) = this.client_later(cx) else {
                return Ok(None);
            };
            let path = this.path.borrow().clone();
            let position = columns::position(&text, offset);
            Ok(client.signature_help(&path, position).await?.map(signature))
        })
    }

    fn is_signature_help_trigger(&self, _: usize, new_text: &str, cx: &mut App) -> bool {
        let Some(client) = self.client(cx) else {
            return false;
        };
        // « ( » peut arriver avec sa parenthèse fermante.
        let (open, again) = client.signature_triggers();
        let mut triggers = open.iter().chain(&again);
        triggers.any(|trigger| new_text.starts_with(trigger.as_str()))
    }
}

// ---------------------------------------------------------------------------
// Correctifs
// ---------------------------------------------------------------------------

impl CodeActionProvider for Provider {
    fn id(&self) -> SharedString {
        "ideuh.lsp".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let (this, text) = (self.clone(), state.read(cx).text().clone());
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        cx.spawn(async move |cx| {
            let Some(client) = this.client_later(cx) else {
                return Ok(Vec::new());
            };
            let path = this.path.borrow().clone();
            let range = TextRange::new(
                columns::position(&text, range.start),
                columns::position(&text, range.end),
            );
            let mut found = client.code_actions(&path, range, None).await?;
            if this.asked.get() != asked {
                return Ok(Vec::new());
            }
            found.retain(|action| action.disabled.is_none());
            // Tri stable : l'ordre du serveur reste, ses actions conseillées passent devant.
            found.sort_by_key(|action| !action.preferred);
            let shown = found.iter().enumerate().map(|(index, action)| {
                lsp_types::CodeAction {
                    title: action.title.clone(),
                    // Pour retrouver l'action du cœur.
                    data: Some(serde_json::json!([asked, index])),
                    ..Default::default()
                }
            });
            let shown = shown.collect();
            this.actions.replace(found);
            Ok(shown)
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let data = action.data.unwrap_or_default();
        let chosen = (data[0] == self.asked.get())
            .then(|| data[1].as_u64())
            .flatten()
            .and_then(|index| self.actions.borrow().get(index as usize).cloned());
        let (Some(action), Some(client)) = (chosen, self.client(cx)) else {
            return Task::ready(Ok(()));
        };
        let path = self.path.borrow().clone();
        // Le cœur calcule l'édition, la fait appliquer par `RefactorView`, puis mène la commande.
        window.spawn(cx, async move |cx| {
            if let Err(error) = client.apply_code_action(&path, action).await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(failure(&error)), cx);
                });
            }
            Ok(())
        })
    }
}

/// Message d'une requête qui a échoué.
pub(super) fn failure(error: &RpcError) -> SharedString {
    match error {
        RpcError::Stale => t("native.lsp.stale"),
        error => error.to_string().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_ranked() {
        assert_eq!(rank("push_str", "push"), Some(0));
        assert_eq!(rank("Push", "push"), Some(1));
        assert_eq!(rank("push_str", "pstr"), Some(2));
        assert_eq!(rank("as_push", "push"), Some(3));
        assert_eq!(rank("pop", "push"), None);
        assert_eq!(rank("pop", ""), Some(0));
        assert_eq!(rank("Été", "é"), Some(1));
    }

    #[test]
    fn parameters_are_counted_in_utf16() {
        let help = SignatureHelp {
            signatures: vec![ideuh_core::lsp_client::types::Signature {
                label: "été(🦀: u8)".into(),
                documentation: None,
                parameters: vec![ideuh_core::lsp_client::types::Parameter {
                    label: Some(6..14),
                    documentation: None,
                }],
            }],
            active: 0,
            active_parameter: 0,
        };
        let shown = signature(help);
        let parameters = shown.signatures[0].parameters.as_ref().unwrap();
        assert_eq!(
            parameters[0].label,
            lsp_types::ParameterLabel::LabelOffsets([4, 10])
        );
    }

    #[test]
    fn a_wrong_parameter_position_does_not_panic() {
        // Au milieu du « é », puis après la fin.
        let help = SignatureHelp {
            signatures: vec![ideuh_core::lsp_client::types::Signature {
                label: "été()".into(),
                documentation: None,
                parameters: vec![ideuh_core::lsp_client::types::Parameter {
                    label: Some(1..99),
                    documentation: None,
                }],
            }],
            active: 0,
            active_parameter: 0,
        };
        let shown = signature(help);
        let parameters = shown.signatures[0].parameters.as_ref().unwrap();
        assert_eq!(
            parameters[0].label,
            lsp_types::ParameterLabel::LabelOffsets([5, 5])
        );
    }
}

//! Requêtes de l'éditeur : complétion, survol, navigation, symboles, renommage, actions, formatage.
//!
//! Un document que le serveur n'a pas ouvert, ou une capacité qu'il n'annonce pas, donne une réponse
//! vide. Abandonner le futur annule la requête. Les positions rendues se rapportent au texte tel
//! qu'il était à l'envoi ; formatage et renommage refusent un document modifié entre-temps
//! ([`RpcError::Stale`]).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::client::{LanguageClient, Target};
use super::jsonrpc::{Result, RpcError};
use super::position::{Position, Range, TextEdit};
use super::types::{
    CodeAction, CodeLens, Command, CompletionItem, CompletionList, DocumentSymbol, Highlight, HighlightKind, Hover,
    Location, Origin, ProjectSymbol, RenameTarget, SignatureHelp, SymbolKind, Texts, WorkspaceEdit, command, is_set,
    list, markup, sources_of_edit, sources_of_locations, string, strings,
};
use super::uri::{path_to_uri, uri_to_path};

/// Ce qui ouvre la complétion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionTrigger {
    /// Frappe d'un mot, ou demande explicite.
    Invoked,
    /// Caractère déclencheur du serveur (voir [`LanguageClient::completion_triggers`]).
    Character(char),
    /// Suite d'une liste incomplète.
    Incomplete,
}

/// Navigation vers un autre endroit du code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goto {
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
}

impl Goto {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Definition => ("definitionProvider", "textDocument/definition"),
            Self::Declaration => ("declarationProvider", "textDocument/declaration"),
            Self::TypeDefinition => ("typeDefinitionProvider", "textDocument/typeDefinition"),
            Self::Implementation => ("implementationProvider", "textDocument/implementation"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    pub tab_size: u32,
    pub insert_spaces: bool,
}

impl FormatOptions {
    fn json(self) -> Value {
        json!({ "tabSize": self.tab_size, "insertSpaces": self.insert_spaces })
    }
}

/// Début du mot tapé jusqu'au curseur.
fn word_before(language: &str, target: &Target, position: Position) -> Range {
    // `$` fait partie du nom d'une variable PHP ou JavaScript, pas d'un nom Rust ou C#.
    let dollar = matches!(language, "php" | "typescript");
    let end = target.text.position(target.text.offset(position));
    let before = &target.text.line(end.line)[..end.column as usize];
    let word = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || (dollar && c == '$'));
    Range::new(Position::new(end.line, word.len() as u32), end)
}

impl LanguageClient {
    /// Document visé, si le serveur a cette capacité.
    fn target_for(&self, capability: &str, path: &Path) -> Option<Target> {
        self.supports(capability).then(|| self.target(path))?
    }

    fn at(&self, target: &Target, position: Position) -> Value {
        json!({
            "textDocument": { "uri": target.uri },
            "position": target.text.to_wire(position, self.encoding()).json(),
        })
    }

    fn texts_of(&self, target: &Target) -> Texts {
        Texts::single(self.encoding(), &target.path, &target.text)
    }

    fn origin(target: &Target, raw: &Value) -> Origin {
        Origin {
            raw: raw.clone(),
            path: target.path.clone(),
            text: target.text.clone(),
        }
    }

    fn fresh(&self, target: &Target) -> Result<()> {
        self.is_unchanged(target).then_some(()).ok_or(RpcError::Stale)
    }

    // -----------------------------------------------------------------------
    // Complétion, survol, signature
    // -----------------------------------------------------------------------

    /// Caractères après lesquels demander la complétion.
    pub fn completion_triggers(&self) -> Vec<String> {
        strings(&self.cap("completionProvider")["triggerCharacters"])
    }

    pub async fn completion(
        &self,
        path: &Path,
        position: Position,
        trigger: CompletionTrigger,
    ) -> Result<CompletionList> {
        let Some(target) = self.target_for("completionProvider", path) else {
            return Ok(CompletionList::default());
        };
        let mut params = self.at(&target, position);
        params["context"] = match trigger {
            CompletionTrigger::Invoked => json!({ "triggerKind": 1 }),
            CompletionTrigger::Character(c) => json!({ "triggerKind": 2, "triggerCharacter": c }),
            CompletionTrigger::Incomplete => json!({ "triggerKind": 3 }),
        };
        let r = self.request("textDocument/completion", params).await?;
        let items = if r.is_array() { &r } else { &r["items"] };
        let word = word_before(self.language().id, &target, position);
        let encoding = self.encoding();
        let parse = |raw| CompletionItem::parse(Self::origin(&target, raw), &r["itemDefaults"], word, encoding);
        Ok(CompletionList {
            items: list(items).iter().filter_map(parse).collect(),
            incomplete: r["isIncomplete"] == true,
        })
    }

    /// Complète un élément choisi dans la liste (documentation, imports), si le serveur le propose.
    pub async fn resolve_completion(&self, item: &mut CompletionItem) -> Result<()> {
        if self.supports("completionProvider") && is_set(&self.cap("completionProvider")["resolveProvider"]) {
            let r = self.request("completionItem/resolve", item.origin.raw.clone()).await?;
            item.complete(&r, self.encoding());
        }
        Ok(())
    }

    pub async fn hover(&self, path: &Path, position: Position) -> Result<Option<Hover>> {
        let Some(target) = self.target_for("hoverProvider", path) else {
            return Ok(None);
        };
        let r = self.request("textDocument/hover", self.at(&target, position)).await?;
        let contents: Vec<_> = match &r["contents"] {
            Value::Array(all) => all.iter().filter_map(markup).collect(),
            one => markup(one).into_iter().collect(),
        };
        let range = self.texts_of(&target).range(path, &r["range"]);
        Ok((!contents.is_empty()).then_some(Hover { contents, range }))
    }

    /// Caractères qui ouvrent l'aide à la signature, et ceux qui la mettent à jour une fois ouverte.
    pub fn signature_triggers(&self) -> (Vec<String>, Vec<String>) {
        let provider = self.cap("signatureHelpProvider");
        (
            strings(&provider["triggerCharacters"]),
            strings(&provider["retriggerCharacters"]),
        )
    }

    pub async fn signature_help(&self, path: &Path, position: Position) -> Result<Option<SignatureHelp>> {
        let Some(target) = self.target_for("signatureHelpProvider", path) else {
            return Ok(None);
        };
        let r = self
            .request("textDocument/signatureHelp", self.at(&target, position))
            .await?;
        Ok(SignatureHelp::parse(&r))
    }

    // -----------------------------------------------------------------------
    // Navigation et symboles
    // -----------------------------------------------------------------------

    async fn locations(&self, method: &str, target: Target, params: Value) -> Result<Vec<Location>> {
        let r = self.request(method, params).await?;
        let raw = if r.is_object() {
            std::slice::from_ref(&r)
        } else {
            list(&r)
        };
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        let mut texts = self.texts(sources_of_locations(raw)).await;
        // Le document de la requête a pu changer depuis : la réponse porte sur son ancien texte.
        texts.by_path.insert(target.path.clone(), target.text);
        Ok(texts.locations(&r, &target.path))
    }

    pub async fn goto(&self, kind: Goto, path: &Path, position: Position) -> Result<Vec<Location>> {
        let (capability, method) = kind.names();
        let Some(target) = self.target_for(capability, path) else {
            return Ok(Vec::new());
        };
        let params = self.at(&target, position);
        self.locations(method, target, params).await
    }

    pub async fn references(
        &self,
        path: &Path,
        position: Position,
        include_declaration: bool,
    ) -> Result<Vec<Location>> {
        let Some(target) = self.target_for("referencesProvider", path) else {
            return Ok(Vec::new());
        };
        let mut params = self.at(&target, position);
        params["context"] = json!({ "includeDeclaration": include_declaration });
        self.locations("textDocument/references", target, params).await
    }

    /// Autres occurrences, dans le document, du symbole sous le curseur.
    pub async fn document_highlights(&self, path: &Path, position: Position) -> Result<Vec<Highlight>> {
        let Some(target) = self.target_for("documentHighlightProvider", path) else {
            return Ok(Vec::new());
        };
        let r = self
            .request("textDocument/documentHighlight", self.at(&target, position))
            .await?;
        let texts = self.texts_of(&target);
        let parse = |h: &Value| {
            Some(Highlight {
                range: texts.range(path, &h["range"])?,
                kind: HighlightKind::from_lsp(h["kind"].as_u64()),
            })
        };
        Ok(list(&r).iter().filter_map(parse).collect())
    }

    pub async fn document_symbols(&self, path: &Path) -> Result<Vec<DocumentSymbol>> {
        let Some(target) = self.target_for("documentSymbolProvider", path) else {
            return Ok(Vec::new());
        };
        let params = json!({ "textDocument": { "uri": target.uri } });
        let r = self.request("textDocument/documentSymbol", params).await?;
        let texts = self.texts_of(&target);
        Ok(list(&r).iter().filter_map(|s| texts.symbol(path, s)).collect())
    }

    /// Recherche de symboles dans tout le projet.
    pub async fn workspace_symbols(&self, query: &str) -> Result<Vec<ProjectSymbol>> {
        if !self.supports("workspaceSymbolProvider") {
            return Ok(Vec::new());
        }
        let r = self.request("workspace/symbol", json!({ "query": query })).await?;
        let locations = list(&r).iter().map(|s| &s["location"]).filter(|l| is_set(&l["range"]));
        let texts = self.texts(sources_of_locations(locations)).await;
        let parse = |s: &Value| {
            let path = uri_to_path(s["location"]["uri"].as_str()?)?;
            Some(ProjectSymbol {
                name: string(&s["name"])?,
                kind: SymbolKind::from_lsp(s["kind"].as_u64()),
                container: string(&s["containerName"]),
                range: texts.range(&path, &s["location"]["range"]),
                path,
            })
        };
        Ok(list(&r).iter().filter_map(parse).collect())
    }

    // -----------------------------------------------------------------------
    // Renommage
    // -----------------------------------------------------------------------

    /// Ce qui sera renommé à cette position.
    pub async fn prepare_rename(&self, path: &Path, position: Position) -> Result<RenameTarget> {
        let Some(target) = self.target_for("renameProvider", path) else {
            return Ok(RenameTarget::Refused(None));
        };
        if !is_set(&self.cap("renameProvider")["prepareProvider"]) {
            return Ok(RenameTarget::Unknown);
        }
        let r = match self
            .request("textDocument/prepareRename", self.at(&target, position))
            .await
        {
            Ok(r) => r,
            Err(RpcError::Response { message, .. }) => return Ok(RenameTarget::Refused(Some(message))),
            Err(e) => return Err(e),
        };
        if r.is_null() {
            return Ok(RenameTarget::Refused(None));
        }
        let texts = self.texts_of(&target);
        // Plage seule, ou plage et texte proposé ; sinon `defaultBehavior`.
        let range = texts.range(path, &r).or_else(|| texts.range(path, &r["range"]));
        Ok(range.map_or(RenameTarget::Unknown, |range| RenameTarget::At {
            text: string(&r["placeholder"]).unwrap_or_else(|| target.text.slice(range).to_string()),
            range,
        }))
    }

    /// Éditions du renommage, à appliquer par l'éditeur (après aperçu).
    pub async fn rename(&self, path: &Path, position: Position, new_name: &str) -> Result<WorkspaceEdit> {
        let Some(target) = self.target_for("renameProvider", path) else {
            return Ok(WorkspaceEdit::default());
        };
        let mut params = self.at(&target, position);
        params["newName"] = new_name.into();
        let r = self.request("textDocument/rename", params).await?;
        self.fresh(&target)?;
        self.current_edit(&r).await
    }

    async fn workspace_edit(&self, raw: &Value) -> WorkspaceEdit {
        self.texts(sources_of_edit(raw)).await.workspace_edit(raw)
    }

    async fn current_edit(&self, raw: &Value) -> Result<WorkspaceEdit> {
        let edit = self.workspace_edit(raw).await;
        self.is_current(&edit).then_some(edit).ok_or(RpcError::Stale)
    }

    fn files(renames: &[(PathBuf, PathBuf)]) -> Value {
        let file = |(from, to): &(PathBuf, PathBuf)| json!({ "oldUri": path_to_uri(from), "newUri": path_to_uri(to) });
        json!({ "files": renames.iter().map(file).collect::<Vec<_>>() })
    }

    /// Éditions à faire avant de renommer ou déplacer des fichiers (imports, modules…).
    pub async fn will_rename_files(&self, renames: &[(PathBuf, PathBuf)]) -> Result<WorkspaceEdit> {
        if !self.is_ready() || !is_set(&self.cap("workspace")["fileOperations"]["willRename"]) {
            return Ok(WorkspaceEdit::default());
        }
        let r = self.request("workspace/willRenameFiles", Self::files(renames)).await?;
        self.current_edit(&r).await
    }

    pub fn did_rename_files(&self, renames: &[(PathBuf, PathBuf)]) {
        if self.is_ready() && is_set(&self.cap("workspace")["fileOperations"]["didRename"]) {
            self.notify("workspace/didRenameFiles", Self::files(renames));
        }
    }

    // -----------------------------------------------------------------------
    // Formatage
    // -----------------------------------------------------------------------

    async fn format_request(&self, method: &str, target: Target, params: Value) -> Result<Vec<TextEdit>> {
        let r = self.request(method, params).await?;
        self.fresh(&target)?;
        Ok(self.texts_of(&target).edits(&target.path, &r))
    }

    pub async fn format(&self, path: &Path, options: FormatOptions) -> Result<Vec<TextEdit>> {
        let Some(target) = self.target_for("documentFormattingProvider", path) else {
            return Ok(Vec::new());
        };
        let params = json!({ "textDocument": { "uri": target.uri }, "options": options.json() });
        self.format_request("textDocument/formatting", target, params).await
    }

    pub async fn format_range(&self, path: &Path, range: Range, options: FormatOptions) -> Result<Vec<TextEdit>> {
        let Some(target) = self.target_for("documentRangeFormattingProvider", path) else {
            return Ok(Vec::new());
        };
        let params = json!({
            "textDocument": { "uri": target.uri },
            "range": target.text.range_to_wire(range, self.encoding()).json(),
            "options": options.json(),
        });
        self.format_request("textDocument/rangeFormatting", target, params)
            .await
    }

    // -----------------------------------------------------------------------
    // Actions de code, CodeLens, commandes
    // -----------------------------------------------------------------------

    /// Actions possibles sur une plage ; `only` : une seule famille (`quickfix`, `refactor`…).
    pub async fn code_actions(&self, path: &Path, range: Range, only: Option<&str>) -> Result<Vec<CodeAction>> {
        let Some(target) = self.target_for("codeActionProvider", path) else {
            return Ok(Vec::new());
        };
        let wire = target.text.range_to_wire(range, self.encoding());
        let known = self.diagnostics(path);
        let diagnostics: Vec<_> = known.iter().filter(|d| d.touches_lines(wire)).map(|d| &d.raw).collect();
        let mut context = json!({ "diagnostics": diagnostics });
        if let Some(only) = only {
            context["only"] = json!([only]);
        }
        let params = json!({
            "textDocument": { "uri": target.uri }, "range": wire.json(), "context": context,
        });
        let r = self.request("textDocument/codeAction", params).await?;
        let mut actions = Vec::new();
        for raw in list(&r) {
            let Some(title) = string(&raw["title"]) else { continue };
            // Simple commande (`command` est alors son nom), ou action complète.
            let literal = !raw["command"].is_string();
            let edit = if literal && is_set(&raw["edit"]) {
                Some(self.workspace_edit(&raw["edit"]).await)
            } else {
                None
            };
            actions.push(CodeAction {
                title,
                kind: string(&raw["kind"]),
                preferred: raw["isPreferred"] == true,
                disabled: string(&raw["disabled"]["reason"]),
                edit,
                command: command(if literal { &raw["command"] } else { raw }),
                origin: literal.then(|| Self::origin(&target, raw)),
            });
        }
        Ok(actions)
    }

    /// Calcule l'édition d'une action, si le serveur l'a laissée pour plus tard.
    pub async fn resolve_code_action(&self, action: &mut CodeAction) -> Result<()> {
        let provider = self.cap("codeActionProvider");
        let Some(origin) = action.origin.as_ref().filter(|_| action.edit.is_none()) else {
            return Ok(());
        };
        if !self.supports("codeActionProvider") || !is_set(&provider["resolveProvider"]) {
            return Ok(());
        }
        let r = self.request("codeAction/resolve", origin.raw.clone()).await?;
        if is_set(&r["edit"]) {
            action.edit = Some(self.workspace_edit(&r["edit"]).await);
        }
        if let Some(command) = command(&r["command"]) {
            action.command = Some(command);
        }
        Ok(())
    }

    /// Mène une action choisie dans `path` : son édition (avec aperçu si elle touche d'autres
    /// fichiers), puis sa commande. Faux si l'utilisateur a refusé l'aperçu.
    pub async fn apply_code_action(&self, path: &Path, mut action: CodeAction) -> Result<bool> {
        self.resolve_code_action(&mut action).await?;
        if let Some(edit) = action.edit {
            // Les positions portent sur le texte de la demande : il ne doit pas avoir bougé.
            let moved = action.origin.as_ref().is_some_and(|o| {
                let now = self.target(&o.path);
                now.is_none_or(|t| t.text != o.text)
            });
            if moved || !self.is_current(&edit) {
                return Err(RpcError::Stale);
            }
            let preview = edit.reaches_beyond(path);
            let applied = self.host().apply_edit(self.language().id, edit, action.title, preview);
            if !applied.await {
                return Ok(false);
            }
        }
        if let Some(command) = &action.command {
            self.execute_command(command).await?;
        }
        Ok(true)
    }

    pub async fn code_lenses(&self, path: &Path) -> Result<Vec<CodeLens>> {
        let Some(target) = self.target_for("codeLensProvider", path) else {
            return Ok(Vec::new());
        };
        let params = json!({ "textDocument": { "uri": target.uri } });
        let r = self.request("textDocument/codeLens", params).await?;
        let texts = self.texts_of(&target);
        let parse = |raw: &Value| {
            Some(CodeLens {
                range: texts.range(path, &raw["range"])?,
                command: command(&raw["command"]),
                origin: Self::origin(&target, raw),
            })
        };
        Ok(list(&r).iter().filter_map(parse).collect())
    }

    /// Calcule le libellé et la commande d'un CodeLens, au moment de l'afficher.
    pub async fn resolve_code_lens(&self, lens: &mut CodeLens) -> Result<()> {
        if lens.command.is_none()
            && self.supports("codeLensProvider")
            && is_set(&self.cap("codeLensProvider")["resolveProvider"])
        {
            let r = self.request("codeLens/resolve", lens.origin.raw.clone()).await?;
            lens.command = command(&r["command"]);
        }
        Ok(())
    }

    /// Exécute une commande du serveur ; ses éditions reviennent par [`super::ClientHost::apply_edit`].
    pub async fn execute_command(&self, command: &Command) -> Result<Value> {
        let params = json!({ "command": command.command, "arguments": command.arguments });
        self.request("workspace/executeCommand", params).await
    }
}

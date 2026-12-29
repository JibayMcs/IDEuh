//! Un client et son serveur factice : positions, documents, diagnostics, requêtes.

use super::super::client::{ClientState, LanguageClient, StatusReason};
use super::super::document::{Document, Documents};
use super::super::jsonrpc::RpcError;
use super::super::position::{Encoding, Position, Range, TextEdit, apply_edits};
use super::super::types::{
    Command, CompletionKind, FileEdit, HighlightKind, Location, Markup, RenameTarget, Severity, SymbolKind,
};
use super::super::{CompletionTrigger, FormatOptions, Goto};
use super::*;
use crate::core::executor::{block_on, spawn};
use crate::toolchain::language;

const A: &str = "/projet/src/été 🦀.rs";
const B: &str = "/projet/src/b.rs";

struct Setup {
    client: LanguageClient,
    fake: Arc<Fake>,
    editor: Arc<Editor>,
}

/// Client prêt, avec `text` ouvert dans `A`.
fn ready(mut capabilities: Value, encoding: Encoding, text: &str) -> Setup {
    if encoding == Encoding::Utf8 {
        capabilities["positionEncoding"] = "utf-8".into();
    }
    let (fake, editor) = (Fake::new(capabilities), Arc::new(Editor::default()));
    let docs = Documents::default();
    let client = LanguageClient::new(
        language("rust").unwrap(),
        abs("/projet"),
        editor.clone(),
        docs,
        options(),
    );
    client.open(&abs(A), Document::new("rust", text));
    block_on(client.start(Arc::new(fake.clone())));
    assert_eq!(client.status().state, ClientState::Ready);
    assert_eq!(client.encoding(), encoding);
    fake.wait_for("textDocument/didOpen", 1);
    Setup { client, fake, editor }
}

/// Le même essai avec un serveur en UTF-16 et un autre en UTF-8.
fn in_both(capabilities: Value, text: &str, test: impl Fn(Setup, Encoding)) {
    for encoding in [Encoding::Utf16, Encoding::Utf8] {
        test(ready(capabilities.clone(), encoding, text), encoding);
    }
}

/// Position de l'éditeur du n-ième caractère `needle` de la ligne.
fn find(text: &str, line: u32, needle: &str) -> Position {
    let content = text.split('\n').nth(line as usize).unwrap();
    Position::new(line, content.find(needle).unwrap() as u32)
}

fn span(text: &str, line: u32, needle: &str) -> Range {
    let start = find(text, line, needle);
    Range::new(start, Position::new(line, start.column + needle.len() as u32))
}

/// Plage du protocole d'un mot, calculée sans `position.rs`.
fn wire(text: &str, line: u32, needle: &str, encoding: Encoding) -> Value {
    let content = text.split('\n').nth(line as usize).unwrap();
    let units = |s: &str| match encoding {
        Encoding::Utf8 => s.len(),
        _ => s.encode_utf16().count(),
    };
    let start = units(&content[..content.find(needle).unwrap()]);
    json!({
        "start": { "line": line, "character": start },
        "end": { "line": line, "character": start + units(needle) },
    })
}

fn edit(range: Range, new_text: &str) -> TextEdit {
    TextEdit {
        range,
        new_text: new_text.into(),
    }
}

#[test]
fn initialization_negotiates_and_opens_documents() {
    let s = ready(json!({}), Encoding::Utf16, "é");
    let init = &s.fake.params("initialize")[0];
    assert_eq!(
        init["capabilities"]["general"]["positionEncodings"],
        json!(["utf-8", "utf-16"])
    );
    assert_eq!(init["rootUri"], uri("/projet"));
    assert_eq!(init["workspaceFolders"][0]["name"], "projet");
    assert_eq!(init["initializationOptions"], json!({ "essai": true }));
    let methods: Vec<_> = s.fake.all().iter().map(|m| m["method"].clone()).collect();
    assert_eq!(methods, ["initialize", "initialized", "textDocument/didOpen"]);
    let opened = &s.fake.params("textDocument/didOpen")[0]["textDocument"];
    assert_eq!(opened["languageId"], "rust");
    assert_eq!(opened["uri"], uri(A));
    assert_eq!(s.client.status().server.as_deref(), Some("factice-rust"));
}

#[test]
fn incremental_changes_keep_both_texts_equal() {
    let text = "let été = \"🦀\"; // fin\nlet x = 1;\n";
    in_both(json!({ "textDocumentSync": { "change": 2 } }), text, |s, _| {
        let path = abs(A);
        s.client.change(
            &path,
            &[
                edit(span(text, 0, "fin"), "début 👨\u{200d}👩"),
                edit(span(text, 1, "x"), "ñandú"),
            ],
        );
        // Une ligne entière, saut de ligne compris, puis une insertion en fin de document.
        let whole = Range::new(Position::new(0, 0), Position::new(1, 0));
        s.client.change(&path, &[edit(whole, "é\n🦀🦀\n")]);
        let end = Position::new(3, 0);
        s.client.change(&path, &[edit(Range::new(end, end), "fin 🇫🇷")]);
        let changes = s.fake.wait_for("textDocument/didChange", 3);
        assert_eq!(changes[2]["textDocument"]["version"], 4);
        assert!(changes[2]["contentChanges"][0]["range"].is_object());
        let expected = "é\n🦀🦀\nlet ñandú = 1;\nfin 🇫🇷";
        assert_eq!(s.client.target(&path).unwrap().text.as_str(), expected);
        assert_eq!(s.fake.document(A).unwrap(), expected);
    });
}

#[test]
fn synchronization_follows_the_server() {
    // Texte entier.
    let s = ready(json!({ "textDocumentSync": 1 }), Encoding::Utf16, "é");
    let end = Position::new(0, 2);
    s.client.change(&abs(A), &[edit(Range::new(end, end), "🦀")]);
    let change = &s.fake.wait_for("textDocument/didChange", 1)[0];
    assert_eq!(change["contentChanges"], json!([{ "text": "é🦀" }]));
    // Texte remplacé d'un bloc, même si le serveur accepte les modifications.
    let s = ready(json!({ "textDocumentSync": 2 }), Encoding::Utf16, "é");
    s.client.replace(&abs(A), "neuf");
    s.fake.wait_for("textDocument/didChange", 1);
    assert_eq!(s.fake.document(A).unwrap(), "neuf");
    s.client.close(&abs(A));
    s.fake.wait_for("textDocument/didClose", 1);
    assert_eq!(s.fake.document(A), None);
    // Rien du tout.
    let s = ready(json!({ "textDocumentSync": { "change": 0 } }), Encoding::Utf16, "é");
    s.client.replace(&abs(A), "neuf");
    s.client.close(&abs(A));
    s.fake.wait_for("textDocument/didClose", 1);
    assert!(s.fake.params("textDocument/didChange").is_empty());
}

#[test]
fn saving_sends_the_text_only_if_wanted() {
    let sync = json!({ "textDocumentSync": { "change": 2, "save": { "includeText": true } } });
    let s = ready(sync, Encoding::Utf16, "é");
    s.client.did_save(&abs(A));
    assert_eq!(s.fake.wait_for("textDocument/didSave", 1)[0]["text"], "é");
    let s = ready(json!({ "textDocumentSync": { "save": true } }), Encoding::Utf16, "é");
    s.client.did_save(&abs(A));
    assert!(s.fake.wait_for("textDocument/didSave", 1)[0].get("text").is_none());
}

#[test]
fn completion_converts_every_range() {
    let text = "let été = \"🦀\".cha;";
    in_both(
        json!({ "completionProvider": { "resolveProvider": true } }),
        text,
        |s, enc| {
            s.fake.result(
                "textDocument/completion",
                json!({
                    "isIncomplete": true,
                    "itemDefaults": { "insertTextFormat": 2, "commitCharacters": ["("] },
                    "items": [
                        { "label": "chars", "kind": 2, "data": 7,
                          "textEdit": { "range": wire(text, 0, "cha", enc), "newText": "chars()" } },
                        { "label": "char_indices", "insertTextFormat": 1, "tags": [1],
                          "textEdit": { "newText": "char_indices",
                            "insert": wire(text, 0, "ch", enc), "replace": wire(text, 0, "cha", enc) } },
                        { "label": "chat" },
                        { "sans": "label" },
                    ],
                }),
            );
            s.fake.result(
                "completionItem/resolve",
                json!({
                    "documentation": { "kind": "markdown", "value": "**doc**" },
                    "additionalTextEdits": [{ "range": wire(text, 0, "été", enc), "newText": "x" }],
                }),
            );
            let at = find(text, 0, ";");
            let trigger = CompletionTrigger::Character('.');
            let mut list = block_on(s.client.completion(&abs(A), at, trigger)).unwrap();
            let sent = &s.fake.params("textDocument/completion")[0];
            assert_eq!(sent["position"], wire(text, 0, ";", enc)["start"]);
            assert_eq!(sent["context"], json!({ "triggerKind": 2, "triggerCharacter": "." }));

            assert!(list.incomplete);
            assert_eq!(list.items.len(), 3, "l'élément sans libellé est ignoré");
            let word = span(text, 0, "cha");
            let first = &list.items[0];
            assert_eq!((first.insert, first.replace), (word, word));
            assert_eq!((first.new_text.as_str(), first.snippet), ("chars()", true));
            assert_eq!(first.kind, CompletionKind::Method);
            assert_eq!(first.commit_characters, ["("]);
            let second = &list.items[1];
            assert_eq!((second.insert, second.replace), (span(text, 0, "ch"), word));
            assert!(second.deprecated && !second.snippet);
            // Sans plage : le mot déjà tapé.
            assert_eq!((list.items[2].insert, list.items[2].new_text.as_str()), (word, "chat"));

            block_on(s.client.resolve_completion(&mut list.items[0])).unwrap();
            assert_eq!(s.fake.params("completionItem/resolve")[0]["data"], 7);
            let first = &list.items[0];
            assert_eq!(first.documentation, Some(Markup::Markdown("**doc**".into())));
            assert_eq!(first.additional_edits, [edit(span(text, 0, "été"), "x")]);
        },
    );
}

#[test]
fn hover_signature_and_highlights() {
    let text = "f(\"🦀é\", été);";
    let caps = json!({
        "hoverProvider": true, "signatureHelpProvider": { "triggerCharacters": ["("] },
        "documentHighlightProvider": {},
    });
    in_both(caps, text, |s, enc| {
        let at = find(text, 0, "été");
        s.fake.result(
            "textDocument/hover",
            json!({ "contents": [{ "language": "rust", "value": "fn f()" }, "texte", ""],
                    "range": wire(text, 0, "été", enc) }),
        );
        let hover = block_on(s.client.hover(&abs(A), at)).unwrap().unwrap();
        assert_eq!(hover.range, Some(span(text, 0, "été")));
        let code = Markup::Markdown("```rust\nfn f()\n```".into());
        assert_eq!(hover.contents, [code, Markup::Markdown("texte".into())]);
        s.fake.result(
            "textDocument/hover",
            json!({ "contents": { "kind": "plaintext", "value": "" } }),
        );
        assert_eq!(block_on(s.client.hover(&abs(A), at)).unwrap(), None);

        // Décalages du libellé : toujours en UTF-16.
        s.fake.result(
            "textDocument/signatureHelp",
            json!({ "activeParameter": 1, "signatures": [{
                "label": "f(é: 🦀, b: u8)",
                "parameters": [{ "label": [2, 7] }, { "label": "b: u8" }, { "label": "absent" }],
            }] }),
        );
        let help = block_on(s.client.signature_help(&abs(A), at)).unwrap().unwrap();
        let signature = &help.signatures[help.active];
        let labels: Vec<_> = signature.parameters.iter().map(|p| p.label.clone()).collect();
        assert_eq!(&signature.label[labels[0].clone().unwrap()], "é: 🦀");
        assert_eq!(&signature.label[labels[1].clone().unwrap()], "b: u8");
        assert_eq!((labels[2].clone(), help.active_parameter), (None, 1));
        assert_eq!(s.client.signature_triggers().0, ["("]);

        s.fake.result(
            "textDocument/documentHighlight",
            json!([{ "range": wire(text, 0, "été", enc), "kind": 3 }]),
        );
        let found = block_on(s.client.document_highlights(&abs(A), at)).unwrap();
        assert_eq!(
            (found[0].range, found[0].kind),
            (span(text, 0, "été"), HighlightKind::Write)
        );
    });
}

#[test]
fn locations_reach_open_closed_and_unknown_files() {
    let text = "/* 🦀 */ appel();";
    let other = "\n/* é🦀 */ fn appel() {}";
    let caps = json!({ "definitionProvider": true, "referencesProvider": true });
    in_both(caps, text, |s, enc| {
        s.editor.files.lock().unwrap().insert(abs(B), other.into());
        s.fake.result(
            "textDocument/definition",
            json!([{
                "targetUri": uri(B), "targetRange": wire(other, 1, "fn appel() {}", enc),
                "targetSelectionRange": wire(other, 1, "appel", enc),
                "originSelectionRange": wire(text, 0, "appel", enc),
            }, { "targetUri": "jdt://contents/X.class", "targetRange": wire(text, 0, "appel", enc) }]),
        );
        let at = find(text, 0, "appel");
        let found = block_on(s.client.goto(Goto::Definition, &abs(A), at)).unwrap();
        let definition = Location {
            path: abs(B),
            range: span(other, 1, "appel"),
            origin: Some(span(text, 0, "appel")),
        };
        assert_eq!(found, [definition]);

        s.fake.result(
            "textDocument/references",
            json!([
                { "uri": uri(A), "range": wire(text, 0, "appel", enc) },
                { "uri": uri("/projet/absent.rs"), "range": wire("ab", 0, "b", enc) },
            ]),
        );
        let found = block_on(s.client.references(&abs(A), at, true)).unwrap();
        assert_eq!(found[0].range, span(text, 0, "appel"));
        assert_eq!(found[1].range, span("ab", 0, "b"));
        let sent = &s.fake.params("textDocument/references")[0];
        assert_eq!(sent["context"]["includeDeclaration"], true);

        // Capacité absente : rien n'est demandé.
        assert!(
            block_on(s.client.goto(Goto::Declaration, &abs(A), at))
                .unwrap()
                .is_empty()
        );
        assert!(s.fake.params("textDocument/declaration").is_empty());
        // Réponse unique, hors tableau.
        s.fake.result(
            "textDocument/definition",
            json!({ "uri": uri(A), "range": wire(text, 0, "appel", enc) }),
        );
        assert_eq!(block_on(s.client.goto(Goto::Definition, &abs(A), at)).unwrap().len(), 1);
    });
}

#[test]
fn answers_refer_to_the_text_of_the_request() {
    let text = "é été";
    let s = ready(
        json!({ "hoverProvider": true, "documentFormattingProvider": true, "textDocumentSync": 2 }),
        Encoding::Utf16,
        text,
    );
    for method in ["textDocument/hover", "textDocument/formatting"] {
        s.fake.reply(method, Reply::Silence);
    }
    let (hover, format) = (s.client.clone(), s.client.clone());
    let hover = spawn(async move { hover.hover(&abs(A), Position::new(0, 3)).await });
    let options = FormatOptions {
        tab_size: 4,
        insert_spaces: true,
    };
    let format = spawn(async move { format.format(&abs(A), options).await });
    s.fake.wait_for("textDocument/hover", 1);
    s.fake.wait_for("textDocument/formatting", 1);
    s.client.replace(&abs(A), "");
    for m in s.fake.all().iter().filter(|m| m["id"].is_number()) {
        let result = match m["method"].as_str().unwrap() {
            "textDocument/hover" => json!({ "contents": "x", "range": wire(text, 0, "été", Encoding::Utf16) }),
            _ => json!([]),
        };
        s.fake.say(json!({ "jsonrpc": "2.0", "id": m["id"], "result": result }));
    }
    assert_eq!(
        block_on(hover).unwrap().unwrap().unwrap().range,
        Some(span(text, 0, "été"))
    );
    assert_eq!(block_on(format).unwrap(), Err(RpcError::Stale));
}

#[test]
fn symbols_of_document_and_project() {
    let text = "/* 🦀 */ struct Été { x: u8 }";
    let caps = json!({ "documentSymbolProvider": true, "workspaceSymbolProvider": true });
    in_both(caps, text, |s, enc| {
        s.fake.result(
            "textDocument/documentSymbol",
            json!([
                { "name": "Été", "kind": 23, "range": wire(text, 0, "struct Été { x: u8 }", enc),
                  "selectionRange": wire(text, 0, "Été", enc),
                  "children": [{ "name": "x", "kind": 8, "range": wire(text, 0, "x: u8", enc),
                                 "selectionRange": wire(text, 0, "x", enc) }] },
                { "name": "plat", "kind": 12, "containerName": "Été",
                  "location": { "uri": uri(A), "range": wire(text, 0, "u8", enc) } },
            ]),
        );
        let found = block_on(s.client.document_symbols(&abs(A))).unwrap();
        assert_eq!(found[0].selection, span(text, 0, "Été"));
        assert_eq!(found[0].kind, SymbolKind::Struct);
        assert_eq!(found[0].children[0].range, span(text, 0, "x: u8"));
        assert_eq!(found[1].container.as_deref(), Some("Été"));
        assert_eq!(found[1].selection, span(text, 0, "u8"));

        s.fake.result(
            "workspace/symbol",
            json!([
                { "name": "Été", "kind": 23, "location": { "uri": uri(A), "range": wire(text, 0, "Été", enc) } },
                { "name": "sans plage", "kind": 5, "location": { "uri": uri(B) } },
            ]),
        );
        let found = block_on(s.client.workspace_symbols("été")).unwrap();
        assert_eq!(found[0].range, Some(span(text, 0, "Été")));
        assert_eq!((found[1].path.clone(), found[1].range), (abs(B), None));
    });
}

#[test]
fn rename_covers_several_files() {
    let text = "/* 🦀 */ mod b; b::été();";
    let other = "/* é */ pub fn été() {}";
    let caps = json!({ "renameProvider": { "prepareProvider": true } });
    in_both(caps, text, |s, enc| {
        s.editor.files.lock().unwrap().insert(abs(B), other.into());
        let at = find(text, 0, "été");
        s.fake.result("textDocument/prepareRename", wire(text, 0, "été", enc));
        let target = block_on(s.client.prepare_rename(&abs(A), at)).unwrap();
        let range = span(text, 0, "été");
        assert_eq!(
            target,
            RenameTarget::At {
                range,
                text: "été".into()
            }
        );
        s.fake
            .reply("textDocument/prepareRename", Reply::Error(-32602, "rien à renommer"));
        let refused = block_on(s.client.prepare_rename(&abs(A), at)).unwrap();
        assert_eq!(refused, RenameTarget::Refused(Some("rien à renommer".into())));
        s.fake
            .result("textDocument/prepareRename", json!({ "defaultBehavior": true }));
        assert_eq!(
            block_on(s.client.prepare_rename(&abs(A), at)).unwrap(),
            RenameTarget::Unknown
        );

        // Le fichier est renommé avant d'être édité sous son nouveau nom.
        s.fake.result(
            "textDocument/rename",
            json!({ "changes": { uri(A): [] }, "documentChanges": [
                { "textDocument": { "uri": uri(A), "version": 1 },
                  "edits": [{ "range": wire(text, 0, "été", enc), "newText": "hiver" }] },
                { "kind": "rename", "oldUri": uri(B), "newUri": uri("/projet/src/c.rs") },
                { "textDocument": { "uri": uri("/projet/src/c.rs"), "version": null },
                  "edits": [{ "range": wire(other, 0, "été", enc), "newText": "hiver" }] },
            ] }),
        );
        let found = block_on(s.client.rename(&abs(A), at, "hiver")).unwrap();
        assert_eq!(s.fake.params("textDocument/rename")[0]["newName"], "hiver");
        assert_eq!(found.steps.len(), 3);
        assert!(found.reaches_beyond(&abs(A)));
        let FileEdit::Edit { edits, .. } = &found.steps[2] else {
            panic!("{found:?}")
        };
        let renamed = apply_edits(&super::super::Text::new(other), edits).unwrap();
        assert_eq!(renamed, "/* é */ pub fn hiver() {}");
        assert!(s.client.is_current(&found));
        s.client.replace(&abs(A), "autre");
        assert!(!s.client.is_current(&found));
    });
}

#[test]
fn renamed_files_are_announced() {
    let caps = json!({ "workspace": { "fileOperations": { "willRename": {}, "didRename": {} } } });
    let s = ready(caps, Encoding::Utf16, "");
    let renames = [(abs(A), abs(B))];
    s.fake.result(
        "workspace/willRenameFiles",
        json!({ "changes": { uri(A): [{ "range": wire("x", 0, "x", Encoding::Utf16), "newText": "y" }] } }),
    );
    assert_eq!(block_on(s.client.will_rename_files(&renames)).unwrap().steps.len(), 1);
    s.client.did_rename_files(&renames);
    let files = json!({ "files": [{ "oldUri": uri(A), "newUri": uri(B) }] });
    assert_eq!(s.fake.wait_for("workspace/didRenameFiles", 1), [files]);
}

#[test]
fn formatting_whole_and_range() {
    let text = "let  é=\"🦀\" ;";
    let caps = json!({ "documentFormattingProvider": true, "documentRangeFormattingProvider": true });
    in_both(caps, text, |s, enc| {
        let options = FormatOptions {
            tab_size: 2,
            insert_spaces: true,
        };
        let edits = json!([
            { "range": wire(text, 0, "  ", enc), "newText": " " },
            { "range": wire(text, 0, "=", enc), "newText": " = " },
            { "range": wire(text, 0, " ;", enc), "newText": ";" },
        ]);
        s.fake.result("textDocument/formatting", edits.clone());
        s.fake.result("textDocument/rangeFormatting", edits);
        let whole = block_on(s.client.format(&abs(A), options)).unwrap();
        let document = s.client.target(&abs(A)).unwrap().text;
        assert_eq!(apply_edits(&document, &whole).unwrap(), "let é = \"🦀\";");
        let sent = &s.fake.params("textDocument/formatting")[0]["options"];
        assert_eq!(*sent, json!({ "tabSize": 2, "insertSpaces": true }));
        let part = span(text, 0, "\"🦀\" ;");
        assert_eq!(block_on(s.client.format_range(&abs(A), part, options)).unwrap(), whole);
        let sent = &s.fake.params("textDocument/rangeFormatting")[0]["range"];
        assert_eq!(*sent, wire(text, 0, "\"🦀\" ;", enc));
    });
}

#[test]
fn code_actions_are_resolved_previewed_and_applied() {
    let text = "/* 🦀 */ étè();";
    let caps = json!({
        "codeActionProvider": { "resolveProvider": true }, "executeCommandProvider": { "commands": ["fix"] },
    });
    in_both(caps, text, |s, enc| {
        let problem = json!({ "range": wire(text, 0, "étè", enc), "message": "inconnu", "data": { "id": 9 } });
        s.fake.notify(
            "textDocument/publishDiagnostics",
            json!({ "uri": uri(A), "diagnostics": [problem] }),
        );
        let fix = json!([{ "range": wire(text, 0, "étè", enc), "newText": "été" }]);
        s.fake.result(
            "textDocument/codeAction",
            json!([
                { "title": "Commande", "command": "fix", "arguments": [1] },
                { "title": "Corriger", "kind": "quickfix", "isPreferred": true, "edit": { "changes": { uri(A): fix } },
                  "command": { "title": "", "command": "fix", "arguments": [2] } },
                { "title": "Plus tard", "data": 5 },
                { "title": "Impossible", "disabled": { "reason": "non" } },
            ]),
        );
        s.fake.result(
            "codeAction/resolve",
            json!({ "title": "Plus tard", "edit": { "documentChanges": [
                { "kind": "create", "uri": uri(B), "options": { "ignoreIfExists": true } },
            ] } }),
        );
        let range = span(text, 0, "étè");
        let mut actions = block_on(s.client.code_actions(&abs(A), range, Some("quickfix"))).unwrap();
        let context = &s.fake.params("textDocument/codeAction")[0]["context"];
        assert_eq!(context["diagnostics"], json!([problem]), "renvoyé tel que reçu");
        assert_eq!(context["only"], json!(["quickfix"]));
        assert_eq!(actions[3].disabled.as_deref(), Some("non"));
        assert!(actions[1].preferred && actions[2].edit.is_none());

        let later = actions.remove(2);
        let fix = actions.remove(1);
        let command = actions.remove(0);
        assert!(block_on(s.client.apply_code_action(&abs(A), command)).unwrap());
        assert!(block_on(s.client.apply_code_action(&abs(A), fix.clone())).unwrap());
        // Un autre fichier est touché : aperçu, que l'utilisateur refuse.
        s.editor.refuse.store(true, Ordering::Release);
        assert!(!block_on(s.client.apply_code_action(&abs(A), later)).unwrap());
        let ran = s.fake.params("workspace/executeCommand");
        assert_eq!(
            ran.iter().map(|p| p["arguments"][0].clone()).collect::<Vec<_>>(),
            [1, 2]
        );
        {
            let edits = s.editor.edits.lock().unwrap();
            assert_eq!(edits.iter().map(|e| e.2).collect::<Vec<_>>(), [false, true]);
            let FileEdit::Edit { edits, .. } = &edits[0].0.steps[0] else {
                panic!()
            };
            assert_eq!(*edits, [edit(range, "été")]);
        }
        // Le document a bougé depuis : l'action tomberait à côté.
        s.client.replace(&abs(A), "autre");
        let late = block_on(s.client.apply_code_action(&abs(A), fix));
        assert_eq!(late, Err(RpcError::Stale));
    });
}

#[test]
fn code_lenses_are_resolved_on_demand() {
    let text = "/* é */ fn main() {}";
    in_both(
        json!({ "codeLensProvider": { "resolveProvider": true } }),
        text,
        |s, enc| {
            s.fake.result(
                "textDocument/codeLens",
                json!([{ "range": wire(text, 0, "main", enc), "data": 3 }]),
            );
            s.fake.result(
                "codeLens/resolve",
                json!({ "command": { "title": "2 références", "command": "refs", "arguments": [4] } }),
            );
            let mut lenses = block_on(s.client.code_lenses(&abs(A))).unwrap();
            assert_eq!(lenses[0].range, span(text, 0, "main"));
            assert_eq!(lenses[0].command, None);
            block_on(s.client.resolve_code_lens(&mut lenses[0])).unwrap();
            assert_eq!(s.fake.params("codeLens/resolve")[0]["data"], 3);
            let expected = Command {
                title: "2 références".into(),
                command: "refs".into(),
                arguments: vec![json!(4)],
            };
            assert_eq!(lenses[0].command, Some(expected));
            assert_eq!(
                s.fake.ask("r", "workspace/codeLens/refresh", Value::Null)["result"],
                Value::Null
            );
            assert!(s.editor.events().contains(&ClientEvent::RefreshCodeLenses));
        },
    );
}

#[test]
fn published_diagnostics_are_converted_even_for_closed_files() {
    let text = "/* 🦀 */ erreur";
    in_both(json!({}), text, |s, enc| {
        s.editor.files.lock().unwrap().insert(abs(B), text.into());
        let publish = |path: &str, diagnostics: Value| {
            s.fake.notify(
                "textDocument/publishDiagnostics",
                json!({ "uri": uri(path), "diagnostics": diagnostics }),
            );
        };
        let found = json!([{
            "range": wire(text, 0, "erreur", enc), "severity": 2, "code": 42, "source": "rustc", "message": "é",
            "tags": [1], "codeDescription": { "href": "https://exemple.fr" },
        }]);
        publish(A, found.clone());
        publish(B, found);
        assert_eq!(s.client.problems().len(), 2);
        for path in [A, B] {
            let d = &s.client.diagnostics(&abs(path))[0];
            assert_eq!(d.range, span(text, 0, "erreur"));
            assert_eq!((d.severity, d.code.as_deref()), (Severity::Warning, Some("42")));
            assert_eq!(d.code_link.as_deref(), Some("https://exemple.fr"));
            assert!(d.unnecessary && !d.deprecated);
        }
        publish(A, json!([]));
        assert_eq!(s.client.problems().len(), 1);
        let last = s.editor.events().pop().unwrap();
        assert_eq!(
            last,
            ClientEvent::Diagnostics {
                path: abs(A),
                list: vec![]
            }
        );
    });
}

#[test]
fn pulled_diagnostics_do_not_replace_published_ones() {
    let text = "é x";
    let caps = json!({ "diagnosticProvider": { "identifier": "ra" }, "textDocumentSync": 2 });
    let (fake, editor) = (Fake::new(caps), Arc::new(Editor::default()));
    let report = |message: &str| {
        json!({ "kind": "full", "resultId": message, "items": [
            { "range": wire(text, 0, "x", Encoding::Utf16), "message": message },
        ] })
    };
    fake.result("textDocument/diagnostic", report("un"));
    let docs = Documents::default();
    let client = LanguageClient::new(
        language("rust").unwrap(),
        abs("/projet"),
        editor.clone(),
        docs,
        options(),
    );
    client.open(&abs(A), Document::new("rust", text));
    block_on(client.start(Arc::new(fake.clone())));
    let messages = || -> Vec<String> { client.diagnostics(&abs(A)).into_iter().map(|d| d.message).collect() };
    wait("premier rapport", || messages() == ["un"]);
    assert_eq!(client.diagnostics(&abs(A))[0].range, span(text, 0, "x"));

    let pushed = json!([{ "range": wire(text, 0, "x", Encoding::Utf16), "message": "cargo" }]);
    fake.notify(
        "textDocument/publishDiagnostics",
        json!({ "uri": uri(A), "diagnostics": pushed }),
    );
    assert_eq!(messages(), ["cargo", "un"]);

    // Le serveur demande de les relire ; « inchangé » garde les précédents.
    fake.result(
        "textDocument/diagnostic",
        json!({ "kind": "unchanged", "resultId": "un" }),
    );
    fake.ask("d", "workspace/diagnostic/refresh", Value::Null);
    let asked = fake.wait_for("textDocument/diagnostic", 2);
    assert_eq!(
        (&asked[1]["identifier"], &asked[1]["previousResultId"]),
        (&json!("ra"), &json!("un"))
    );
    assert!(asked[0].get("previousResultId").is_none());
    // Une frappe aussi.
    fake.result("textDocument/diagnostic", report("deux"));
    let end = Position::new(0, 4);
    client.change(&abs(A), &[edit(Range::new(end, end), " ")]);
    wait("rapport après la frappe", || messages() == ["cargo", "deux"]);
}

#[test]
fn the_server_requests_are_answered() {
    let text = "/* 🦀 */ x";
    let s = ready(json!({}), Encoding::Utf16, text);
    let ask = |id: &str, method: &str, params: Value| s.fake.ask(id, method, params)["result"].clone();
    let items = json!({ "items": [{ "section": "a" }, { "section": "b" }] });
    assert_eq!(ask("1", "workspace/configuration", items), json!([{}, {}]));
    assert_eq!(
        ask("2", "workspace/workspaceFolders", Value::Null)[0]["uri"],
        uri("/projet")
    );

    let range = wire(text, 0, "x", Encoding::Utf16);
    let shown = json!({ "uri": uri(A), "selection": range });
    assert_eq!(ask("3", "window/showDocument", shown)["success"], true);
    let open = ClientEvent::OpenAt {
        path: abs(A),
        range: Some(span(text, 0, "x")),
    };
    assert!(s.editor.events().contains(&open));
    let external = json!({ "uri": "https://exemple.fr", "external": true });
    assert_eq!(ask("4", "window/showDocument", external)["success"], false);

    let change = |version: i32| {
        json!({ "label": "Renommer", "edit": { "documentChanges": [
            { "textDocument": { "uri": uri(A), "version": version }, "edits": [{ "range": range, "newText": "y" }] },
        ] } })
    };
    assert_eq!(ask("5", "workspace/applyEdit", change(1))["applied"], true);
    assert_eq!(
        ask("6", "workspace/applyEdit", change(9))["applied"],
        false,
        "version périmée"
    );
    let edits = s.editor.edits.lock().unwrap();
    assert_eq!((edits.len(), edits[0].1.as_str(), edits[0].2), (1, "Renommer", false));
}

#[test]
fn watched_files_follow_registrations() {
    let s = ready(json!({}), Encoding::Utf16, "");
    let changed = [
        (abs("/projet/Cargo.toml"), true),
        (abs("/projet/src/z.rs"), false),
        (abs(A), true),
        (abs("/projet/notes.txt"), true),
    ];
    s.client.files_changed(&changed);
    let registration = json!({ "registrations": [{ "id": "w", "method": "workspace/didChangeWatchedFiles",
        "registerOptions": { "watchers": [{ "globPattern": "**/*.rs" }, { "globPattern": "**/Cargo.{toml,lock}" }] } }] });
    s.fake.ask("1", "client/registerCapability", registration);
    s.client.files_changed(&changed);
    let sent = s.fake.wait_for("workspace/didChangeWatchedFiles", 1);
    // Ni le fichier ouvert dans l'éditeur, ni celui que personne ne suit.
    let expected = json!({ "changes": [
        { "uri": uri("/projet/Cargo.toml"), "type": 2 }, { "uri": uri("/projet/src/z.rs"), "type": 3 },
    ] });
    assert_eq!(sent, [expected]);
    s.fake.ask(
        "2",
        "client/unregisterCapability",
        json!({ "unregisterations": [{ "id": "w" }] }),
    );
    s.client.files_changed(&changed);
    s.fake.ask("3", "workspace/workspaceFolders", Value::Null);
    assert_eq!(s.fake.params("workspace/didChangeWatchedFiles").len(), 1);
}

#[test]
fn progress_and_messages_are_shown() {
    let s = ready(json!({}), Encoding::Utf16, "");
    let progress = |token: i32, value: Value| {
        s.fake.notify("$/progress", json!({ "token": token, "value": value }));
        s.client.status().progress
    };
    let begin = json!({ "kind": "begin", "title": "Indexation" });
    assert_eq!(progress(1, begin).as_deref(), Some("Indexation"));
    let report = json!({ "kind": "report", "message": "serde", "percentage": 40 });
    assert_eq!(progress(1, report).as_deref(), Some("Indexation · serde 40 %"));
    assert_eq!(
        progress(2, json!({ "kind": "begin", "title": "cargo" })).as_deref(),
        Some("cargo")
    );
    let end = json!({ "kind": "end" });
    assert_eq!(progress(2, end.clone()).as_deref(), Some("Indexation · serde 40 %"));
    assert_eq!(progress(1, end), None);

    for (kind, message) in [(1, "grave"), (3, "détail")] {
        s.fake
            .notify("window/showMessage", json!({ "type": kind, "message": message }));
    }
    let events = s.editor.events();
    assert!(events.contains(&ClientEvent::Notify("Rust : grave".into())));
    assert!(!events.contains(&ClientEvent::Notify("Rust : détail".into())));
    assert!(s.editor.logs().contains("détail"));
}

#[test]
fn failures_are_explained() {
    // Le serveur refuse l'initialisation.
    let start = |fake: &Arc<Fake>| {
        let editor = Arc::new(Editor::default());
        let docs = Documents::default();
        let client = LanguageClient::new(language("rust").unwrap(), abs("/projet"), editor, docs, options());
        block_on(client.start(Arc::new(fake.clone())));
        client
    };
    let fake = Fake::new(json!({}));
    fake.reply("initialize", Reply::Error(-32603, "projet illisible"));
    let client = start(&fake);
    assert_eq!(client.status().state, ClientState::Error);
    let reason = client.status().reason.unwrap();
    assert_eq!(reason, StatusReason::InitFailed("projet illisible".into()));
    assert!(fake.stopped.load(Ordering::Acquire));

    // Une requête refusée est notée au journal ; le serveur qui s'arrête efface ses diagnostics.
    let s = ready(json!({ "hoverProvider": true }), Encoding::Utf16, "");
    s.fake.reply("textDocument/hover", Reply::Error(-32603, "panique"));
    assert!(block_on(s.client.hover(&abs(A), Position::default())).is_err());
    assert!(s.editor.logs().contains("textDocument/hover : panique"));
    s.fake.crash();
    assert_eq!(s.client.status().reason, Some(StatusReason::Exited(Some(101))));
    assert!(s.editor.events().contains(&ClientEvent::DiagnosticsCleared));
    assert_eq!(block_on(s.client.hover(&abs(A), Position::default())).unwrap(), None);
}

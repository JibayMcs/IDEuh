//! L'éditeur, les refactorisations et le panneau Problèmes devant un serveur factice, sans
//! affichage. Le serveur tient sa propre copie des documents : elle doit rester celle de l'éditeur.
//!
//! Sans [`FakeServer::install`], un test n'a aucun serveur : ceux de la machine ne sont jamais
//! lancés, sauf par le test ignoré du bas.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{App, Entity, Global, TestAppContext, VisualTestContext};
use gpui_component::input::EditorState;
use ideuh_core::core::StreamSink;
use ideuh_core::error::Result;
use ideuh_core::lsp::LspEvent;
use ideuh_core::lsp_client::client::{Launched, Launcher};
use ideuh_core::lsp_client::jsonrpc::{BoxFuture, Transport};
use ideuh_core::lsp_client::manager::Backend;
use ideuh_core::lsp_client::uri::path_to_uri;
use ideuh_core::platform::Slash;
use ideuh_core::refactor::Plan;
use ideuh_core::settings::{Analysis, AnalysisMode, LspLanguage};
use ideuh_core::toolchain::LANGUAGES;
use serde_json::{Value, json};

use super::*;
use crate::editor::{EditorView, Layer};
use crate::ui::search::tests::{Project, open_in_editor, open_project, wait};

struct TestBackend(Arc<dyn Backend>);

impl Global for TestBackend {}

pub fn backend(cx: &App) -> Arc<dyn Backend> {
    match cx.try_global::<TestBackend>() {
        Some(backend) => backend.0.clone(),
        None => Arc::new(NoServer),
    }
}

/// Analyse désactivée, et rien à installer.
struct NoServer;

impl Launcher for NoServer {
    fn launch(&self, _: &Path, _: &str, _: StreamSink<LspEvent>) -> BoxFuture<Result<Launched>> {
        unreachable!("analyse désactivée")
    }
}

impl Backend for NoServer {
    fn analysis(&self) -> Analysis {
        Analysis {
            mode: AnalysisMode::Off,
            ..Default::default()
        }
    }

    fn language_settings(&self, _: &str) -> LspLanguage {
        LspLanguage::default()
    }

    fn available(&self) -> Vec<&'static str> {
        LANGUAGES.iter().map(|language| language.id).collect()
    }
}

#[derive(Default)]
struct Fake {
    replies: Mutex<HashMap<&'static str, Value>>,
    received: Mutex<Vec<Value>>,
    documents: Mutex<HashMap<String, String>>,
    events: Mutex<Option<StreamSink<LspEvent>>>,
}

#[derive(Clone, Default)]
struct FakeServer(Arc<Fake>);

impl FakeServer {
    /// Sert le Rust des projets ouverts ensuite dans ce test.
    fn install(cx: &mut TestAppContext) -> Self {
        let server = Self::default();
        cx.update(|cx| cx.set_global(TestBackend(Arc::new(server.clone()))));
        server
    }

    fn reply(&self, method: &'static str, result: Value) {
        self.0.replies.lock().unwrap().insert(method, result);
    }

    fn say(&self, message: Value) {
        let events = self.0.events.lock().unwrap().clone();
        let _ = events
            .expect("serveur lancé")
            .send(LspEvent::Message(message.to_string()));
    }

    fn diagnose(&self, path: &Path, diagnostics: Value) {
        self.say(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": path_to_uri(path), "diagnostics": diagnostics },
        }));
    }

    fn received(&self, method: &str) -> Vec<Value> {
        let received = self.0.received.lock().unwrap();
        let found = received.iter().filter(|m| m["method"] == method);
        found.map(|m| m["params"].clone()).collect()
    }

    fn document(&self, path: &Path) -> Option<String> {
        let documents = self.0.documents.lock().unwrap();
        documents.get(&path_to_uri(path)).cloned()
    }

    fn follow(&self, method: &str, params: &Value) {
        let mut documents = self.0.documents.lock().unwrap();
        let document = &params["textDocument"];
        let uri = document["uri"].as_str().unwrap_or_default().to_string();
        match method {
            "textDocument/didOpen" => {
                documents.insert(uri, document["text"].as_str().unwrap().into());
            }
            "textDocument/didClose" => {
                documents.remove(&uri);
            }
            "textDocument/didChange" => {
                let text = documents.get_mut(&uri).expect("document ouvert");
                for change in params["contentChanges"].as_array().unwrap() {
                    let new = change["text"].as_str().unwrap();
                    let Some(range) = change.get("range") else {
                        *text = new.into();
                        continue;
                    };
                    let mut units: Vec<u16> = text.encode_utf16().collect();
                    let at = |p: &Value| {
                        let before = text.split_inclusive('\n');
                        let before = before.take(p["line"].as_u64().unwrap() as usize);
                        let before: usize = before.map(|line| line.encode_utf16().count()).sum();
                        before + p["character"].as_u64().unwrap() as usize
                    };
                    let range = at(&range["start"])..at(&range["end"]);
                    units.splice(range, new.encode_utf16());
                    *text = String::from_utf16(&units).unwrap();
                }
            }
            _ => {}
        }
    }
}

impl Transport for FakeServer {
    fn send(&self, message: &str) -> Result<()> {
        let message: Value = serde_json::from_str(message).unwrap();
        let method = message["method"].as_str().unwrap_or_default().to_string();
        self.follow(&method, &message["params"]);
        self.0.received.lock().unwrap().push(message.clone());
        if let Some(id) = message.get("id").filter(|_| !method.is_empty()) {
            let replies = self.0.replies.lock().unwrap();
            let result = match method.as_str() {
                "initialize" => json!({ "capabilities": {
                    "textDocumentSync": { "openClose": true, "change": 2, "save": true },
                    "completionProvider": { "triggerCharacters": ["."], "resolveProvider": true },
                    "hoverProvider": true,
                    "definitionProvider": true,
                    "documentFormattingProvider": true,
                    "codeActionProvider": true,
                    "renameProvider": { "prepareProvider": true },
                    "workspace": { "fileOperations": { "willRename": {}, "didRename": {} } },
                } }),
                method => replies.get(method).cloned().unwrap_or_default(),
            };
            drop(replies);
            self.say(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        }
        Ok(())
    }

    fn stop(&self) {}
}

impl Launcher for FakeServer {
    fn launch(
        &self,
        _: &Path,
        _: &str,
        events: StreamSink<LspEvent>,
    ) -> BoxFuture<Result<Launched>> {
        *self.0.events.lock().unwrap() = Some(events);
        let transport = Arc::new(self.clone());
        Box::pin(async move {
            Ok(Launched {
                transport,
                server: "factice".into(),
                managed: true,
                initialization_options: Value::Null,
            })
        })
    }
}

impl Backend for FakeServer {
    fn analysis(&self) -> Analysis {
        Analysis::default()
    }

    fn language_settings(&self, _: &str) -> LspLanguage {
        LspLanguage::default()
    }

    fn available(&self) -> Vec<&'static str> {
        vec!["rust"]
    }
}

/// Plage d'une ligne, en unités UTF-16.
fn range(line: u32, start: u32, end: u32) -> Value {
    json!({
        "start": { "line": line, "character": start },
        "end": { "line": line, "character": end },
    })
}

struct Bench {
    project: Project,
    editor: Entity<EditorView>,
    lsp: Entity<LspProject>,
}

impl Bench {
    /// Ouvre un projet, affiche `shown` et attend son serveur.
    fn open<'a>(
        files: &[(&str, &str)],
        shown: &str,
        cx: &'a mut TestAppContext,
    ) -> (Self, &'a mut VisualTestContext) {
        let (project, cx) = open_project(cx, files);
        let editor = project.view.read_with(cx, |view, _| view.editor().clone());
        let lsp = editor.read_with(cx, |editor, _| editor.lsp().clone());
        let bench = Self {
            project,
            editor,
            lsp,
        };
        wait(cx, "serveurs prêts", |cx| {
            bench
                .lsp
                .read_with(cx, |lsp, _| lsp.servers.is_some().then_some(()))
        });
        open_in_editor(&bench.project, shown, cx);
        let path = bench.at(shown);
        wait(cx, "serveur démarré", |cx| {
            bench
                .lsp
                .read_with(cx, |lsp, _| lsp.client_for(&path).map(|_| ()))
        });
        (bench, cx)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.project.root.join(name)
    }

    fn state(&self, cx: &mut VisualTestContext) -> Entity<EditorState> {
        self.editor
            .read_with(cx, |editor, _| editor.active_state().unwrap().clone())
    }

    fn text(&self, name: &str, cx: &mut VisualTestContext) -> String {
        self.editor.read_with(cx, |editor, cx| {
            let state = editor.state(&self.at(name)).expect("fichier ouvert");
            state.read(cx).text().to_string()
        })
    }

    fn go_to(&self, line: u32, column: u32, cx: &mut VisualTestContext) {
        self.editor.update_in(cx, |editor, window, cx| {
            editor.go_to(line, column, window, cx)
        });
        cx.run_until_parked();
    }

    /// Ligne et colonne du curseur, à partir de 1, la colonne en caractères.
    fn cursor(&self, cx: &mut VisualTestContext) -> (u32, u32) {
        let state = self.state(cx);
        let at = state.read_with(cx, |state, _| state.cursor_position());
        (at.line + 1, at.character + 1)
    }

    fn wait_text(&self, name: &str, expected: &str, cx: &mut VisualTestContext) {
        wait(cx, expected, |cx| {
            (self.text(name, cx) == expected).then_some(())
        });
    }
}

const MAIN: &str = "fn main() {\n    let été = \"🦀\"; dou\n}\n";

#[gpui::test]
fn documents_follow_and_completions_bring_their_import(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN), ("notes.md", "a\n")], "main.rs", cx);
    let main = bench.at("main.rs");
    assert_eq!(server.document(&main).as_deref(), Some(MAIN));

    // « dou » va de la colonne 20 à 23, en unités UTF-16.
    let item = |label: &str, sort: &str| {
        json!({
            "label": label,
            "sortText": sort,
            "textEdit": { "range": range(1, 20, 24), "newText": label },
        })
    };
    server.reply(
        "textDocument/completion",
        json!([
            item("undoubled", "0"),
            item("doubt", "2"),
            item("double", "1"),
            item("été", "0")
        ]),
    );
    // L'import n'arrive que dans le complément.
    let mut complete = item("double", "1");
    complete["additionalTextEdits"] = json!([
        { "range": range(0, 0, 0), "newText": "use calcul::double;\n" },
    ]);
    server.reply("completionItem/resolve", complete);
    bench.go_to(2, 24, cx);
    cx.simulate_input("b");
    let asked = wait(cx, "complétion demandée", |_| {
        server.received("textDocument/completion").pop()
    });
    // La frappe est arrivée avant la demande.
    assert_eq!(asked["position"], json!({ "line": 1, "character": 24 }));
    assert_eq!(server.document(&main).unwrap(), MAIN.replace("dou", "doub"));
    let expected = MAIN.replace("dou", "double");
    let expected = format!("use calcul::double;\n{expected}");
    let state = bench.state(cx);
    let shown = wait(cx, "propositions", |cx| {
        state.read_with(cx, |state, _| {
            let menu = state.completion_menu_state();
            let labels = menu.items.iter().map(|item| item.label.clone());
            menu.open.then(|| labels.collect::<Vec<_>>())
        })
    });
    // Celles qui commencent par « doub » d'abord, puis l'ordre du serveur ; « été » est écarté.
    assert_eq!(shown, ["double", "doubt", "undoubled"]);
    cx.simulate_keystrokes("enter");
    bench.wait_text("main.rs", &expected, cx);

    // Annulation, retour, onglet fermé : le serveur a toujours le texte de l'éditeur.
    cx.simulate_keystrokes("ctrl-z");
    let undone = bench.text("main.rs", cx);
    assert_ne!(undone, expected);
    wait(cx, "annulation transmise", |_| {
        (server.document(&main)? == undone).then_some(())
    });
    cx.simulate_keystrokes("ctrl-s");
    wait(cx, "enregistrement annoncé", |_| {
        server.received("textDocument/didSave").pop()
    });
    bench
        .editor
        .update_in(cx, |editor, window, cx| editor.close_file(window, cx));
    wait(cx, "fermeture annoncée", |_| {
        server.document(&main).is_none().then_some(())
    });
}

#[gpui::test]
fn diagnostics_are_listed_marked_and_follow_the_text(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN), ("lib.rs", "é x\n")], "main.rs", cx);
    let (main, lib) = (bench.at("main.rs"), bench.at("lib.rs"));
    server.diagnose(
        &main,
        json!([
            { "range": range(1, 20, 23), "severity": 1, "message": "inconnu", "code": "E0425", "source": "rustc" },
            { "range": range(1, 8, 11), "severity": 2, "message": "inutile" },
        ]),
    );
    server.diagnose(
        &lib,
        json!([{ "range": range(0, 2, 3), "severity": 2, "message": "x\nsuite" }]),
    );
    wait(cx, "diagnostics", |cx| {
        let counts = bench.lsp.read_with(cx, |lsp, _| lsp.counts());
        (counts
            == Counts {
                errors: 1,
                warnings: 2,
                infos: 0,
            })
        .then_some(())
    });
    cx.run_until_parked();
    let lines = |cx: &mut VisualTestContext| {
        bench.editor.read_with(cx, |editor, _| {
            let marks = editor.marks(&main, Layer::Diagnostics);
            marks.iter().map(|mark| mark.line).collect::<Vec<_>>()
        })
    };
    let underlined = |cx: &mut VisualTestContext| {
        let state = bench.state(cx);
        state.update(cx, |state, _| {
            let shown = state.diagnostics_mut().unwrap();
            let mut found: Vec<_> = shown
                .iter()
                .map(|d| (d.range.clone(), d.message.to_string()))
                .collect();
            found.sort_by_key(|(range, _)| range.start);
            found
        })
    };
    // Octets du texte, où qu'il soit descendu.
    let expected = |cx: &mut VisualTestContext| {
        let text = bench.text("main.rs", cx);
        [("été", "inutile"), ("dou", "inconnu")].map(|(word, message)| {
            let start = text.find(word).unwrap();
            (start..start + word.len(), message.to_string())
        })
    };
    assert_eq!(underlined(cx), expected(cx));
    assert_eq!(lines(cx), [2]);
    // Une ligne de plus au-dessus : tout descend, sans attendre le serveur.
    bench.go_to(1, 1, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(bench.text("main.rs", cx).starts_with('\n'));
    assert_eq!(underlined(cx), expected(cx));
    assert_eq!(lines(cx), [3]);

    server.diagnose(&main, json!([]));
    wait(cx, "diagnostics retirés", |cx| {
        lines(cx).is_empty().then_some(())
    });
    assert!(underlined(cx).is_empty());
}

#[gpui::test]
fn f12_opens_the_definition_and_format_is_one_step(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let lib = "// é\n/* é */ fn double() {}\n";
    let (bench, cx) = Bench::open(&[("main.rs", MAIN), ("lib.rs", lib)], "main.rs", cx);
    server.reply(
        "textDocument/definition",
        json!([{ "uri": path_to_uri(&bench.at("lib.rs")), "range": range(1, 11, 17) }]),
    );
    bench.go_to(2, 23, cx);
    cx.simulate_keystrokes("f12");
    let lib_path = bench.at("lib.rs");
    wait(cx, "définition ouverte", |cx| {
        bench.editor.read_with(cx, |editor, _| {
            (editor.path() == Some(&*lib_path) && editor.active_state().is_some()).then_some(())
        })
    });
    cx.run_until_parked();
    assert_eq!(bench.cursor(cx), (2, 12));

    server.reply(
        "textDocument/formatting",
        json!([
            { "range": range(0, 2, 3), "newText": "  " },
            { "range": range(1, 18, 18), "newText": " " },
        ]),
    );
    cx.simulate_keystrokes("alt-shift-f");
    bench.wait_text("lib.rs", "//  é\n/* é */ fn double( ) {}\n", cx);
    assert_eq!(bench.cursor(cx), (2, 12));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(bench.text("lib.rs", cx), lib);
}

#[gpui::test]
fn the_server_renames_here_or_after_a_preview(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let source = "fn été() {}\nfn b() { été(); été(); }\n";
    let (bench, cx) = Bench::open(&[("main.rs", source), ("lib.rs", "été\n")], "main.rs", cx);
    let refactor = bench
        .project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    let rename = |name: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("f2");
        let input = wait(cx, "nouveau nom demandé", |cx| {
            refactor.read_with(cx, |view, _| view.name_input().cloned())
        });
        assert_eq!(input.read_with(cx, |i, _| i.value()), "été");
        input.update_in(cx, |input, window, cx| {
            input.set_value(name.to_string(), window, cx)
        });
        cx.simulate_keystrokes("enter");
    };
    let edits = |new: &str| {
        let edit = |range| json!({ "range": range, "newText": new });
        json!([
            edit(range(0, 3, 6)),
            edit(range(1, 9, 12)),
            edit(range(1, 16, 19))
        ])
    };
    let (main, lib) = (bench.at("main.rs"), bench.at("lib.rs"));
    server.reply(
        "textDocument/prepareRename",
        json!({ "range": range(1, 16, 19), "placeholder": "été" }),
    );
    server.reply(
        "textDocument/rename",
        json!({ "changes": { path_to_uri(&main): edits("hiver") } }),
    );
    // Dans la dernière occurrence : le curseur y reste.
    bench.go_to(2, 18, cx);
    rename("hiver", cx);
    bench.wait_text("main.rs", &source.replace("été", "hiver"), cx);
    assert!(!refactor.read_with(cx, |view, _| view.is_open()));
    assert_eq!(bench.cursor(cx), (2, 21));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(bench.text("main.rs", cx), source);

    // Un autre fichier est touché : aperçu.
    server.reply(
        "textDocument/rename",
        json!({ "changes": {
            path_to_uri(&main): edits("hiver"),
            path_to_uri(&lib): [{ "range": range(0, 0, 3), "newText": "hiver" }],
        } }),
    );
    rename("hiver", cx);
    let files = wait(cx, "aperçu", |cx| {
        refactor.read_with(cx, |view, _| view.plan().map(Plan::touched_paths))
    });
    assert_eq!(files.len(), 2);
    assert_eq!(bench.text("main.rs", cx), source);
    cx.simulate_keystrokes("ctrl-enter");
    bench.wait_text("main.rs", &source.replace("été", "hiver"), cx);
    wait(cx, "autre fichier écrit", |_| {
        (std::fs::read_to_string(&lib).unwrap() == "hiver\n").then_some(())
    });
    wait(cx, "aperçu fermé", |cx| {
        refactor.read_with(cx, |view, _| (!view.is_open()).then_some(()))
    });

    // Le serveur refuse : rien n'est demandé.
    server.reply("textDocument/prepareRename", Value::Null);
    cx.simulate_keystrokes("f2");
    wait(cx, "refus", |cx| {
        cx.run_until_parked();
        (server.received("textDocument/prepareRename").len() == 3).then_some(())
    });
    cx.run_until_parked();
    assert!(!refactor.read_with(cx, |view, _| view.is_open()));
}

#[gpui::test]
fn a_quick_fix_is_applied(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", "été x\n")], "main.rs", cx);
    let edit = json!({ "changes": {
        path_to_uri(&bench.at("main.rs")): [{ "range": range(0, 4, 5), "newText": "y" }],
    } });
    server.reply(
        "textDocument/codeAction",
        json!([
            { "title": "Autre", "edit": { "changes": {} } },
            { "title": "Remplacer x", "isPreferred": true, "edit": edit },
        ]),
    );
    bench.go_to(1, 5, cx);
    cx.simulate_keystrokes("ctrl-.");
    let state = bench.state(cx);
    let shown = wait(cx, "correctifs", |cx| {
        state.read_with(cx, |state, _| {
            let menu = state.code_action_menu_state();
            let titles = menu.items.iter().map(|item| item.action.title.clone());
            menu.open.then(|| titles.collect::<Vec<_>>())
        })
    });
    // Le conseillé vient en premier.
    assert_eq!(shown, ["Remplacer x", "Autre"]);
    cx.simulate_keystrokes("enter");
    bench.wait_text("main.rs", "été y\n", cx);
}

/// Vrais serveurs gérés par IDEuh, s'ils sont installés :
///
/// ```sh
/// cargo test --lib real_servers -- --ignored --nocapture
/// ```
#[gpui::test]
#[ignore = "lance les vrais serveurs de langage"]
fn real_servers_answer(cx: &mut TestAppContext) {
    use ideuh_core::core::AppPaths;
    use ideuh_core::lsp_client::CoreBackend;
    use ideuh_core::settings::{Settings, SettingsState};

    let base = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.security.bypass_permissions = true;
    let paths = AppPaths::under(base.path());
    let (core, _requests) = app::core(paths, SettingsState::new(settings));
    let real = Arc::new(CoreBackend::new(core, WorkspaceId::from("essai")));
    println!("installés : {:?}", real.available());
    cx.update(|cx| cx.set_global(TestBackend(real)));

    let manifest = "[package]\nname = \"essai\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    let rust = "mod calcul;\nfn main() {\n    let été = \"🦀\"; println!(\"{été}{}\", calcul::double(21));\n  let x: u8 = \"\";\n}\n";
    let calcul = "/// Le double.\npub fn double(x: u32) -> u32 {\n    x * 2\n}\n";
    let ts = "import { double } from \"./calcul\";\nconst été = \"🦀\"; console.log(été, double(21));\n  const x: number = \"\";\n";
    let ts_calcul = "/** Le double. */\nexport function double(x: number) {\n  return x * 2;\n}\n";
    let (project, cx) = open_project(
        cx,
        &[
            ("Cargo.toml", manifest),
            ("src/main.rs", rust),
            ("src/calcul.rs", calcul),
            (
                "tsconfig.json",
                "{ \"compilerOptions\": { \"strict\": true } }\n",
            ),
            ("web/main.ts", ts),
            ("web/calcul.ts", ts_calcul),
        ],
    );
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let lsp = editor.read_with(cx, |editor, _| editor.lsp().clone());
    let bench = Bench {
        project,
        editor,
        lsp,
    };
    let refactor = bench
        .project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    for (shown, other, line, column) in [
        ("src/main.rs", "src/calcul.rs", 3, 51),
        ("web/main.ts", "web/calcul.ts", 2, 37),
    ] {
        open_in_editor(&bench.project, shown, cx);
        let (path, other_path) = (bench.at(shown), bench.at(other));
        // L'erreur de type du fichier : le serveur a fini de l'analyser.
        long(cx, "diagnostics", |cx| {
            bench.lsp.read_with(cx, |lsp, _| {
                let mut found = lsp.diagnostics(&path);
                let error = found.find(|d| d.severity == Severity::Error)?;
                println!("{shown} : {:?} {}", error.range, error.message);
                Some(())
            })
        });
        let client = bench
            .lsp
            .read_with(cx, |lsp, _| lsp.client_for(&path).unwrap());
        println!("{shown} : {:?}", client.status());

        bench.go_to(line, column, cx);
        let state = bench.state(cx);
        let offset = state.read_with(cx, |state, _| state.cursor());
        let hover = state.update_in(cx, |state, window, cx| {
            let provider = state.lsp_mut().hover_provider.clone().unwrap();
            provider.hover(&state.text().clone(), offset, window, cx)
        });
        let hover = long_task(cx, hover).unwrap().expect("survol");
        println!("{shown} : {hover:?}");
        assert!(format!("{hover:?}").contains("Le double"), "{hover:?}");

        let completions = state.update_in(cx, |state, window, cx| {
            let provider = state.lsp_mut().completion_provider.clone().unwrap();
            let context = lsp_types::CompletionContext {
                trigger_kind: lsp_types::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            };
            provider.completions(&state.text().clone(), offset, context, window, cx)
        });
        let Ok(lsp_types::CompletionResponse::Array(items)) = long_task(cx, completions) else {
            panic!("complétion");
        };
        println!(
            "{shown} : {} propositions, {:?}",
            items.len(),
            items.first()
        );
        assert!(items.iter().any(|item| item.label.starts_with("double")));

        cx.simulate_keystrokes("f12");
        long(cx, "définition", |cx| {
            bench.editor.read_with(cx, |editor, _| {
                (editor.path() == Some(&*other_path) && editor.active_state().is_some())
                    .then_some(())
            })
        });
        cx.run_until_parked();
        println!("{shown} : définition en {:?}", bench.cursor(cx));
        assert_eq!(bench.cursor(cx).0, 2);

        // Renommer depuis la définition touche les deux fichiers.
        cx.simulate_keystrokes("f2");
        let input = long(cx, "nouveau nom", |cx| {
            refactor.read_with(cx, |view, _| view.name_input().cloned())
        });
        input.update_in(cx, |input, window, cx| {
            input.set_value("deux_fois", window, cx)
        });
        cx.simulate_keystrokes("enter");
        long(cx, "aperçu", |cx| {
            refactor.read_with(cx, |view, _| {
                (view.plan()?.touched_paths().len() == 2).then_some(())
            })
        });
        cx.simulate_keystrokes("ctrl-enter");
        long(cx, "renommé", |cx| {
            let both = [shown, other].map(|name| bench.text(name, cx));
            both.iter()
                .all(|text| text.contains("deux_fois(") || text.contains("deux_fois }"))
                .then_some(())
        });

        // Une ligne est mal indentée.
        open_in_editor(&bench.project, shown, cx);
        let before = bench.text(shown, cx);
        cx.simulate_keystrokes("alt-shift-f");
        long(cx, "formaté", |cx| {
            (bench.text(shown, cx) != before).then_some(())
        });
        println!("{shown} :\n{}", bench.text(shown, cx));
    }
}

/// Comme [`wait`], pour ce qui dépend de l'analyse d'un vrai projet.
fn long<T>(
    cx: &mut VisualTestContext,
    what: &str,
    mut check: impl FnMut(&mut VisualTestContext) -> Option<T>,
) -> T {
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        cx.run_until_parked();
        if let Some(value) = check(cx) {
            return value;
        }
        assert!(std::time::Instant::now() < limit, "jamais arrivé : {what}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn long_task<T: 'static>(cx: &mut VisualTestContext, task: Task<T>) -> T {
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let filled = slot.clone();
    cx.update(|_, cx| {
        cx.spawn(async move |_| {
            filled.replace(Some(task.await));
        })
        .detach();
    });
    long(cx, "réponse", |_| slot.take())
}

/// Renommer un fichier demande aux serveurs les imports à suivre : montrés avant, faits avec le
/// déplacement, et rien ne bouge si l'aperçu est refermé.
#[gpui::test]
fn renaming_a_file_updates_its_imports(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let files = [("main.rs", "mod vieux;\n"), ("vieux.rs", "// a\n")];
    let (bench, cx) = Bench::open(&files, "main.rs", cx);
    let (main, old, new) = (
        bench.at("main.rs"),
        bench.at("vieux.rs"),
        bench.at("neuf.rs"),
    );
    let mut edit = json!({ "changes": {} });
    edit["changes"][path_to_uri(&main)] = json!([{ "range": range(0, 4, 9), "newText": "neuf" }]);
    server.reply("workspace/willRenameFiles", edit);
    let view = &bench.project.view;
    let (explorer, refactor) = view.read_with(cx, |view, _| {
        (view.explorer().clone(), view.refactor().clone())
    });
    let rename = |cx: &mut VisualTestContext| {
        explorer.update(cx, |tree, cx| {
            tree.rename(old.slash(), "neuf.rs".into(), cx)
        });
        wait(cx, "aperçu", |cx| {
            refactor.read_with(cx, |view, _| view.plan().map(|_| ()))
        });
    };

    rename(cx);
    let asked = &server.received("workspace/willRenameFiles")[0]["files"][0];
    assert_eq!(asked["oldUri"], path_to_uri(&old));
    assert_eq!(asked["newUri"], path_to_uri(&new));
    cx.simulate_keystrokes("escape");
    assert!(!refactor.read_with(cx, |view, _| view.is_open()));
    assert!(old.is_file() && !new.exists());
    assert_eq!(bench.text("main.rs", cx), "mod vieux;\n");
    assert!(server.received("workspace/didRenameFiles").is_empty());

    rename(cx);
    refactor.update_in(cx, |view, window, cx| view.apply(window, cx));
    bench.wait_text("main.rs", "mod neuf;\n", cx);
    wait(cx, "serveur prévenu", |_| {
        server.received("workspace/didRenameFiles").pop()
    });
    assert!(new.is_file() && !old.exists());

    // Annuler remet le fichier à sa place, et le serveur le sait.
    refactor.update_in(cx, |view, window, cx| view.undo(window, cx));
    bench.wait_text("main.rs", "mod vieux;\n", cx);
    wait(cx, "retour annoncé", |_| {
        (server.received("workspace/didRenameFiles").len() == 2).then_some(())
    });
    assert!(old.is_file() && !new.exists());
}

/// Les compteurs sont tenus à jour sans relire les diagnostics, et la version ne change qu'avec
/// eux.
#[gpui::test]
fn problems_are_counted_as_they_change(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN), ("lib.rs", "x\n")], "main.rs", cx);
    let version =
        |cx: &mut VisualTestContext| bench.lsp.read_with(cx, |lsp, _| lsp.problems_version());
    let problem =
        |severity: u32| json!({ "range": range(0, 0, 1), "severity": severity, "message": "x" });
    let expect = |errors, warnings, infos, cx: &mut VisualTestContext| {
        let expected = Counts {
            errors,
            warnings,
            infos,
        };
        wait(cx, "compteurs", |cx| {
            let counts = bench.lsp.read_with(cx, |lsp, _| lsp.counts());
            (counts == expected).then_some(())
        });
    };
    let (main, lib) = (bench.at("main.rs"), bench.at("lib.rs"));
    server.diagnose(&main, json!([problem(1), problem(2), problem(2)]));
    server.diagnose(&lib, json!([problem(1), problem(4)]));
    expect(2, 2, 1, cx);
    let before = version(cx);
    server.diagnose(&main, json!([problem(2)]));
    expect(1, 1, 1, cx);
    assert_eq!(version(cx), before + 1);
    // L'état et le journal d'un serveur n'y changent rien.
    bench.lsp.update(cx, |lsp, cx| {
        let event = ClientEvent::Log("ligne".into());
        let language = "rust".to_string();
        lsp.receive(Message::Event { language, event }, cx);
    });
    assert_eq!(version(cx), before + 1);
    server.diagnose(&main, json!([]));
    server.diagnose(&lib, json!([]));
    expect(0, 0, 0, cx);
}

/// Seuls les diagnostics proches des lignes affichées sont soulignés ; le défilement amène les
/// autres.
#[gpui::test]
fn only_the_problems_around_the_shown_lines_are_underlined(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let content = "let x = 1;\n".repeat(3_000);
    let (bench, cx) = Bench::open(&[("main.rs", &content)], "main.rs", cx);
    let main = bench.at("main.rs");
    let problems: Vec<Value> = (0..3_000)
        .map(|line| json!({ "range": range(line, 4, 5), "severity": 2, "message": "x" }))
        .collect();
    server.diagnose(&main, json!(problems));
    let lines = |cx: &mut VisualTestContext| {
        let state = bench.state(cx);
        state.update(cx, |state, _| {
            let text = state.text().clone();
            let shown = state.diagnostics_mut().unwrap().iter();
            let mut lines: Vec<usize> = shown
                .map(|d| gpui_component::input::RopeExt::offset_to_point(&text, d.range.start).row)
                .collect();
            lines.sort();
            lines
        })
    };
    wait(cx, "soulignés", |cx| (!lines(cx).is_empty()).then_some(()));
    let shown = lines(cx);
    assert!(shown[0] == 0 && shown.len() < 600, "{}", shown.len());
    // Une frappe les efface dans le composant : ils sont reposés au même endroit.
    cx.simulate_input("a");
    cx.run_until_parked();
    assert_eq!(lines(cx), shown);
    bench.go_to(2_500, 1, cx);
    wait(cx, "défilement suivi", |cx| {
        lines(cx).contains(&2_499).then_some(())
    });
    assert!(lines(cx).len() < 600 && !lines(cx).contains(&1_000));
}

/// Désinstallation depuis les réglages : le serveur s'arrête avant que ses fichiers partent.
#[gpui::test]
fn the_server_stops_before_it_is_uninstalled(cx: &mut TestAppContext) {
    let _server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN)], "main.rs", cx);
    let main = bench.at("main.rs");
    let client = |cx: &mut VisualTestContext| {
        bench
            .lsp
            .read_with(cx, |lsp, _| lsp.client_for(&main).is_some())
    };
    let (stopping, stopped) = smol::channel::bounded::<()>(1);
    let state = cx.update(|_, cx| crate::app::state(cx));
    state.update(cx, |_, cx| {
        cx.emit(ToolchainChange::Removing("rust", stopping))
    });
    wait(cx, "arrêt terminé", |_| stopped.is_closed().then_some(()));
    assert!(!client(cx));
    // Toujours disponible pour ce faux serveur : il repart.
    state.update(cx, |_, cx| cx.emit(ToolchainChange::Changed("rust")));
    wait(cx, "serveur relancé", |cx| client(cx).then_some(()));
}

/// Un langage sans serveur n'est pas « sans problème » ; « Plus tard » écarte la proposition, qui
/// se retrouve, sans que rien ne soit installé.
#[gpui::test]
fn a_missing_server_is_told_apart_and_offered_again(cx: &mut TestAppContext) {
    FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN), ("a.php", "x\n")], "main.rs", cx);
    let (main, php) = (bench.at("main.rs"), bench.at("a.php"));
    let mode = AnalysisMode::OnDemand;
    let health = |path: &PathBuf, cx: &mut VisualTestContext| {
        bench
            .lsp
            .read_with(cx, |lsp, _| lsp.health(Some(path), mode))
    };
    wait(cx, "analyse prête", |cx| {
        matches!(health(&main, cx), Health::Ready(_)).then_some(())
    });
    assert!(matches!(health(&php, cx), Health::Missing(l) if l.id == "php"));

    let offered =
        |cx: &mut VisualTestContext| bench.lsp.read_with(cx, |lsp, _| lsp.offer(&php).is_some());
    assert!(offered(cx));
    bench.lsp.update(cx, |lsp, cx| lsp.dismiss_offer("php", cx));
    assert!(!offered(cx));
    assert!(matches!(health(&php, cx), Health::Missing(_)));
    bench.lsp.update(cx, |lsp, cx| lsp.restore_offer("php", cx));
    assert!(offered(cx));
    bench.lsp.read_with(cx, |lsp, _| {
        assert!(lsp.installing("php").is_none());
    });
}

/// Un serveur prêt qui annonce son travail montre « Analyse en cours », pas un démarrage.
#[gpui::test]
fn a_ready_server_at_work_is_told_apart_from_a_start(cx: &mut TestAppContext) {
    let server = FakeServer::install(cx);
    let (bench, cx) = Bench::open(&[("main.rs", MAIN)], "main.rs", cx);
    let main = bench.at("main.rs");
    let health = |cx: &mut VisualTestContext| {
        bench
            .lsp
            .read_with(cx, |lsp, _| lsp.health(Some(&main), AnalysisMode::OnDemand))
    };
    wait(cx, "analyse prête", |cx| {
        matches!(health(cx), Health::Ready(_)).then_some(())
    });
    let progress = |value: Value| {
        server.say(json!({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": { "token": "index", "value": value },
        }));
    };
    progress(json!({ "kind": "begin", "title": "Indexing" }));
    let working = wait(cx, "travail annoncé", |cx| {
        Some(health(cx)).filter(|health| matches!(health, Health::Analyzing(_)))
    });
    cx.update(|_, cx| {
        let (_, _, title, detail) = crate::ui::problems::describe(&working, cx);
        assert_eq!(title, crate::ui::i18n::t("problems.state.analyzingTitle"));
        assert_eq!(detail, "Indexing");
    });
    // Pas de bandeau au-dessus d'une liste déjà remplie.
    assert!(crate::ui::problems::answering(&working));
    progress(json!({ "kind": "end" }));
    wait(cx, "travail fini", |cx| {
        matches!(health(cx), Health::Ready(_)).then_some(())
    });
}

//! Le gestionnaire : choix, démarrage à la demande, veille, relance.

use super::super::client::ClientState;
use super::super::manager::{Backend, LanguageServers, StartReason, language_for};
use super::super::position::{Position, Range, TextEdit};
use super::*;
use crate::core::executor::block_on;
use crate::settings::{Analysis, AnalysisMode, LspLanguage};

const RS: &str = "/projet/a.rs";

/// Un nouveau serveur factice à chaque lancement.
struct Factory {
    analysis: Mutex<Analysis>,
    settings: Mutex<HashMap<String, LspLanguage>>,
    available: Mutex<Vec<&'static str>>,
    launched: Mutex<Vec<(String, Arc<Fake>)>>,
    /// Les prochains serveurs ne répondent pas à `shutdown`.
    slow_stop: AtomicBool,
}

impl Factory {
    fn launched(&self, language: &str) -> Vec<Arc<Fake>> {
        let all = self.launched.lock().unwrap();
        all.iter()
            .filter(|(l, _)| l == language)
            .map(|(_, f)| f.clone())
            .collect()
    }
}

impl Launcher for Factory {
    fn launch(&self, root: &Path, language: &str, events: StreamSink<LspEvent>) -> BoxFuture<Result<Launched>> {
        let fake = Fake::new(json!({ "textDocumentSync": 2, "workspaceSymbolProvider": true }));
        if self.slow_stop.load(Ordering::Acquire) {
            fake.reply("shutdown", Reply::Silence);
        }
        fake.result(
            "workspace/symbol",
            json!([{ "name": language, "kind": 12, "location": { "uri": uri(RS) } }]),
        );
        self.launched.lock().unwrap().push((language.into(), fake.clone()));
        fake.launch(root, language, events)
    }
}

impl Backend for Factory {
    fn analysis(&self) -> Analysis {
        self.analysis.lock().unwrap().clone()
    }
    fn language_settings(&self, id: &str) -> LspLanguage {
        self.settings.lock().unwrap().get(id).cloned().unwrap_or_default()
    }
    fn available(&self) -> Vec<&'static str> {
        self.available.lock().unwrap().clone()
    }
}

fn servers(mode: AnalysisMode) -> (LanguageServers, Arc<Factory>, Arc<Editor>) {
    let factory = Arc::new(Factory {
        analysis: Mutex::new(Analysis {
            mode,
            ..Analysis::default()
        }),
        settings: Default::default(),
        available: Mutex::new(vec!["rust", "typescript"]),
        launched: Default::default(),
        slow_stop: AtomicBool::new(false),
    });
    let editor = Arc::new(Editor::default());
    let servers = LanguageServers::new(abs("/projet"), factory.clone(), editor.clone(), options());
    block_on(servers.start());
    (servers, factory, editor)
}

#[track_caller]
fn wait_ready(servers: &LanguageServers, language: &str) {
    wait("serveur prêt", || servers.client_for_language(language).is_some());
}

#[test]
fn the_language_chooses_the_server() {
    assert_eq!(language_for("javascript").unwrap().id, "typescript");
    assert!(language_for("markdown").is_none());
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    servers.open(&abs(RS), "rust", "", true);
    servers.open(&abs("/projet/a.jsx"), "javascript", "", true);
    servers.open(&abs("/projet/a.php"), "php", "", true);
    servers.open(&abs("/projet/a.md"), "markdown", "", true);
    wait_ready(&servers, "rust");
    wait_ready(&servers, "typescript");
    let ts = &factory.launched("typescript")[0];
    let opened = ts.wait_for("textDocument/didOpen", 1);
    assert_eq!(opened.len(), 1, "chaque serveur ne reçoit que ses documents");
    assert_eq!(opened[0]["textDocument"]["languageId"], "javascriptreact");
    // PHP n'est pas installé : à proposer, jusqu'au refus.
    assert!(factory.launched("php").is_empty());
    assert_eq!(servers.offer_for("php").unwrap().id, "php");
    assert!(servers.offer_for("rust").is_none());
    servers.dismiss_offer("php");
    assert!(servers.offer_for("php").is_none());

    assert_eq!(servers.client_for(&abs(RS)).unwrap().language().id, "rust");
    let mut found = block_on(servers.search_symbols("x"));
    found.sort_by_key(|(id, _)| *id);
    let found: Vec<_> = found.iter().map(|(id, s)| (*id, s.name.as_str())).collect();
    assert_eq!(found, [("rust", "rust"), ("typescript", "typescript")]);
}

#[test]
fn servers_start_according_to_the_mode() {
    let (servers, factory, editor) = servers(AnalysisMode::OnDemand);
    // Session restaurée : rien ne démarre avant une interaction.
    servers.open(&abs(RS), "rust", "un", false);
    assert!(factory.launched("rust").is_empty());
    servers.activate("rust", StartReason::Other("clic".into()));
    wait_ready(&servers, "rust");
    assert!(editor.logs().contains("Démarrage du serveur : clic"));

    let set_mode = |mode| {
        factory.analysis.lock().unwrap().mode = mode;
        servers.settings_changed();
    };
    set_mode(AnalysisMode::Off);
    let last = || match editor
        .events()
        .into_iter()
        .rfind(|e| matches!(e, ClientEvent::Status(_)))
    {
        Some(ClientEvent::Status(s)) => s,
        _ => unreachable!(),
    };
    wait("arrêt", || last().state == ClientState::Stopped);
    assert_eq!(last().reason.unwrap().to_string(), "Analyse désactivée");
    servers.activate("rust", StartReason::FileInteraction);
    assert_eq!(factory.launched("rust").len(), 1);
    // En automatique, les documents déjà ouverts suffisent.
    set_mode(AnalysisMode::Auto);
    wait_ready(&servers, "rust");
    servers.open(&abs("/projet/a.ts"), "typescript", "", false);
    wait_ready(&servers, "typescript");
}

#[test]
fn a_restarted_server_gets_the_current_text() {
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    let path = abs(RS);
    let insert = |text: &str| {
        let start = Range::new(Position::new(0, 0), Position::new(0, 0));
        servers.change(
            &path,
            &[TextEdit {
                range: start,
                new_text: text.into(),
            }],
        );
    };
    servers.open(&path, "rust", "é", false);
    insert("🦀");
    servers.activate("rust", StartReason::FileInteraction);
    wait_ready(&servers, "rust");
    insert("ù");
    let first = factory.launched("rust").remove(0);
    first.wait_for("textDocument/didChange", 1);
    assert_eq!(first.document(RS).unwrap(), "ù🦀é");

    block_on(servers.restart("rust"));
    assert!(first.stopped.load(Ordering::Acquire));
    insert("à");
    wait_ready(&servers, "rust");
    let second = factory.launched("rust").remove(1);
    // Ouvert avec ou sans la dernière frappe selon l'instant ; à jour dans les deux cas.
    wait("texte à jour", || second.document(RS).as_deref() == Some("àù🦀é"));
    // Le même texte rouvert ne change rien, un autre remplace.
    servers.open(&path, "rust", "neuf", false);
    wait("texte remplacé", || second.document(RS).as_deref() == Some("neuf"));
    servers.close(&path);
    wait("document fermé", || second.document(RS).is_none());
    assert!(servers.client_for(&path).is_none());
    // Plus aucun document : redémarrer se contente d'arrêter.
    block_on(servers.restart("rust"));
    assert_eq!(factory.launched("rust").len(), 2);
}

#[test]
fn a_crashed_server_is_restarted_a_few_times() {
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    servers.open(&abs(RS), "rust", "", true);
    for count in 1..=4 {
        wait("lancement", || factory.launched("rust").len() == count);
        wait_ready(&servers, "rust");
        factory.launched("rust")[count - 1].crash();
    }
    // Quatrième panne : il reste arrêté, même au clic, jusqu'à une relance demandée.
    servers.activate("rust", StartReason::FileInteraction);
    assert!(servers.client_for_language("rust").is_none());
    assert_eq!(factory.launched("rust").len(), 4);
    block_on(servers.restart("rust"));
    wait_ready(&servers, "rust");
}

#[test]
fn a_start_during_a_stop_waits_for_it() {
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    factory.slow_stop.store(true, Ordering::Release);
    servers.open(&abs(RS), "rust", "", true);
    wait_ready(&servers, "rust");
    let first = factory.launched("rust").remove(0);
    let stopping = crate::core::executor::spawn({
        let servers = servers.clone();
        async move { servers.sleep("rust").await }
    });
    first.wait_for("shutdown", 1);
    servers.activate("rust", StartReason::FileInteraction);
    if !first.stopped.load(Ordering::Acquire) {
        assert_eq!(factory.launched("rust").len(), 1, "deux serveurs à la fois");
    }
    block_on(stopping).unwrap();
    wait("second serveur", || factory.launched("rust").len() == 2);
    wait_ready(&servers, "rust");
}

#[test]
fn idle_servers_go_to_sleep() {
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    servers.open(&abs(RS), "rust", "", true);
    wait_ready(&servers, "rust");
    let after = |minutes: u64| Instant::now() + Duration::from_secs(minutes * 60);
    servers.sleep_idle_at(after(14));
    assert!(servers.client_for_language("rust").is_some());
    servers.sleep_idle_at(after(16));
    wait("veille", || factory.launched("rust")[0].stopped.load(Ordering::Acquire));
    wait("retrait", || servers.client_for_language("rust").is_none());
    // 0 : jamais.
    servers.activate("rust", StartReason::FileInteraction);
    wait_ready(&servers, "rust");
    factory.analysis.lock().unwrap().idle_stop_minutes = 0;
    servers.sleep_idle_at(after(600));
    assert!(servers.client_for_language("rust").is_some());
}

#[test]
fn a_changed_server_setting_restarts_its_language() {
    let (servers, factory, _) = servers(AnalysisMode::OnDemand);
    servers.open(&abs(RS), "rust", "", true);
    servers.open(&abs("/projet/a.ts"), "typescript", "", true);
    wait_ready(&servers, "rust");
    wait_ready(&servers, "typescript");
    let system = LspLanguage {
        use_system: true,
        system_path: "/usr/bin/rust-analyzer".into(),
    };
    factory.settings.lock().unwrap().insert("rust".into(), system);
    servers.settings_changed();
    wait("relance", || factory.launched("rust").len() == 2);
    servers.settings_changed();
    wait_ready(&servers, "rust");
    assert_eq!(factory.launched("rust").len(), 2);
    assert_eq!(factory.launched("typescript").len(), 1);
}

#[test]
fn shutdown_stops_everything_for_good() {
    let (servers, factory, _) = servers(AnalysisMode::Auto);
    servers.open(&abs(RS), "rust", "", false);
    servers.open(&abs("/projet/a.ts"), "typescript", "", false);
    wait_ready(&servers, "rust");
    wait_ready(&servers, "typescript");
    block_on(servers.shutdown());
    for (_, fake) in factory.launched.lock().unwrap().iter() {
        assert!(fake.stopped.load(Ordering::Acquire));
    }
    servers.activate("rust", StartReason::Menu);
    assert_eq!(factory.launched.lock().unwrap().len(), 2);
}

//! Ce que le serveur demande ou annonce de lui-même.

use std::sync::Weak;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use super::client::{ClientEvent, Inner, LanguageClient, Progress};
use super::jsonrpc::{Answer, Incoming, RpcError};
use super::types::{is_set, list, sources_of_edit, string};
use super::uri::uri_to_path;

/// Réception des messages d'un serveur ; sans effet une fois son client abandonné.
pub(super) struct Handler(pub Weak<Inner>);

impl Handler {
    fn client(&self) -> Option<LanguageClient> {
        self.0.upgrade().map(LanguageClient)
    }
}

impl Incoming for Handler {
    fn request(&self, method: &str, params: Value) -> Answer {
        match self.client() {
            Some(client) => client.answer(method, params),
            None => Answer::Now(Err(RpcError::Closed)),
        }
    }

    fn notification(&self, method: &str, params: Value) {
        if let Some(client) = self.client() {
            client.notified(method, &params);
        }
    }

    fn log(&self, line: String) {
        if let Some(client) = self.client() {
            client.log(line);
        }
    }

    fn exit(&self, code: Option<i32>) {
        if let Some(client) = self.client() {
            client.exited(code);
        }
    }
}

impl LanguageClient {
    fn show(&self, params: &Value) {
        let message = params["message"].as_str().unwrap_or_default();
        self.emit(ClientEvent::Notify(format!("{} : {message}", self.language().name)));
    }

    fn notified(&self, method: &str, params: &Value) {
        match method {
            "textDocument/publishDiagnostics" => self.published(params),
            "window/showMessage" => {
                // Erreurs et avertissements ; le reste va au journal seulement.
                if params["type"].as_u64().is_some_and(|t| t <= 2) {
                    self.show(params);
                }
                self.log(params["message"].as_str().unwrap_or_default());
            }
            "window/logMessage" => self.log(params["message"].as_str().unwrap_or_default()),
            "$/progress" => self.progressed(params),
            // jdtls : état du démarrage (« Starting », « Ready »…).
            "language/status" => {
                let done = params["type"] == "Started" || params["type"] == "ServiceReady";
                let message = string(&params["message"]).filter(|_| !done);
                self.set_status(|s| s.progress = message);
            }
            _ => {}
        }
    }

    fn progressed(&self, params: &Value) {
        let (token, value) = (&params["token"], &params["value"]);
        self.update(|s| {
            let at = s.progress.iter().position(|p| p.token == *token);
            if value["kind"] == "end" {
                if let Some(i) = at {
                    s.progress.remove(i);
                }
            } else {
                let title = string(&value["title"]).or_else(|| at.map(|i| s.progress[i].title.clone()));
                let title = title.unwrap_or_default();
                let mut parts = vec![title.clone(), string(&value["message"]).unwrap_or_default()];
                parts.retain(|p| !p.is_empty());
                let mut text = parts.join(" · ");
                if let Some(percentage) = value["percentage"].as_f64() {
                    text.push_str(&format!(" {percentage:.0} %"));
                }
                let progress = Progress {
                    token: token.clone(),
                    title,
                    text,
                };
                match at {
                    Some(i) => s.progress[i] = progress,
                    None => s.progress.push(progress),
                }
            }
            s.status.progress = s.progress.last().map(|p| p.text.clone());
            Some(ClientEvent::Status(s.status.clone()))
        });
    }

    fn answer(&self, method: &str, params: Value) -> Answer {
        match method {
            // Aucun réglage propre à IDEuh : le serveur garde ses valeurs par défaut.
            "workspace/configuration" => {
                let empty = list(&params["items"]).iter().map(|_| json!({})).collect();
                Answer::Now(Ok(Value::Array(empty)))
            }
            "workspace/workspaceFolders" => Answer::Now(Ok(self.workspace_folders())),
            "window/workDoneProgress/create" => Answer::null(),
            "window/showMessageRequest" => {
                self.show(&params);
                Answer::null()
            }
            "window/showDocument" => self.show_document(params),
            "client/registerCapability" => {
                self.register(&params);
                Answer::null()
            }
            "client/unregisterCapability" => {
                // `unregisterations` : la faute est dans le protocole.
                for r in list(&params["unregisterations"]) {
                    self.update(|s| {
                        s.watchers.retain(|(id, _)| r["id"] != id.as_str());
                        None
                    });
                }
                Answer::null()
            }
            "workspace/diagnostic/refresh" => {
                self.pull_soon(Duration::ZERO);
                Answer::null()
            }
            "workspace/codeLens/refresh" => {
                self.emit(ClientEvent::RefreshCodeLenses);
                Answer::null()
            }
            "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh" => Answer::null(),
            "workspace/applyEdit" => self.apply_requested(params),
            _ => Answer::Now(Err(RpcError::method_not_found(method))),
        }
    }

    fn show_document(&self, params: Value) -> Answer {
        let path = params["uri"].as_str().and_then(uri_to_path);
        let Some(path) = path.filter(|_| params["external"] != true) else {
            return Answer::Now(Ok(json!({ "success": false })));
        };
        let client = self.clone();
        Answer::Later(Box::pin(async move {
            let range = if is_set(&params["selection"]) {
                let texts = client.texts(vec![(path.clone(), path.clone())]).await;
                texts.range(&path, &params["selection"])
            } else {
                None
            };
            client.emit(ClientEvent::OpenAt { path, range });
            Ok(json!({ "success": true }))
        }))
    }

    /// Seule la surveillance de fichiers s'inscrit en cours de route (voir les capacités).
    fn register(&self, params: &Value) {
        for r in list(&params["registrations"]) {
            if r["method"] != "workspace/didChangeWatchedFiles" {
                continue;
            }
            let id = r["id"].as_str().unwrap_or_default();
            let globs = list(&r["registerOptions"]["watchers"]).iter();
            let found: Vec<_> = globs
                .filter_map(|w| w["globPattern"].as_str().or(w["globPattern"]["pattern"].as_str()))
                .filter_map(|glob| Some((id.to_string(), glob_regex(glob)?)))
                .collect();
            self.update(|s| {
                s.watchers.extend(found);
                None
            });
        }
    }

    /// Édition demandée par le serveur (suite d'une commande choisie par l'utilisateur) : appliquée
    /// directement, annulable.
    fn apply_requested(&self, params: Value) -> Answer {
        let client = self.clone();
        Answer::Later(Box::pin(async move {
            let edit = &params["edit"];
            let edit = client.texts(sources_of_edit(edit)).await.workspace_edit(edit);
            if !client.is_current(&edit) {
                return Ok(json!({ "applied": false, "failureReason": RpcError::Stale.to_string() }));
            }
            let language = client.language();
            let title = string(&params["label"]).unwrap_or_else(|| language.name.to_string());
            let applied = client.host().apply_edit(language.id, edit, title, false).await;
            Ok(json!({ "applied": applied }))
        }))
    }
}

/// Glob LSP (`**` `*` `?` `{a,b}`), cherché à partir de n'importe quel dossier du chemin.
fn glob_regex(glob: &str) -> Option<Regex> {
    let mut re = String::from("(?:^|/)");
    let mut braces = 0;
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                re.push_str(".*");
                chars.next_if_eq(&'/');
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            '{' => {
                braces += 1;
                re.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                re.push(')');
            }
            ',' if braces > 0 => re.push('|'),
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    Regex::new(&format!("{re}$")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_like_the_protocol() {
        let is = |glob: &str, path: &str| glob_regex(glob).unwrap().is_match(path);
        assert!(is("**/*.rs", "/x/src/a.rs"));
        assert!(!is("**/*.rs", "/x/src/a.rsx"));
        assert!(is("**/{Cargo.toml,*.lock}", "/x/Cargo.lock"));
        assert!(!is("**/{Cargo.toml,*.lock}", "/x/Cargo.tomls"));
        assert!(is("/x/**/été+?.php", "/x/a/b/été+1.php"));
        assert!(!is("src/*.ts", "/x/src/sub/a.ts"));
        assert!(is("src/*.ts", "/x/src/a.ts"));
    }
}

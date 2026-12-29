//! Copie du localStorage de l'interface dans `local-storage.json`, dossier de données de
//! l'application : la version native ne peut pas relire le stockage de la webview.
//!
//! L'interface (`src/lib/localStoreMirror.ts`) envoie l'ensemble de ses clés `ideuh.*` après
//! ses écritures ; le fichier est un objet JSON `clé -> valeur`, les valeurs étant les chaînes
//! du localStorage telles quelles. Inventaire des clés : `tests/contracts/README.md`, section
//! « Données de l'interface ». La lecture typée ([`read`]) ne dépend que de serde.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::platform::Canonicalize;

pub const FILE: &str = "local-storage.json";
const PREFIX: &str = "ideuh.";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// Une modification à la fois : chacune relit le fichier avant de le réécrire.
static CHANGES: Mutex<()> = Mutex::new(());

pub async fn save(core: &Core, entries: BTreeMap<String, String>) -> Result<()> {
    let base = core.paths.data_dir()?.to_path_buf();
    blocking(move || write(&base.join(FILE), entries)).await
}

/// Écriture atomique : fichier temporaire du même dossier, puis renommage.
fn write(path: &Path, mut entries: BTreeMap<String, String>) -> Result<()> {
    entries.retain(|key, _| key.starts_with(PREFIX));
    let content = serde_json::to_string_pretty(&entries).map_err(|e| Error::msg(e.to_string()))?;
    if std::fs::read_to_string(path).is_ok_and(|c| c == content) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp: PathBuf = path.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    let result = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(content.as_bytes())?;
            f.sync_all()
        })
        .and_then(|()| crate::handoff::rename_retrying(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(result?)
}

/// Change une ou plusieurs clés du fichier sans toucher aux autres. Un fichier illisible n'est pas
/// écrasé.
fn change(path: &Path, edit: impl FnOnce(&mut BTreeMap<String, String>) -> Result<()>) -> Result<()> {
    let _alone = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut entries: BTreeMap<String, String> = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| Error::msg(format!("{} : {e}", path.display())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.into()),
    };
    edit(&mut entries)?;
    write(path, entries)
}

/// Réécrit les points d'arrêt d'un projet dans le fichier, sans toucher aux autres clés. Même
/// format que l'interface : `ideuh.breakpoints:<racine>` = `{ fichier: [lignes] }`, sans fichier
/// vide.
pub fn save_breakpoints(path: &Path, root: &str, lines: &BTreeMap<String, Vec<u32>>) -> Result<()> {
    let lines: BTreeMap<&String, &Vec<u32>> = lines.iter().filter(|(_, l)| !l.is_empty()).collect();
    let value = serde_json::to_string(&lines).map_err(|e| Error::msg(e.to_string()))?;
    change(path, |entries| {
        entries.insert(format!("{PREFIX}breakpoints:{root}"), value);
        Ok(())
    })
}

/// Brouillon de commit d'un dépôt ; `None` s'il n'y en a pas, ou s'il est illisible.
pub fn commit_draft(core: &Core, root: &str) -> Result<Option<CommitDraft>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|mut store| store.commit_drafts.remove(root)))
}

/// Enregistre le brouillon de commit d'un dépôt (`ideuh.commit:<racine>`), sans toucher aux autres
/// clés.
pub fn save_commit_draft(core: &Core, root: &str, draft: &CommitDraft) -> Result<()> {
    let value = serde_json::to_string(draft)?;
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}commit:{root}"), value);
        Ok(())
    })
}

/// Dépôt du panneau Git d'un projet (`""` : la racine) ; `None` s'il n'a jamais été choisi.
pub fn active_repo(core: &Core, root: &str) -> Result<Option<String>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|mut store| store.active_repo.remove(root)))
}

/// Enregistre le dépôt du panneau Git (`ideuh.activeRepo:<racine>`), sans toucher aux autres clés.
pub fn save_active_repo(core: &Core, root: &str, repo: &str) -> Result<()> {
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}activeRepo:{root}"), repo.to_string());
        Ok(())
    })
}

/// Configuration d'exécution choisie dans un projet ; `None` si aucune ne l'a été.
pub fn selected_run(core: &Core, root: &str) -> Result<Option<String>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|mut store| store.selected_run.remove(root)))
}

/// Enregistre la configuration d'exécution choisie (`ideuh.run:<racine>`), sans toucher aux autres
/// clés.
pub fn save_selected_run(core: &Core, root: &str, id: &str) -> Result<()> {
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}run:{root}"), id.to_string());
        Ok(())
    })
}

/// Commandes récentes de la palette, la dernière lancée d'abord : `catégorie: titre` pour celles de
/// la version Tauri, l'identifiant pour celles de la version native, dont les titres changent.
pub fn recent_commands(core: &Core) -> Result<Vec<String>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.map(|store| store.recent_commands).unwrap_or_default())
}

/// Enregistre les commandes récentes (`ideuh.recentCommands`), sans toucher aux autres clés.
pub fn save_recent_commands(core: &Core, recent: &[String]) -> Result<()> {
    let value = serde_json::to_string(recent)?;
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}recentCommands"), value);
        Ok(())
    })
}

/// Derniers fichiers ouverts d'un projet, le plus récent d'abord : chemins complets.
pub fn recent_files(core: &Core, root: &str) -> Result<Vec<String>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    let session = store.and_then(|mut store| store.sessions.remove(root));
    Ok(session.map(|session| session.recent_files).unwrap_or_default())
}

/// Enregistre les derniers fichiers ouverts dans la session d'un projet, le reste gardé tel quel.
pub fn save_recent_files(core: &Core, root: &str, recent: &[String]) -> Result<()> {
    change_session(&core.paths.data_dir()?.join(FILE), root, |session| {
        session.insert("recentFiles".into(), recent.into());
    })
}

/// Présentation des fichiers Markdown ; `None` si elle n'a jamais été choisie.
pub fn markdown_mode(core: &Core) -> Result<Option<MarkdownMode>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|store| store.markdown_mode))
}

/// Enregistre la présentation des fichiers Markdown (`ideuh.markdownMode`), sans toucher aux autres
/// clés.
pub fn save_markdown_mode(core: &Core, mode: MarkdownMode) -> Result<()> {
    let value = serde_json::to_value(mode)?;
    let word = value.as_str().unwrap_or_default().to_string();
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}markdownMode"), word);
        Ok(())
    })
}

/// Dernier modèle choisi pour le Planner sous Claude ; `None` s'il n'a jamais été choisi.
pub fn planner_model(core: &Core) -> Result<Option<String>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|store| store.planner_model))
}

/// Enregistre le modèle du Planner (`ideuh.plannerModel`), sans toucher aux autres clés.
pub fn save_planner_model(core: &Core, model: &str) -> Result<()> {
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        entries.insert(format!("{PREFIX}plannerModel"), model.to_string());
        Ok(())
    })
}

/// Filtre « seulement cette conversation » des modifications ; `None` s'il n'a jamais été choisi.
pub fn changes_filter(core: &Core) -> Result<Option<bool>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|store| store.changes_filter))
}

/// Enregistre le filtre des modifications (`ideuh.changesFilter`), sans toucher aux autres clés.
pub fn save_changes_filter(core: &Core, on: bool) -> Result<()> {
    change(&core.paths.data_dir()?.join(FILE), |entries| {
        let word = if on { "on" } else { "off" };
        entries.insert(format!("{PREFIX}changesFilter"), word.to_string());
        Ok(())
    })
}

/// Nombre de terminaux de la session d'un projet ; `None` si elle n'a jamais été enregistrée.
pub fn terminals(core: &Core, root: &str) -> Result<Option<u32>> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    Ok(store.and_then(|store| store.sessions.get(root).map(|session| session.terminals)))
}

/// Enregistre le nombre de terminaux dans la session d'un projet (`ideuh.session:<racine>`), le
/// reste de la session gardé tel quel, champs inconnus compris.
pub fn save_terminals(core: &Core, root: &str, count: u32) -> Result<()> {
    set_terminals(&core.paths.data_dir()?.join(FILE), root, count)
}

/// Fichiers ouverts dans l'éditeur, dans l'ordre des onglets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorTabs {
    pub files: Vec<String>,
    /// Fichier affiché ; `None` si c'est un onglet d'une autre sorte, ou aucun.
    pub active: Option<String>,
}

/// Onglet de fichier dans une session.
const FILE_TAB: &str = "file";

/// Onglets de fichiers de la session d'un projet, sans les fichiers disparus. Le projet peut ne pas
/// être ouvert dans un onglet encore : ses propres fichiers sont gardés, sans quoi la session serait
/// perdue à l'enregistrement suivant.
pub fn editor_tabs(core: &Core, root: &str) -> Result<EditorTabs> {
    let store = read(&core.paths.data_dir()?.join(FILE))?;
    let Some(session) = store.and_then(|mut store| store.sessions.remove(root)) else {
        return Ok(EditorTabs::default());
    };
    let active = session.active_tab;
    let tabs: Vec<SessionTab> = session.tabs.into_iter().filter(|t| t.kind == FILE_TAB).collect();
    let own: Vec<PathBuf> = Path::new(root).canonical().into_iter().collect();
    let alive = |file: &str| {
        let path = crate::guard::check(core, file).or_else(|_| crate::guard::authorize(Path::new(file), &own));
        path.is_ok_and(|path| path.exists())
    };
    let mut found = EditorTabs::default();
    for tab in tabs.into_iter().filter(|tab| alive(&tab.path)) {
        if active.as_ref() == Some(&tab.id) {
            found.active = Some(tab.path.clone());
        }
        if !found.files.contains(&tab.path) {
            found.files.push(tab.path);
        }
    }
    Ok(found)
}

/// Enregistre les onglets de fichiers dans la session d'un projet. Les onglets d'une autre sorte
/// (diff, graphe, page web…) gardent leur place, comme le reste de la session. Un fichier donné deux
/// fois n'a qu'un onglet ; un fichier affiché qui n'est pas parmi eux est refusé.
pub fn save_editor_tabs(core: &Core, root: &str, tabs: &EditorTabs) -> Result<()> {
    set_editor_tabs(&core.paths.data_dir()?.join(FILE), root, tabs)
}

fn set_editor_tabs(path: &Path, root: &str, tabs: &EditorTabs) -> Result<()> {
    let id = |file: &String| format!("{FILE_TAB}:{file}");
    if let Some(active) = tabs.active.as_ref().filter(|active| !tabs.files.contains(active)) {
        return Err(Error::msg(format!("onglet affiché absent de la session : {active}")));
    }
    let mut seen = HashSet::new();
    change_session(path, root, |session| {
        let known = match session.remove("tabs") {
            Some(Value::Array(known)) => known,
            _ => Vec::new(),
        };
        let mut files = tabs
            .files
            .iter()
            .filter(|file| seen.insert(file.as_str()))
            .map(|file| serde_json::json!({ "id": id(file), "kind": FILE_TAB, "path": file }));
        // Chaque place d'un fichier reçoit le suivant ; les places en trop disparaissent.
        let mut list: Vec<Value> = known
            .into_iter()
            .filter_map(|tab| match tab["kind"] == FILE_TAB {
                true => files.next(),
                false => Some(tab),
            })
            .collect();
        list.extend(files);
        let active = match &tabs.active {
            Some(file) => Some(id(file)),
            // Pas de fichier affiché : l'onglet actif d'une autre sorte le reste.
            None => session
                .get("activeTab")
                .and_then(Value::as_str)
                .filter(|active| list.iter().any(|t| t["kind"] != FILE_TAB && t["id"] == *active))
                .map(str::to_string),
        };
        session.insert("tabs".into(), Value::Array(list));
        session.insert("activeTab".into(), active.into());
    })
}

fn set_terminals(path: &Path, root: &str, count: u32) -> Result<()> {
    change_session(path, root, |session| {
        session.insert("terminals".into(), count.into());
    })
}

/// Change la session d'un projet, ses champs inconnus gardés tels quels. Une session illisible
/// n'est pas écrasée.
fn change_session(path: &Path, root: &str, edit: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
    let invalid = |e: serde_json::Error| Error::msg(format!("session de {root} : {e}"));
    change(path, |entries| {
        let key = format!("{PREFIX}session:{root}");
        let mut session: Map<String, Value> = match entries.get(&key) {
            Some(text) => serde_json::from_str(text).map_err(invalid)?,
            // Session complète : l'interface lit tous ses champs.
            None => match serde_json::to_value(Session::default()).map_err(invalid)? {
                Value::Object(fields) => fields,
                _ => Map::new(),
            },
        };
        edit(&mut session);
        entries.insert(key, Value::Object(session).to_string());
        Ok(())
    })
}

// Lecture : utilisée par la version native ; dans la version Tauri, seulement par les tests.

/// Contenu du fichier. Une clé inconnue, ou dont la valeur est illisible, est gardée brute
/// dans `unknown`. Les clés « par projet » sont indexées par la racine du projet.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Default, PartialEq)]
pub struct LocalStore {
    pub sessions: BTreeMap<String, Session>,
    /// Configuration d'exécution sélectionnée.
    pub selected_run: BTreeMap<String, String>,
    /// Dépôt du panneau Git (`""` : la racine).
    pub active_repo: BTreeMap<String, String>,
    pub commit_drafts: BTreeMap<String, CommitDraft>,
    /// Points d'arrêt : fichier -> lignes.
    pub breakpoints: BTreeMap<String, BTreeMap<String, Vec<u32>>>,
    /// Commandes récentes de la palette, la dernière d'abord.
    pub recent_commands: Vec<String>,
    pub layout: Option<Layout>,
    pub lang: Option<Lang>,
    pub planner_model: Option<String>,
    pub task_autonomy: Option<Autonomy>,
    pub changes_filter: Option<bool>,
    pub markdown_mode: Option<MarkdownMode>,
    pub graph_view: Option<GraphView>,
    /// Données des extensions, par identifiant d'extension.
    pub plugins: BTreeMap<String, Map<String, Value>>,
    pub unknown: BTreeMap<String, String>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    pub active_tab: Option<String>,
    pub claude_tabs: Vec<String>,
    pub active_claude: Option<String>,
    pub terminals: u32,
    pub expanded: Vec<String>,
    pub recent_files: Vec<String>,
    pub web_pages: Vec<WebPage>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionTab {
    pub id: String,
    pub kind: String,
    pub path: String,
    pub conv: Option<String>,
    pub rev: Option<String>,
    pub task: Option<String>,
    pub wt: Option<String>,
    pub old_path: Option<String>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct WebPage {
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    /// `tab` ou `panel`.
    pub placement: String,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CommitDraft {
    pub message: String,
    /// Fichiers décochés.
    pub excluded: BTreeMap<String, bool>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Layout {
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub bottom: Option<f64>,
    pub show_left: Option<bool>,
    pub show_right: Option<bool>,
    pub show_bottom: Option<bool>,
    pub show_center: Option<bool>,
    pub zones: BTreeMap<String, Vec<String>>,
    pub hidden: BTreeMap<String, bool>,
    pub collapsed: BTreeMap<String, bool>,
    pub weights: BTreeMap<String, f64>,
    pub conversations_height: Option<f64>,
    pub conversations_open: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Fr,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Autonomy {
    Auto,
    Edits,
    Bypass,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MarkdownMode {
    Source,
    Split,
    Preview,
}

/// Présentation de l'éditeur de graphe. Clés : `racine#graphe` ou `racine#graphe#nœud`.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct GraphView {
    pub cards: BTreeMap<String, CardView>,
    pub sections: BTreeMap<String, bool>,
    pub panels: BTreeMap<String, PanelSize>,
    pub graphs: BTreeMap<String, GraphState>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CardView {
    pub w: Option<f64>,
    pub h: Option<f64>,
    pub open: Option<bool>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct PanelSize {
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct GraphState {
    pub view: Option<Viewport>,
    /// Objectif et fusion déplacés ou redimensionnés à la main.
    pub endpoints: BTreeMap<String, Endpoint>,
    pub output: Option<bool>,
    pub look: Option<GraphLook>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Endpoint {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub w: Option<f64>,
    pub h: Option<f64>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct GraphLook {
    /// `lr` ou `tb`.
    pub dir: Option<String>,
    /// `curve` ou `step`.
    pub edges: Option<String>,
    /// `normal` ou `wide`.
    pub spacing: Option<String>,
    pub files: Option<bool>,
}

/// Lit le fichier ; `None` s'il n'existe pas encore.
#[cfg_attr(not(test), allow(dead_code))]
pub fn read(path: &Path) -> Result<Option<LocalStore>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let entries = serde_json::from_str(&text).map_err(|e| Error::msg(format!("{} : {e}", path.display())))?;
    Ok(Some(parse(entries)))
}

fn parse(entries: BTreeMap<String, String>) -> LocalStore {
    let mut store = LocalStore::default();
    for (key, value) in entries {
        if !store.insert(&key, &value) {
            store.unknown.insert(key, value);
        }
    }
    store
}

fn json<T: DeserializeOwned>(value: &str) -> Option<T> {
    serde_json::from_str(value).ok()
}

/// Valeur enregistrée sans guillemets JSON (`fr`, `bypass`…).
fn word<T: DeserializeOwned>(value: &str) -> Option<T> {
    serde_json::from_value(Value::String(value.to_string())).ok()
}

fn set<T>(slot: &mut Option<T>, value: Option<T>) -> bool {
    let ok = value.is_some();
    *slot = value;
    ok
}

fn put<T>(map: &mut BTreeMap<String, T>, key: &str, value: Option<T>) -> bool {
    value.map(|v| map.insert(key.to_string(), v)).is_some()
}

impl LocalStore {
    /// Range une entrée connue ; `false` si la clé est inconnue ou la valeur illisible.
    fn insert(&mut self, key: &str, value: &str) -> bool {
        let Some(name) = key.strip_prefix(PREFIX) else {
            return false;
        };
        let text = || Some(value.to_string());
        if let Some(root) = name.strip_prefix("session:") {
            return put(&mut self.sessions, root, json(value));
        }
        if let Some(root) = name.strip_prefix("run:") {
            return put(&mut self.selected_run, root, text());
        }
        if let Some(root) = name.strip_prefix("activeRepo:") {
            return put(&mut self.active_repo, root, text());
        }
        if let Some(root) = name.strip_prefix("commit:") {
            return put(&mut self.commit_drafts, root, json(value));
        }
        if let Some(root) = name.strip_prefix("breakpoints:") {
            return put(&mut self.breakpoints, root, json(value));
        }
        if let Some(plugin) = name.strip_prefix("plugin.") {
            return put(&mut self.plugins, plugin, json(value));
        }
        match name {
            "recentCommands" => match json(value) {
                Some(list) => {
                    self.recent_commands = list;
                    true
                }
                None => false,
            },
            "layout" => set(&mut self.layout, json(value)),
            "lang" => set(&mut self.lang, word(value)),
            "plannerModel" => set(&mut self.planner_model, text()),
            "taskAutonomy" => set(&mut self.task_autonomy, word(value)),
            "changesFilter" => set(
                &mut self.changes_filter,
                match value {
                    "on" => Some(true),
                    "off" => Some(false),
                    _ => None,
                },
            ),
            "markdownMode" => set(&mut self.markdown_mode, word(value)),
            "graphView" => set(&mut self.graph_view, json(value)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("ideuh-local-store-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn known_keys_are_typed_after_a_write() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        let all = entries(&[
            (
                "ideuh.session:/p",
                r#"{"tabs":[{"id":"file:/p/a","kind":"file","path":"/p/a","oldPath":"b"}],"activeTab":"file:/p/a","claudeTabs":["c"],"activeClaude":null,"terminals":2,"expanded":["/p/src"],"webPages":[{"id":"w","url":"https://x.fr","placement":"tab"}]}"#,
            ),
            ("ideuh.run:/p", "cargo"),
            ("ideuh.activeRepo:/p", ""),
            ("ideuh.commit:/p", r#"{"message":"m","excluded":{"a":true}}"#),
            ("ideuh.breakpoints:/p", r#"{"/p/a.rs":[3,8]}"#),
            ("ideuh.recentCommands", r#"["a","b"]"#),
            (
                "ideuh.layout",
                r#"{"left":280,"showLeft":false,"zones":{"left":["files"]},"weights":{"files":1.5}}"#,
            ),
            ("ideuh.lang", "fr"),
            ("ideuh.plannerModel", "opus"),
            ("ideuh.taskAutonomy", "bypass"),
            ("ideuh.changesFilter", "on"),
            ("ideuh.markdownMode", "split"),
            (
                "ideuh.graphView",
                r#"{"cards":{"/p#1#a":{"open":true}},"graphs":{"/p#1":{"view":{"x":1,"y":2,"z":0.5},"look":{"dir":"tb"}}}}"#,
            ),
            ("ideuh.plugin.demo", r#"{"compteur":3,"liste":[null]}"#),
        ]);
        write(&path, all).unwrap();
        let s = read(&path).unwrap().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(s.unknown.is_empty(), "{:?}", s.unknown);
        let session = &s.sessions["/p"];
        assert_eq!(session.tabs[0].old_path.as_deref(), Some("b"));
        assert_eq!((session.terminals, session.web_pages.len()), (2, 1));
        assert_eq!(s.selected_run["/p"], "cargo");
        assert_eq!(s.active_repo["/p"], "");
        assert!(s.commit_drafts["/p"].excluded["a"]);
        assert_eq!(s.breakpoints["/p"]["/p/a.rs"], [3, 8]);
        assert_eq!(s.recent_commands, ["a", "b"]);
        assert_eq!(s.layout.unwrap().show_left, Some(false));
        assert_eq!(s.lang, Some(Lang::Fr));
        assert_eq!(s.planner_model.as_deref(), Some("opus"));
        assert_eq!(s.task_autonomy, Some(Autonomy::Bypass));
        assert_eq!(s.changes_filter, Some(true));
        assert_eq!(s.markdown_mode, Some(MarkdownMode::Split));
        assert_eq!(s.graph_view.unwrap().graphs["/p#1"].view.as_ref().unwrap().z, 0.5);
        assert_eq!(s.plugins["demo"]["compteur"], 3);
    }

    #[test]
    fn unknown_or_unreadable_values_are_kept_raw() {
        let all = entries(&[
            ("ideuh.nouveau", "x"),
            ("ideuh.layout", "{abîmé"),
            ("ideuh.lang", "de"),
            ("ideuh.plugin.demo", "[1]"),
        ]);
        let s = parse(all.clone());
        assert_eq!(s.unknown, all);
        assert_eq!((s.layout, s.lang), (None, None));
    }

    /// Format de l'interface (`{ fichier: [lignes] }`), sans fichier vide ; les autres clés
    /// restent intactes et lisibles.
    #[test]
    fn breakpoints_are_saved_in_the_interface_format() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        write(
            &path,
            entries(&[
                ("ideuh.lang", "en"),
                ("ideuh.breakpoints:/autre", r#"{"/autre/a.rs":[1]}"#),
            ]),
        )
        .unwrap();
        let lines = BTreeMap::from([
            ("/p/a.rs".to_string(), vec![3, 8]),
            ("/p/vide.rs".to_string(), Vec::new()),
        ]);
        save_breakpoints(&path, "/p", &lines).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let store = read(&path).unwrap().unwrap();
        save_breakpoints(&path, "/p", &BTreeMap::new()).unwrap();
        let cleared = read(&path).unwrap().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        let raw: BTreeMap<String, String> = serde_json::from_str(&text).unwrap();
        assert_eq!(raw["ideuh.breakpoints:/p"], r#"{"/p/a.rs":[3,8]}"#);
        assert_eq!(raw["ideuh.lang"], "en");
        assert_eq!(raw["ideuh.breakpoints:/autre"], r#"{"/autre/a.rs":[1]}"#);
        assert_eq!(
            store.breakpoints["/p"],
            BTreeMap::from([("/p/a.rs".to_string(), vec![3, 8])])
        );
        assert!(store.unknown.is_empty(), "{:?}", store.unknown);
        assert_eq!(cleared.breakpoints["/p"], BTreeMap::new());
        assert_eq!(cleared.lang, Some(Lang::En));
    }

    /// Le dépôt du panneau Git est gardé par projet.
    #[test]
    fn the_repository_of_the_git_panel_is_kept_by_project() {
        let base = std::env::temp_dir().join(format!("ideuh-depot-{}", uuid::Uuid::new_v4()));
        let (core, _) = crate::core::testing::core_in(&base);
        assert_eq!(active_repo(&core, "/p").unwrap(), None);
        save_active_repo(&core, "/p", "api").unwrap();
        save_active_repo(&core, "/q", "").unwrap();
        let found = ["/p", "/q", "/r"].map(|root| active_repo(&core, root).unwrap());
        crate::test_util::remove_dir(&base);
        assert_eq!(found, [Some("api".into()), Some(String::new()), None]);
    }

    /// Seul le nombre de terminaux change : le reste de la session et les autres clés restent.
    #[test]
    fn recent_commands_and_files_are_kept_beside_the_rest() {
        let base = temp_dir();
        let (core, _) = crate::core::testing::core_in(&base);
        assert!(recent_commands(&core).unwrap().is_empty());
        assert!(recent_files(&core, "/p").unwrap().is_empty());
        save_terminals(&core, "/p", 2).unwrap();
        let (commands, files) = (["view.files".to_string()], ["/p/a".to_string(), "/p/b".to_string()]);
        save_recent_commands(&core, &commands).unwrap();
        save_recent_files(&core, "/p", &files).unwrap();
        let found = (recent_commands(&core).unwrap(), recent_files(&core, "/p").unwrap());
        let count = terminals(&core, "/p").unwrap();
        crate::test_util::remove_dir(&base);
        assert_eq!(found, (commands.to_vec(), files.to_vec()));
        assert_eq!(count, Some(2));
    }

    #[test]
    fn the_markdown_mode_is_kept_as_the_interface_writes_it() {
        let base = temp_dir();
        let (core, _) = crate::core::testing::core_in(&base);
        assert_eq!(markdown_mode(&core).unwrap(), None);
        save_active_repo(&core, "/p", "sous").unwrap();
        save_markdown_mode(&core, MarkdownMode::Split).unwrap();
        let file = core.paths.data_dir().unwrap().join(FILE);
        let text = std::fs::read_to_string(file).unwrap();
        let found = markdown_mode(&core).unwrap();
        let repo = active_repo(&core, "/p").unwrap();
        crate::test_util::remove_dir(&base);
        assert!(text.contains(r#""ideuh.markdownMode": "split""#), "{text}");
        assert_eq!(found, Some(MarkdownMode::Split));
        assert_eq!(repo.as_deref(), Some("sous"));
    }

    #[test]
    fn the_changes_filter_is_kept_as_the_interface_writes_it() {
        let base = temp_dir();
        let (core, _) = crate::core::testing::core_in(&base);
        assert_eq!(changes_filter(&core).unwrap(), None);
        save_markdown_mode(&core, MarkdownMode::Split).unwrap();
        save_changes_filter(&core, true).unwrap();
        let file = core.paths.data_dir().unwrap().join(FILE);
        let text = std::fs::read_to_string(file).unwrap();
        let on = changes_filter(&core).unwrap();
        save_changes_filter(&core, false).unwrap();
        let off = changes_filter(&core).unwrap();
        let mode = markdown_mode(&core).unwrap();
        crate::test_util::remove_dir(&base);
        assert!(text.contains(r#""ideuh.changesFilter": "on""#), "{text}");
        assert_eq!((on, off), (Some(true), Some(false)));
        assert_eq!(mode, Some(MarkdownMode::Split));
    }

    #[test]
    fn terminals_are_saved_inside_the_session_of_the_project() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        let session = r#"{"tabs":[],"claudeTabs":["c"],"terminals":1,"futur":{"a":1}}"#;
        write(&path, entries(&[("ideuh.lang", "en"), ("ideuh.session:/p", session)])).unwrap();
        set_terminals(&path, "/p", 3).unwrap();
        set_terminals(&path, "/neuf", 2).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let store = read(&path).unwrap().unwrap();
        // Session illisible : refusée, pas écrasée.
        write(&path, entries(&[("ideuh.session:/p", "abîmée")])).unwrap();
        assert!(set_terminals(&path, "/p", 1).is_err());
        std::fs::remove_dir_all(&dir).unwrap();

        let raw: BTreeMap<String, String> = serde_json::from_str(&text).unwrap();
        let kept: Value = serde_json::from_str(&raw["ideuh.session:/p"]).unwrap();
        assert_eq!(kept["futur"]["a"], 1);
        assert_eq!(kept["claudeTabs"][0], "c");
        assert_eq!(store.lang, Some(Lang::En));
        assert_eq!(store.sessions["/p"].terminals, 3);
        assert_eq!(store.sessions["/neuf"].terminals, 2);
        assert!(raw["ideuh.session:/neuf"].contains("\"tabs\":[]"));
    }

    /// Les onglets de fichiers changent, les autres gardent leur place.
    #[test]
    fn editor_tabs_are_saved_among_the_other_tabs() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        let session = r#"{"tabs":[{"id":"file:/p/a","kind":"file","path":"/p/a"},{"id":"graph:1","kind":"graph","path":"1"},{"id":"file:/p/b","kind":"file","path":"/p/b"}],"activeTab":"graph:1","terminals":2}"#;
        write(&path, entries(&[("ideuh.session:/p", session)])).unwrap();
        let save = |files: &[&str], active: Option<&str>| {
            let tabs = EditorTabs {
                files: files.iter().map(|f| f.to_string()).collect(),
                active: active.map(str::to_string),
            };
            set_editor_tabs(&path, "/p", &tabs).unwrap();
            let session = read(&path).unwrap().unwrap().sessions.remove("/p").unwrap();
            let ids: Vec<String> = session.tabs.into_iter().map(|t| t.id).collect();
            (ids.join(" "), session.active_tab, session.terminals)
        };
        let graph = Some("graph:1".to_string());
        assert_eq!(
            save(&["/p/b", "/p/a", "/p/c"], None),
            ("file:/p/b graph:1 file:/p/a file:/p/c".into(), graph, 2)
        );
        let active = Some("file:/p/c".to_string());
        assert_eq!(save(&["/p/c"], Some("/p/c")), ("file:/p/c graph:1".into(), active, 2));
        // Un seul onglet par fichier.
        let active = Some("file:/p/a".to_string());
        assert_eq!(
            save(&["/p/a", "/p/b", "/p/a"], Some("/p/a")),
            ("file:/p/a graph:1 file:/p/b".into(), active, 2)
        );
        // Fichier affiché absent de la liste : refusé, rien n'est écrit.
        let wrong = EditorTabs {
            files: vec!["/p/a".into()],
            active: Some("/p/z".into()),
        };
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(set_editor_tabs(&path, "/p", &wrong).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        // L'onglet actif a disparu.
        assert_eq!(save(&[], None), ("graph:1".into(), None, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// La session se lit parfois avant que le projet soit ouvert dans un onglet.
    #[test]
    fn editor_tabs_are_found_before_the_project_is_authorized() {
        let base = temp_dir();
        std::fs::create_dir_all(base.join("projet")).unwrap();
        let base = base.canonical().unwrap();
        let root = base.join("projet");
        for file in [root.join("a"), base.join("dehors")] {
            std::fs::write(file, "").unwrap();
        }
        let (core, _) = crate::core::testing::core_in(&base);
        let path = |name: &str| root.join(name).to_string_lossy().into_owned();
        let tabs = EditorTabs {
            files: vec![path("a"), path("disparu"), path("../dehors")],
            active: Some(path("a")),
        };
        let root = root.to_string_lossy();
        save_editor_tabs(&core, &root, &tabs).unwrap();
        assert!(crate::guard::check(&core, path("a")).is_err());
        let found = editor_tabs(&core, &root).unwrap();
        crate::test_util::remove_dir(&base);
        assert_eq!(found.files, [path("a")]);
        assert_eq!(found.active, Some(path("a")));
    }

    #[test]
    fn write_replaces_the_file_and_leaves_nothing_behind() {
        let dir = temp_dir();
        let path = dir.join(FILE);
        assert_eq!(read(&path).unwrap(), None);
        write(&path, entries(&[("ideuh.lang", "fr"), ("autre", "non")])).unwrap();
        write(&path, entries(&[("ideuh.lang", "en")])).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let files = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            serde_json::from_str::<BTreeMap<String, String>>(&text).unwrap(),
            entries(&[("ideuh.lang", "en")])
        );
        assert_eq!(files, 1);
    }
}

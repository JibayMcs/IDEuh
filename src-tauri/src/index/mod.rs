//! Index de projet : les définitions (classes, fonctions, méthodes…) de tous les fichiers
//! du projet, extraites par tree-sitter (voir `languages.rs`), sans serveur de langage.
//! Sert la recherche de symboles, et prend le relais des serveurs (aller à la définition,
//! plan du fichier) quand aucun n'est actif.
//!
//! L'index vit en mémoire ; un instantané dans le cache (`~/.cache/ideuh/index/`) rend la
//! réouverture immédiate : seuls les fichiers dont la date ou la taille ont changé sont
//! réanalysés. Le watcher du projet le tient à jour ensuite.

mod languages;
mod parse;
mod search;

use std::collections::HashMap;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tree_sitter_tags::TagsContext;

use crate::error::{Error, Result, blocking};
use crate::guard;
pub use parse::Symbol;

/// À changer quand les requêtes ou le format changent : l'instantané est alors refait.
const VERSION: u32 = 1;
/// Fichiers plus gros ignorés (sources générées, minifiées…).
const MAX_FILE: u64 = 1024 * 1024;
/// Délai minimal entre deux instantanés après des mises à jour.
const SAVE_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileEntry {
    mtime: u64,
    size: u64,
    lang: String,
    symbols: Vec<Symbol>,
}

#[derive(Deserialize)]
struct Snapshot {
    version: u32,
    files: HashMap<String, FileEntry>,
}

pub struct ProjectIndex {
    root: PathBuf,
    /// Par chemin relatif à la racine.
    files: RwLock<HashMap<String, FileEntry>>,
    indexing: AtomicBool,
    done: AtomicUsize,
    total: AtomicUsize,
    /// Projet fermé (un autre l'a remplacé) : les travaux en cours s'arrêtent.
    closed: AtomicBool,
    last_save: Mutex<Instant>,
    /// Garde-fou mémoire (`[analysis] index_max_files`), et s'il a été atteint.
    max_files: usize,
    truncated: AtomicBool,
}

/// Index de chaque projet ouvert (un par projet, partagé par ses onglets).
#[derive(Default)]
pub struct IndexState(Mutex<HashMap<PathBuf, Arc<ProjectIndex>>>);

impl IndexState {
    fn current(&self, root: &Path) -> Result<Arc<ProjectIndex>> {
        self.0
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .ok_or_else(|| Error::msg("index du projet indisponible"))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    /// Index désactivé dans les réglages.
    pub disabled: bool,
    /// Plus de fichiers que `max_files` : seuls les premiers sont indexés.
    pub truncated: bool,
    pub max_files: usize,
    pub indexing: bool,
    pub done: usize,
    pub total: usize,
    pub files: usize,
    pub symbols: usize,
}

fn snapshot_path(root: &Path) -> Option<PathBuf> {
    use sha2::Digest;
    let hash = hex::encode(sha2::Sha256::digest(root.to_string_lossy().as_bytes()));
    Some(
        dirs::cache_dir()?
            .join("ideuh")
            .join("index")
            .join(format!("{}.json.gz", &hash[..20])),
    )
}

fn load_snapshot(root: &Path) -> HashMap<String, FileEntry> {
    let read = || -> Option<Snapshot> {
        let file = std::fs::File::open(snapshot_path(root)?).ok()?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(file), &mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    read()
        .filter(|s| s.version == VERSION)
        .map(|s| s.files)
        .unwrap_or_default()
}

/// Date de modification (ns) et taille.
fn stamp(meta: &std::fs::Metadata) -> (u64, u64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    (mtime, meta.len())
}

/// Fichiers indexables du projet : ceux que Git ne masque pas, hors dossiers cachés, des
/// agents et des dépendances ; au plus `max` (et s'il y en avait davantage).
fn walk(root: &Path, max: usize) -> (Vec<PathBuf>, bool) {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .filter_entry(|e| {
            let name = e.file_name();
            name != "node_modules" && name != crate::tasks::WORKTREES_DIR
        })
        .build();
    for entry in walker.flatten() {
        if entry.file_type().is_some_and(|t| t.is_file()) && languages::for_path(entry.path()).is_some() {
            if out.len() >= max {
                return (out, true);
            }
            out.push(entry.into_path());
        }
    }
    (out, false)
}

impl ProjectIndex {
    fn rel(&self, path: &Path) -> Option<String> {
        path.strip_prefix(&self.root)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }

    fn status(&self) -> IndexStatus {
        let files = self.files.read().unwrap();
        IndexStatus {
            disabled: false,
            truncated: self.truncated.load(Ordering::Relaxed),
            max_files: self.max_files,
            indexing: self.indexing.load(Ordering::Relaxed),
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            files: files.len(),
            symbols: files.values().map(|f| f.symbols.len()).sum(),
        }
    }

    /// Écrit l'instantané en flux (ni copie de l'index ni texte entier en mémoire).
    fn save(&self) {
        #[derive(Serialize)]
        struct SnapshotRef<'a> {
            version: u32,
            files: &'a HashMap<String, FileEntry>,
        }
        let Some(path) = snapshot_path(&self.root) else { return };
        let write = || -> Result<()> {
            std::fs::create_dir_all(path.parent().unwrap())?;
            let tmp = path.with_extension("tmp");
            let gz = flate2::write::GzEncoder::new(std::fs::File::create(&tmp)?, flate2::Compression::fast());
            // Tampon avant la compression : serde écrit par petits morceaux.
            let mut out = std::io::BufWriter::with_capacity(1 << 20, gz);
            let files = self.files.read().unwrap();
            serde_json::to_writer(
                &mut out,
                &SnapshotRef {
                    version: VERSION,
                    files: &files,
                },
            )?;
            drop(files);
            out.into_inner().map_err(|e| Error::msg(e.to_string()))?.finish()?;
            std::fs::rename(tmp, &path)?;
            Ok(())
        };
        if let Err(e) = write() {
            eprintln!("[index] instantané non écrit : {e}");
        }
        *self.last_save.lock().unwrap() = Instant::now();
    }

    /// Analyse des fichiers (en parallèle) ; renvoie les entrées à jour.
    fn analyse(&self, paths: Vec<(PathBuf, u64, u64)>) -> Vec<(String, FileEntry)> {
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        let results = Mutex::new(Vec::with_capacity(paths.len()));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut ctx = TagsContext::new();
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= paths.len() || self.closed.load(Ordering::Relaxed) {
                            break;
                        }
                        let (path, mtime, size) = &paths[i];
                        if let (Some(rel), Some(lang), Ok(source)) =
                            (self.rel(path), languages::for_path(path), std::fs::read(path))
                        {
                            local.push((
                                rel,
                                FileEntry {
                                    mtime: *mtime,
                                    size: *size,
                                    lang: lang.id.into(),
                                    symbols: parse::symbols(lang, &source, &mut ctx),
                                },
                            ));
                        }
                        self.done.fetch_add(1, Ordering::Relaxed);
                    }
                    results.lock().unwrap().extend(local);
                });
            }
        });
        results.into_inner().unwrap()
    }

    /// Indexation complète : instantané, puis réanalyse de ce qui a changé depuis.
    fn build(&self, app: &AppHandle) {
        self.indexing.store(true, Ordering::Relaxed);
        emit_status(app, self);
        let mut known = load_snapshot(&self.root);
        let mut stale = Vec::new();
        let mut present = HashMap::new();
        let (paths, truncated) = walk(&self.root, self.max_files);
        self.truncated.store(truncated, Ordering::Relaxed);
        for path in paths {
            let (Some(rel), Ok(meta)) = (self.rel(&path), std::fs::metadata(&path)) else {
                continue;
            };
            let (mtime, size) = stamp(&meta);
            if size > MAX_FILE {
                continue;
            }
            match known.remove(&rel) {
                Some(entry) if entry.mtime == mtime && entry.size == size => {
                    present.insert(rel, entry);
                }
                _ => stale.push((path, mtime, size)),
            }
        }
        // Ce qui reste de l'instantané a disparu du projet.
        let changed = !stale.is_empty() || !known.is_empty();
        *self.files.write().unwrap() = present;
        self.total.store(stale.len(), Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        emit_status(app, self);

        // Par lots, pour que la progression et les résultats arrivent au fil de l'eau.
        let mut last_emit = Instant::now();
        for chunk in stale.chunks(400) {
            if self.closed.load(Ordering::Relaxed) {
                return;
            }
            let entries = self.analyse(chunk.to_vec());
            self.files.write().unwrap().extend(entries);
            if last_emit.elapsed() > Duration::from_millis(300) {
                emit_status(app, self);
                last_emit = Instant::now();
            }
        }
        self.indexing.store(false, Ordering::Relaxed);
        if changed {
            self.save();
        }
        emit_status(app, self);
    }

    /// Fichiers modifiés, créés ou supprimés (watcher).
    fn update(&self, app: &AppHandle, paths: &[PathBuf]) {
        let mut stale = Vec::new();
        let mut removed = Vec::new();
        for path in paths {
            let Some(rel) = self.rel(path) else { continue };
            if languages::for_path(path).is_none() || rel.starts_with(crate::tasks::WORKTREES_DIR) {
                continue;
            }
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_FILE => {
                    let (mtime, size) = stamp(&meta);
                    let (known, same, full) = {
                        let files = self.files.read().unwrap();
                        let entry = files.get(&rel);
                        (
                            entry.is_some(),
                            entry.is_some_and(|e| e.mtime == mtime && e.size == size),
                            files.len() >= self.max_files,
                        )
                    };
                    if !known && full {
                        self.truncated.store(true, Ordering::Relaxed);
                    } else if !same {
                        stale.push((path.clone(), mtime, size));
                    }
                }
                _ => removed.push(rel),
            }
        }
        if stale.is_empty() && removed.is_empty() {
            return;
        }
        let entries = self.analyse(stale);
        {
            let mut files = self.files.write().unwrap();
            for rel in removed {
                files.remove(&rel);
            }
            files.extend(entries);
        }
        if !self.indexing.load(Ordering::Relaxed) && self.last_save.lock().unwrap().elapsed() > SAVE_EVERY {
            self.save();
        }
        emit_status(app, self);
    }
}

fn emit_status(app: &AppHandle, index: &ProjectIndex) {
    crate::tabs::emit_project(app, &index.root, "index:status", index.status());
}

fn disabled_status() -> IndexStatus {
    IndexStatus {
        disabled: true,
        truncated: false,
        max_files: 0,
        indexing: false,
        done: 0,
        total: 0,
        files: 0,
        symbols: 0,
    }
}

/// Ouverture d'un projet (ou changement des réglages) : son index remplace le précédent et
/// se construit en arrière-plan ; rien si l'index est désactivé.
pub fn open(app: &AppHandle, root: &Path) {
    let analysis = app.state::<crate::settings::SettingsState>().get().analysis;
    let index = analysis.index.then(|| {
        Arc::new(ProjectIndex {
            root: root.to_path_buf(),
            files: RwLock::new(HashMap::new()),
            indexing: AtomicBool::new(true),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            last_save: Mutex::new(Instant::now()),
            max_files: analysis.index_max_files.max(1) as usize,
            truncated: AtomicBool::new(false),
        })
    });
    let previous = {
        let state = app.state::<IndexState>();
        let mut map = state.0.lock().unwrap();
        match &index {
            Some(i) => map.insert(root.to_path_buf(), i.clone()),
            None => map.remove(root),
        }
    };
    if let Some(previous) = previous {
        stop(previous);
    }
    let Some(index) = index else {
        crate::tabs::emit_project(app, root, "index:status", disabled_status());
        return;
    };
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("index".into())
        .spawn(move || index.build(&app));
}

fn stop(index: Arc<ProjectIndex>) {
    index.closed.store(true, Ordering::Relaxed);
    if !index.indexing.load(Ordering::Relaxed) {
        std::thread::spawn(move || index.save());
    }
}

/// Projet fermé (onglet fermé ou autre projet ouvert à sa place) : son index s'arrête s'il
/// n'est plus ouvert dans aucun onglet.
pub fn release(app: &AppHandle, root: &Path) {
    if crate::tabs::roots(app).iter().any(|r| r == root) {
        return;
    }
    let index = app.state::<IndexState>().0.lock().unwrap().remove(root);
    if let Some(index) = index {
        stop(index);
    }
}

/// Réglages modifiés : les index sont relancés, ou arrêtés, s'il le faut.
pub fn settings_changed(app: &AppHandle, old: &crate::settings::Settings, new: &crate::settings::Settings) {
    let (a, b) = (&old.analysis, &new.analysis);
    if (a.index, a.index_max_files) != (b.index, b.index_max_files) {
        for root in crate::tabs::roots(app) {
            open(app, &root);
        }
    }
}

/// Fichiers changés selon le watcher du projet (hors .git, worktrees et fichiers ignorés).
pub fn files_changed(app: &AppHandle, root: &Path, paths: &[String]) {
    let Ok(index) = app.state::<IndexState>().current(root) else {
        return;
    };
    let paths: Vec<PathBuf> = paths
        .iter()
        .map(PathBuf::from)
        .filter(|p| languages::for_path(p).is_some())
        .collect();
    if paths.is_empty() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || index.update(&app, &paths));
}

/// Instantané à jour en quittant.
pub fn shutdown(app: &AppHandle) {
    let all: Vec<Arc<ProjectIndex>> = app
        .state::<IndexState>()
        .0
        .lock()
        .unwrap()
        .drain()
        .map(|(_, i)| i)
        .collect();
    for index in all {
        index.closed.store(true, Ordering::Relaxed);
        if !index.indexing.load(Ordering::Relaxed) {
            index.save();
        }
    }
}

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

/// Symbole trouvé, avec son fichier.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SymbolHit {
    #[serde(flatten)]
    pub symbol: Symbol,
    pub path: String,
    pub language: String,
}

#[tauri::command]
pub fn index_status(root: String, app: AppHandle, state: State<'_, IndexState>) -> Result<IndexStatus> {
    let root = guard::check(&app, &root)?;
    if !app.state::<crate::settings::SettingsState>().get().analysis.index {
        return Ok(disabled_status());
    }
    Ok(state.current(&root)?.status())
}

/// Recherche approximative par nom (`Classe.méthode` filtre aussi le conteneur).
#[tauri::command]
pub async fn index_search(
    root: String,
    query: String,
    limit: Option<usize>,
    app: AppHandle,
    state: State<'_, IndexState>,
) -> Result<Vec<SymbolHit>> {
    let root = guard::check(&app, &root)?;
    let index = state.current(&root)?;
    blocking(move || {
        let files = index.files.read().unwrap();
        Ok(search::search(&index.root, &files, &query, limit.unwrap_or(200)))
    })
    .await
}

/// Définitions portant exactement ce nom ; celles du langage donné d'abord.
#[tauri::command]
pub async fn index_definitions(
    root: String,
    name: String,
    language: Option<String>,
    app: AppHandle,
    state: State<'_, IndexState>,
) -> Result<Vec<SymbolHit>> {
    let root = guard::check(&app, &root)?;
    let index = state.current(&root)?;
    blocking(move || {
        let files = index.files.read().unwrap();
        Ok(search::definitions(&index.root, &files, &name, language.as_deref()))
    })
    .await
}

/// Plan d'un texte (onglet ouvert, éventuellement non enregistré), d'après son extension.
#[tauri::command]
pub async fn index_outline(path: String, text: String) -> Result<Vec<Symbol>> {
    blocking(move || {
        let Some(lang) = languages::for_path(Path::new(&path)) else {
            return Ok(vec![]);
        };
        Ok(parse::symbols(lang, text.as_bytes(), &mut TagsContext::new()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mesure sur un vrai projet : `IDEUH_INDEX_BENCH=/chemin cargo test --release -- --ignored bench`.
    #[test]
    #[ignore]
    fn bench_real_project() {
        let root = PathBuf::from(std::env::var("IDEUH_INDEX_BENCH").unwrap());
        let index = ProjectIndex {
            root: root.clone(),
            files: RwLock::new(HashMap::new()),
            indexing: AtomicBool::new(false),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            last_save: Mutex::new(Instant::now()),
            max_files: 60_000,
            truncated: AtomicBool::new(false),
        };
        let start = Instant::now();
        let paths: Vec<_> = walk(&root, 60_000)
            .0
            .into_iter()
            .filter_map(|p| std::fs::metadata(&p).ok().map(|m| (p, stamp(&m))))
            .filter(|(_, (_, size))| *size <= MAX_FILE)
            .map(|(p, (m, s))| (p, m, s))
            .collect();
        let walked = start.elapsed();
        let rss = || {
            std::fs::read_to_string("/proc/self/statm")
                .ok()
                .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
                .map_or(0, |pages| pages * 4096 / 1_000_000)
        };
        println!("mémoire avant analyse : {} Mo", rss());
        let entries = index.analyse(paths);
        println!("mémoire après analyse : {} Mo", rss());
        let symbols: usize = entries.iter().map(|e| e.1.symbols.len()).sum();
        println!(
            "{} fichiers, {symbols} symboles ; parcours {walked:?}, total {:?}",
            entries.len(),
            start.elapsed()
        );
        index.files.write().unwrap().extend(entries);
        println!("mémoire, index seul : {} Mo", rss());
        let t = Instant::now();
        let found = search::search(&root, &index.files.read().unwrap(), "main", 50);
        println!("recherche « main » : {} résultats en {:?}", found.len(), t.elapsed());
        let t = Instant::now();
        index.save();
        println!("instantané : {:?}", t.elapsed());
        let t = Instant::now();
        let loaded = load_snapshot(&root);
        println!("relecture : {} fichiers en {:?}", loaded.len(), t.elapsed());
    }

    #[test]
    fn walks_indexable_files() {
        let root = std::env::temp_dir().join(format!("ideuh-index-{}", uuid::Uuid::new_v4()));
        for dir in ["src", "node_modules/x", ".cache", crate::tasks::WORKTREES_DIR, "target"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        // Sans dépôt Git, le .gitignore ne compte pas : on le crée pour l'exemple.
        std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&root)
            .status()
            .unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        for file in [
            "src/a.rs",
            "src/b.ts",
            "src/notes.md",
            "node_modules/x/i.js",
            ".cache/c.rs",
            "target/gen.rs",
        ] {
            std::fs::write(root.join(file), "fn f() {}").unwrap();
        }
        std::fs::write(root.join(crate::tasks::WORKTREES_DIR).join("w.rs"), "").unwrap();
        assert_eq!(walk(&root, 1).0.len(), 1);
        assert!(walk(&root, 1).1, "plafond atteint");
        assert!(!walk(&root, 2).1);
        let mut found: Vec<String> = walk(&root, 100)
            .0
            .into_iter()
            .map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().into_owned())
            .collect();
        found.sort();
        assert_eq!(found, ["src/a.rs", "src/b.ts"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}

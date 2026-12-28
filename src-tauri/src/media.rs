//! Médias des agents de l'orchestrateur : captures d'écran et autres images, vidéos ou sons
//! qu'un agent regarde (outil Read), reçoit d'un outil (image dans la réponse d'un MCP) ou
//! produit par une commande (chemin dans la commande ou sa sortie, fichier modifié pendant
//! l'appel). Repérés en direct dans son flux `stream-json`, copiés dans `.ideuh/media/`
//! (ce qui est dans /tmp disparaît vite), listés par graphe et par nœud.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;
use sha2::Digest;
use tauri::AppHandle;

use crate::core::ProjectEvent;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Slash;
use crate::tasks::{STATE_DIR, open_db, sql};

/// Au-delà, un fichier n'est pas copié (vidéo énorme, image disque…).
const MAX_BYTES: u64 = 200 * 1024 * 1024;

const EXTENSIONS: [&str; 18] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "mp4", "m4v", "webm", "mkv", "mov", "ogv", "mp3", "wav", "ogg",
    "flac", "m4a",
];

fn is_media(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Chemins de médias cités dans un texte (commande, sortie) : `shot.png`, `/tmp/a b.png` entre
/// guillemets, `--output=x.mp4`…
fn media_paths(text: &str) -> Vec<String> {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        let ext = EXTENSIONS.join("|");
        regex::Regex::new(&format!(
            r#"(?i)"([^"\n]+\.(?:{ext}))"|'([^'\n]+\.(?:{ext}))'|([~\w./+-]+\.(?:{ext}))\b"#
        ))
        .unwrap()
    });
    let mut out: Vec<String> = Vec::new();
    for c in RE.captures_iter(text) {
        let p = c
            .get(1)
            .or_else(|| c.get(2))
            .or_else(|| c.get(3))
            .unwrap()
            .as_str()
            .to_string();
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn resolve(cwd: &Path, p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    cwd.join(p)
}

/// Ce que l'agent a fait du média.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    /// Regardé (outil Read).
    Read,
    /// Produit par une commande.
    Written,
    /// Reçu d'un outil (image dans sa réponse).
    Received,
}

impl Action {
    fn column(self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Written => "written",
            Action::Received => "received",
        }
    }
}

struct Pending {
    tool: String,
    /// Fichier ouvert par Read.
    read: Option<PathBuf>,
    /// Médias cités par la commande.
    cited: Vec<PathBuf>,
    started: SystemTime,
}

/// Repère les médias dans le flux d'un agent, au fil des lignes.
pub struct Collector {
    root: PathBuf,
    graph: i64,
    node: String,
    cwd: PathBuf,
    pending: HashMap<String, Pending>,
}

impl Collector {
    pub fn new(root: &Path, graph: i64, node: &str, cwd: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            graph,
            node: node.to_string(),
            cwd: cwd.to_path_buf(),
            pending: HashMap::new(),
        }
    }

    /// Une ligne du flux ; renvoie le nom des médias ajoutés.
    pub fn feed(&mut self, db: &Connection, v: &Value) -> Vec<String> {
        let mut added = Vec::new();
        let items = v["message"]["content"].as_array().cloned().unwrap_or_default();
        match v["type"].as_str() {
            Some("assistant") => {
                for item in items.iter().filter(|i| i["type"] == "tool_use") {
                    let (Some(id), Some(tool)) = (item["id"].as_str(), item["name"].as_str()) else {
                        continue;
                    };
                    let input = &item["input"];
                    let read = (tool == "Read")
                        .then(|| input["file_path"].as_str())
                        .flatten()
                        .filter(|p| is_media(p))
                        .map(|p| resolve(&self.cwd, p));
                    let cited = input["command"]
                        .as_str()
                        .map(|c| media_paths(c).iter().map(|p| resolve(&self.cwd, p)).collect())
                        .unwrap_or_default();
                    self.pending.insert(
                        id.to_string(),
                        Pending {
                            tool: tool.to_string(),
                            read,
                            cited,
                            started: SystemTime::now(),
                        },
                    );
                }
            }
            Some("user") => {
                for item in items.iter().filter(|i| i["type"] == "tool_result") {
                    let Some(p) = item["tool_use_id"].as_str().and_then(|id| self.pending.remove(id)) else {
                        continue;
                    };
                    if item["is_error"].as_bool() == Some(true) {
                        continue;
                    }
                    // Image regardée : le fichier, ou s'il n'existe plus (relecture des journaux),
                    // l'image que Claude a reçue dans la réponse.
                    if let Some(path) = &p.read
                        && path.is_file()
                    {
                        added.extend(self.copy(db, path, &p.tool, Action::Read));
                        continue;
                    }
                    for block in item["content"].as_array().into_iter().flatten() {
                        if block["type"] == "image"
                            && let Some(data) = block["source"]["data"].as_str()
                            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
                        {
                            let ext = block["source"]["media_type"]
                                .as_str()
                                .and_then(|m| m.strip_prefix("image/"))
                                .unwrap_or("png")
                                .replace("jpeg", "jpg");
                            added.extend(match &p.read {
                                Some(path) => {
                                    let name = path.file_name().map(|f| f.slash());
                                    let name = name.unwrap_or_else(|| format!("image.{ext}"));
                                    self.store_from(db, &bytes, &name, &path.slash(), &p.tool, Action::Read)
                                }
                                None => {
                                    let name = format!("{}.{ext}", p.tool.rsplit("__").next().unwrap_or("image"));
                                    self.store(db, &bytes, &name, &p.tool, Action::Received)
                                }
                            });
                        }
                    }
                    // Produit par la commande : cité dans la commande ou sa sortie, et modifié
                    // pendant l'appel (pas une image ancienne simplement mentionnée).
                    let output = crate::scheduler::tool_output_text(&item["content"]);
                    let mut paths = p.cited.clone();
                    paths.extend(media_paths(&output).iter().map(|x| resolve(&self.cwd, x)));
                    let mut seen = std::collections::HashSet::new();
                    paths.retain(|x| seen.insert(x.clone()));
                    let since = p.started - Duration::from_secs(2);
                    for path in paths {
                        let fresh = std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .is_ok_and(|t| t >= since);
                        if fresh {
                            added.extend(self.copy(db, &path, &p.tool, Action::Written));
                        }
                    }
                }
            }
            _ => {}
        }
        added
    }

    fn copy(&self, db: &Connection, path: &Path, tool: &str, action: Action) -> Option<String> {
        let size = std::fs::metadata(path).ok()?.len();
        if size == 0 || size > MAX_BYTES {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let name = path.file_name()?.slash();
        self.store_from(db, &bytes, &name, &path.slash(), tool, action)
    }

    fn store(&self, db: &Connection, bytes: &[u8], name: &str, tool: &str, action: Action) -> Option<String> {
        self.store_from(db, bytes, name, tool, tool, action)
    }

    /// Enregistre le média (une seule copie par contenu et par nœud : regardé après avoir été
    /// produit, il gagne seulement la marque « lu »). Renvoie son nom s'il est nouveau.
    fn store_from(
        &self,
        db: &Connection,
        bytes: &[u8],
        name: &str,
        source: &str,
        tool: &str,
        action: Action,
    ) -> Option<String> {
        let hash = hex::encode(sha2::Sha256::digest(bytes));
        let col = action.column();
        let known: Option<i64> = db
            .query_row(
                "SELECT id FROM graph_media WHERE graph_id = ?1 AND node_id = ?2 AND hash = ?3",
                params![self.graph, self.node, hash],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = known {
            let _ = db.execute(&format!("UPDATE graph_media SET {col} = 1 WHERE id = ?1"), [id]);
            return None;
        }
        let dir = media_dir(&self.root, self.graph).join(sanitize(&self.node));
        std::fs::create_dir_all(&dir).ok()?;
        let at = chrono::Utc::now();
        let file = dir.join(format!("{}-{}", at.format("%H%M%S%3f"), sanitize(name)));
        std::fs::write(&file, bytes).ok()?;
        let rel = file.strip_prefix(&self.root).ok()?.slash();
        db.execute(
            &format!(
                "INSERT INTO graph_media (graph_id, node_id, at, file, source, tool, size, hash, {col})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)"
            ),
            params![
                self.graph,
                self.node,
                at.timestamp(),
                rel,
                source,
                tool,
                bytes.len() as i64,
                hash
            ],
        )
        .ok()?;
        Some(name.to_string())
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn media_dir(root: &Path, graph: i64) -> PathBuf {
    root.join(STATE_DIR).join("media").join(format!("graph-{graph}"))
}

/// Médias d'un graphe dont le graphe n'existe plus (supprimé) : retirés, comme ses journaux.
pub fn cleanup(root: &Path, live: &[i64]) {
    let Ok(entries) = std::fs::read_dir(root.join(STATE_DIR).join("media")) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().slash();
        let graph = name.strip_prefix("graph-").and_then(|g| g.parse::<i64>().ok());
        if graph.is_some_and(|g| !live.contains(&g)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Liste, lecture, suppression
// ---------------------------------------------------------------------------

/// Relit les journaux des agents d'un graphe (graphe lancé avant cette fonction, média
/// manqué) : images regardées encore présentes et images reçues des outils. Renvoie le nombre
/// de médias ajoutés.
pub fn scan(root: &Path, graph: i64) -> Result<usize> {
    let db = open_db(root)?;
    let dir = crate::scheduler::logs_path(root);
    let prefix = format!("graph-{graph}-");
    let mut added = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().slash();
        let Some(node) = name.strip_prefix(&prefix).and_then(|n| n.strip_suffix(".jsonl")) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let mut c = Collector::new(root, graph, node, root);
        for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            added += c.feed(&db, &v).len();
        }
    }
    Ok(added)
}

#[tauri::command]
pub async fn graph_media_scan(root: String, id: i64, app: AppHandle) -> Result<usize> {
    let root = guard::check(&app, &root)?;
    blocking(move || scan(&root, id)).await
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub id: i64,
    pub node_id: String,
    pub at: i64,
    /// Copie dans le projet (chemin absolu).
    pub path: String,
    /// Fichier d'origine, ou outil qui l'a renvoyé.
    pub source: String,
    pub tool: String,
    pub size: i64,
    pub read: bool,
    pub written: bool,
    pub received: bool,
    pub seen: bool,
    /// Miniature JPEG (chemin absolu) si elle est déjà en cache ; absente tant qu'elle n'est pas
    /// générée (tâche de fond, voir `spawn_thumbs`), pour une vidéo, un son ou une image illisible.
    /// L'interface affiche alors une tuile, jamais l'original.
    pub thumb: Option<String>,
}

/// Bord le plus long d'une miniature, en pixels.
const THUMB_EDGE: u32 = 256;
/// Au-delà, l'image n'est pas décodée pour une miniature (mémoire).
const THUMB_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Bornes de décodage : une petite image compressée peut annoncer des dimensions énormes (bombe
/// de décompression). Au-delà, elle est traitée comme illisible.
const THUMB_MAX_SIDE: u32 = 16384;
const THUMB_MAX_ALLOC: u64 = 512 * 1024 * 1024;
/// Miniatures générées par lot : l'interface est prévenue après chaque lot.
const THUMB_BATCH: usize = 8;
const THUMB_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Une image dont on peut faire une miniature (son extension le dit ; le contenu reste à lire).
fn thumbable(file: &Path) -> bool {
    file.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| THUMB_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Emplacement de la miniature d'un média : `thumbs/<fichier>.jpg` à côté de lui.
fn thumb_path(file: &Path) -> Option<PathBuf> {
    Some(
        file.parent()?
            .join("thumbs")
            .join(format!("{}.jpg", file.file_name()?.to_str()?)),
    )
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Décode une image en respectant les bornes : dimensions et allocation plafonnées avant le
/// décodage, dépassement = image illisible.
fn decode_limited(src: &Path) -> Option<image::DynamicImage> {
    let mut limits = image::Limits::no_limits();
    limits.max_image_width = Some(THUMB_MAX_SIDE);
    limits.max_image_height = Some(THUMB_MAX_SIDE);
    limits.max_alloc = Some(THUMB_MAX_ALLOC);
    let mut reader = image::ImageReader::open(src).ok()?.with_guessed_format().ok()?;
    reader.limits(limits);
    reader.decode().ok()
}

/// Génère la miniature (JPEG, fond blanc sous la transparence) ; écriture atomique.
fn make_thumb(src: &Path, dest: &Path) -> Option<()> {
    let img = decode_limited(src)?;
    // `thumbnail` agrandit aussi : une petite image reste telle quelle.
    let small = if img.width() > THUMB_EDGE || img.height() > THUMB_EDGE {
        img.thumbnail(THUMB_EDGE, THUMB_EDGE)
    } else {
        img
    }
    .to_rgba8();
    let mut rgb = image::RgbImage::new(small.width(), small.height());
    for (x, y, p) in small.enumerate_pixels() {
        let a = u32::from(p[3]);
        let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    std::fs::create_dir_all(dest.parent()?).ok()?;
    let tmp = dest.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut out = std::fs::File::create(&tmp).ok()?;
    let done = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&rgb)
        .is_ok();
    drop(out);
    if done && std::fs::rename(&tmp, dest).is_ok() {
        Some(())
    } else {
        let _ = std::fs::remove_file(&tmp);
        None
    }
}

/// Miniature en cache et à jour (plus récente que l'original). Ne génère rien.
fn cached_thumb(file: &Path) -> Option<PathBuf> {
    if !thumbable(file) {
        return None;
    }
    let thumb = thumb_path(file)?;
    let src_time = modified(file)?;
    modified(&thumb).is_some_and(|t| t >= src_time).then_some(thumb)
}

/// Miniature à jour d'une image, générée au besoin (appelé par la tâche de fond). Une image
/// illisible laisse un repère `.none` pour ne pas être réessayée à chaque fois.
pub fn thumb_for(file: &Path) -> Option<PathBuf> {
    if let Some(t) = cached_thumb(file) {
        return Some(t);
    }
    if !thumbable(file) {
        return None;
    }
    let thumb = thumb_path(file)?;
    let src_time = modified(file)?;
    let none = thumb.with_extension("none");
    if modified(&none).is_some_and(|t| t >= src_time) {
        return None;
    }
    if std::fs::metadata(file).ok()?.len() <= THUMB_MAX_BYTES && make_thumb(file, &thumb).is_some() {
        let _ = std::fs::remove_file(&none);
        return Some(thumb);
    }
    if let Some(dir) = none.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&none, b"");
    None
}

/// Miniatures en cours de génération : une même image n'est pas traitée deux fois à la fois.
static THUMBS_RUNNING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// Génère en tâche de fond les miniatures manquantes, par petits lots hors du fil principal, et
/// prévient l'interface (« graph:media ») après chaque lot : elle relit la liste.
fn spawn_thumbs(app: AppHandle, root: PathBuf, graph: i64, missing: Vec<PathBuf>) {
    let todo: Vec<PathBuf> = {
        let mut running = THUMBS_RUNNING.lock().unwrap();
        missing.into_iter().filter(|p| running.insert(p.clone())).collect()
    };
    if todo.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        for batch in todo.chunks(THUMB_BATCH) {
            let paths = batch.to_vec();
            let made = tauri::async_runtime::spawn_blocking({
                let paths = paths.clone();
                move || paths.iter().filter(|p| thumb_for(p).is_some()).count()
            })
            .await
            .unwrap_or(0);
            {
                let mut running = THUMBS_RUNNING.lock().unwrap();
                for p in &paths {
                    running.remove(p);
                }
            }
            if made > 0 {
                crate::tabs::emit_project(&app, &root, ProjectEvent::GraphMedia { graph_id: graph });
            }
        }
    });
}

/// Retire la miniature d'un média (et son repère d'échec).
fn remove_thumb(file: &Path) {
    if let Some(t) = thumb_path(file) {
        let _ = std::fs::remove_file(t.with_extension("none"));
        let _ = std::fs::remove_file(t);
    }
}

pub fn list(root: &Path, graph: i64) -> Result<Vec<MediaItem>> {
    let db = open_db(root)?;
    let mut stmt = db
        .prepare(
            "SELECT id, node_id, at, file, source, tool, size, read, written, received, seen
             FROM graph_media WHERE graph_id = ?1 ORDER BY at DESC, id DESC",
        )
        .map_err(sql)?;
    stmt.query_map([graph], |r| {
        Ok(MediaItem {
            id: r.get(0)?,
            node_id: r.get(1)?,
            at: r.get(2)?,
            path: root.join(r.get::<_, String>(3)?).slash(),
            source: r.get(4)?,
            tool: r.get(5)?,
            size: r.get(6)?,
            read: r.get(7)?,
            written: r.get(8)?,
            received: r.get(9)?,
            seen: r.get(10)?,
            thumb: None,
        })
    })
    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
    .map_err(sql)
    .map(|mut items| {
        for m in &mut items {
            m.thumb = cached_thumb(Path::new(&m.path)).map(|t| t.slash());
        }
        items
    })
}

/// Supprime des médias (fichiers et liste) ; `ids` vide : tous ceux du graphe, ou du nœud.
pub fn delete(root: &Path, graph: i64, node: Option<&str>, ids: &[i64]) -> Result<usize> {
    let items: Vec<MediaItem> = list(root, graph)?
        .into_iter()
        .filter(|m| node.is_none_or(|n| m.node_id == n))
        .filter(|m| ids.is_empty() || ids.contains(&m.id))
        .collect();
    let db = open_db(root)?;
    for m in &items {
        let _ = std::fs::remove_file(&m.path);
        remove_thumb(Path::new(&m.path));
        db.execute("DELETE FROM graph_media WHERE id = ?1", [m.id])
            .map_err(sql)?;
    }
    Ok(items.len())
}

#[tauri::command]
pub async fn graph_media(root: String, id: i64, app: AppHandle) -> Result<Vec<MediaItem>> {
    let root = guard::check(&app, &root)?;
    let items = blocking({
        let root = root.clone();
        move || list(&root, id)
    })
    .await?;
    let missing = items
        .iter()
        .filter(|m| m.thumb.is_none() && thumbable(Path::new(&m.path)))
        .map(|m| PathBuf::from(&m.path))
        .collect();
    spawn_thumbs(app, root, id, missing);
    Ok(items)
}

/// Médias vus (un nœud, ou tout le graphe) : la pastille « nouveau » s'éteint.
#[tauri::command]
pub async fn graph_media_seen(root: String, id: i64, node: Option<String>, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        open_db(&root)?
            .execute(
                "UPDATE graph_media SET seen = 1 WHERE graph_id = ?1 AND (?2 IS NULL OR node_id = ?2)",
                params![id, node],
            )
            .map_err(sql)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn graph_media_delete(
    root: String,
    id: i64,
    node: Option<String>,
    ids: Vec<i64>,
    app: AppHandle,
) -> Result<usize> {
    let root = guard::check(&app, &root)?;
    if ids.is_empty() && node.is_none() && id <= 0 {
        return Err(Error::msg("graphe inconnu"));
    }
    blocking(move || delete(&root, id, node.as_deref(), &ids)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_media_paths() {
        assert_eq!(
            media_paths(r#"import -window root /tmp/shot.png && cp "out dir/a b.JPG" x; ffmpeg -o=clip.mp4"#),
            ["/tmp/shot.png", "out dir/a b.JPG", "clip.mp4"]
        );
        assert!(media_paths("cargo build --release").is_empty());
    }

    #[test]
    fn collects_read_written_and_received_media() {
        let root = std::env::temp_dir().join(format!("ideuh-media-{}", uuid::Uuid::new_v4()));
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        let db = open_db(&root).unwrap();
        let mut c = Collector::new(&root, 7, "t1", &wt);
        let use_ = |id: &str, name: &str, input: Value| json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]}});
        let result = |id: &str, content: Value| json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":content}]}});
        // Une commande produit une capture (chemin relatif au worktree).
        c.feed(
            &db,
            &use_("a", "Bash", json!({"command": "import -window root shot.png"})),
        );
        std::fs::write(wt.join("shot.png"), b"PNG1").unwrap();
        let added = c.feed(&db, &result("a", json!("")));
        assert_eq!(added, ["shot.png"]);
        // Puis l'agent la regarde : même contenu, une seule entrée, marquée lue aussi.
        c.feed(&db, &use_("b", "Read", json!({"file_path": wt.join("shot.png")})));
        assert!(
            c.feed(
                &db,
                &result(
                    "b",
                    json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"UE5HMQ=="}}])
                )
            )
            .is_empty()
        );
        // Un outil MCP renvoie une image dans sa réponse.
        c.feed(&db, &use_("c", "mcp__blender__get_screenshot", json!({})));
        let png = base64::engine::general_purpose::STANDARD.encode(b"other");
        assert_eq!(
            c.feed(
                &db,
                &result(
                    "c",
                    json!([{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":png}}])
                )
            ),
            ["get_screenshot.jpg"]
        );
        // Image regardée puis effacée (relecture des journaux) : l'image reçue par Claude.
        c.feed(&db, &use_("e", "Read", json!({"file_path": wt.join("gone.png")})));
        let gone = base64::engine::general_purpose::STANDARD.encode(b"gone");
        assert_eq!(
            c.feed(
                &db,
                &result(
                    "e",
                    json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":gone}}])
                )
            ),
            ["gone.png"]
        );
        // Une image ancienne seulement citée n'est pas « produite ».
        std::fs::write(wt.join("old.png"), b"old").unwrap();
        let past = std::fs::File::options().write(true).open(wt.join("old.png")).unwrap();
        past.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        c.feed(&db, &use_("d", "Bash", json!({"command": "ls old.png"})));
        assert!(c.feed(&db, &result("d", json!("old.png"))).is_empty());

        let items = list(&root, 7).unwrap();
        assert_eq!(items.len(), 3);
        let gone = items.iter().find(|m| m.source.ends_with("gone.png")).unwrap();
        assert!(gone.read && !gone.received);
        let shot = items.iter().find(|m| m.source.ends_with("shot.png")).unwrap();
        assert!(shot.written && shot.read && !shot.received && !shot.seen);
        assert_eq!(std::fs::read(&shot.path).unwrap(), b"PNG1");
        let mcp = items.iter().find(|m| m.received).unwrap();
        assert_eq!(mcp.tool, "mcp__blender__get_screenshot");
        // Suppression d'un média, puis de tout le nœud.
        assert_eq!(delete(&root, 7, None, &[shot.id]).unwrap(), 1);
        assert!(!Path::new(&shot.path).exists());
        // Contenu non décodable : pas de miniature (repli sur l'original).
        assert!(shot.thumb.is_none() && mcp.thumb.is_none());
        assert_eq!(delete(&root, 7, Some("t1"), &[]).unwrap(), 2);
        assert!(list(&root, 7).unwrap().is_empty());
        // Base fermée avant le ménage : Windows ne supprime pas un fichier ouvert.
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn oversized_images_are_unreadable_for_thumbnails() {
        let root = std::env::temp_dir().join(format!("ideuh-bomb-{}", uuid::Uuid::new_v4()));
        let db = open_db(&root).unwrap();
        let c = Collector::new(&root, 11, "t1", &root);
        // Largeur au-delà de la borne : le fichier reste minuscule, la décompression non.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(THUMB_MAX_SIDE + 1, 1))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(png.len() < 1024 * 1024);
        c.store_from(&db, &png, "wide.png", "wide.png", "Read", Action::Read)
            .unwrap();
        let items = list(&root, 11).unwrap();
        let wide = &items[0];
        // Le décodage sans bornes la lirait : c'est bien la borne qui la refuse.
        assert!(image::open(&wide.path).is_ok());
        assert!(thumb_for(Path::new(&wide.path)).is_none());
        assert!(
            thumb_path(Path::new(&wide.path))
                .unwrap()
                .with_extension("none")
                .exists()
        );
        assert!(list(&root, 11).unwrap()[0].thumb.is_none());
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn thumbnails_are_generated_cached_invalidated_and_removed() {
        let root = std::env::temp_dir().join(format!("ideuh-thumb-{}", uuid::Uuid::new_v4()));
        let db = open_db(&root).unwrap();
        let c = Collector::new(&root, 9, "t1", &root);
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(1000, 500, image::Rgba([200, 30, 30, 255])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        c.store_from(&db, &png, "big.png", "big.png", "Read", Action::Read)
            .unwrap();
        c.store_from(&db, b"not an image", "bad.png", "bad.png", "Read", Action::Read)
            .unwrap();
        // La liste ne génère rien : tant que la tâche de fond ne l'a pas fait, pas de miniature.
        let items = list(&root, 9).unwrap();
        assert!(items.iter().all(|m| m.thumb.is_none()));
        let big = items.iter().find(|m| m.source == "big.png").unwrap();
        let bad = items.iter().find(|m| m.source == "bad.png").unwrap();
        assert!(thumb_for(Path::new(&big.path)).is_some());
        assert!(thumb_for(Path::new(&bad.path)).is_none());
        let items = list(&root, 9).unwrap();
        let big = items.iter().find(|m| m.source == "big.png").unwrap();
        let thumb = PathBuf::from(big.thumb.as_ref().unwrap());
        assert!(thumb.starts_with(root.join(STATE_DIR).join("media")) && thumb.exists());
        let t = image::open(&thumb).unwrap();
        assert_eq!((t.width(), t.height()), (256, 128));
        assert!(std::fs::metadata(&thumb).unwrap().len() < png.len() as u64);
        let bad = items.iter().find(|m| m.source == "bad.png").unwrap();
        assert!(bad.thumb.is_none());

        // En cache : le fichier n'est pas refait.
        let first = std::fs::metadata(&thumb).unwrap().modified().unwrap();
        assert!(list(&root, 9).unwrap().iter().any(|m| m.thumb.is_some()));
        assert_eq!(std::fs::metadata(&thumb).unwrap().modified().unwrap(), first);

        // Original modifié (plus récent) : miniature refaite.
        let mut small = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 20))
            .write_to(&mut std::io::Cursor::new(&mut small), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&big.path, &small).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&big.path)
            .unwrap()
            .set_modified(first + Duration::from_secs(5))
            .unwrap();
        assert!(thumb_for(Path::new(&big.path)).is_some());
        assert_eq!(image::open(&thumb).unwrap().width(), 40);

        // Suppression du média : miniature retirée avec lui.
        assert_eq!(delete(&root, 9, None, &[big.id]).unwrap(), 1);
        assert!(!thumb.exists());
        // Nettoyage du graphe : tout le dossier, miniatures comprises.
        let kept = list(&root, 9).unwrap();
        assert_eq!(kept.len(), 1);
        cleanup(&root, &[]);
        assert!(!media_dir(&root, 9).exists());
        drop(db);
        crate::test_util::remove_dir(root);
    }
}

//! Médias des agents de l'orchestrateur : captures d'écran et autres images, vidéos ou sons
//! qu'un agent regarde (outil Read), reçoit d'un outil (image dans la réponse d'un MCP) ou
//! produit par une commande (chemin dans la commande ou sa sortie, fichier modifié pendant
//! l'appel). Repérés en direct dans son flux `stream-json`, copiés dans `.ideuh/media/`
//! (ce qui est dans /tmp disparaît vite), listés par graphe et par nœud.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use base64::Engine;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;
use sha2::Digest;
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::guard;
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
                                    let name = path.file_name().map(|f| f.to_string_lossy().into_owned());
                                    let name = name.unwrap_or_else(|| format!("image.{ext}"));
                                    self.store_from(db, &bytes, &name, &path.to_string_lossy(), &p.tool, Action::Read)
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
        let name = path.file_name()?.to_string_lossy().into_owned();
        self.store_from(db, &bytes, &name, &path.to_string_lossy(), tool, action)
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
        let rel = file.strip_prefix(&self.root).ok()?.to_string_lossy().into_owned();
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
        let name = e.file_name().to_string_lossy().into_owned();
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
        let name = e.file_name().to_string_lossy().into_owned();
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
            path: root.join(r.get::<_, String>(3)?).to_string_lossy().into_owned(),
            source: r.get(4)?,
            tool: r.get(5)?,
            size: r.get(6)?,
            read: r.get(7)?,
            written: r.get(8)?,
            received: r.get(9)?,
            seen: r.get(10)?,
        })
    })
    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
    .map_err(sql)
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
        db.execute("DELETE FROM graph_media WHERE id = ?1", [m.id])
            .map_err(sql)?;
    }
    Ok(items.len())
}

#[tauri::command]
pub async fn graph_media(root: String, id: i64, app: AppHandle) -> Result<Vec<MediaItem>> {
    let root = guard::check(&app, &root)?;
    blocking(move || list(&root, id)).await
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
        assert_eq!(delete(&root, 7, Some("t1"), &[]).unwrap(), 2);
        assert!(list(&root, 7).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}

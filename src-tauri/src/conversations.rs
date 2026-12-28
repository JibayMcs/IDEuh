//! Registre des conversations Claude Code propre à l'IDE.
//!
//! On ne touche pas au stockage interne de Claude (`~/.claude/projects/<chemin encodé>/<id>.jsonl`) :
//! on le lit seulement pour retrouver les sessions et leur titre. Notre `.ideuh/conversations/index.json`
//! ajoute ce que Claude ne sait pas (titre choisi, branche de création, masquage…).
//!
//! Astuce clé : on génère nous-mêmes l'UUID et on lance `claude --session-id <uuid>`,
//! ce qui nous donne l'identifiant tout de suite, sans devoir le deviner après coup.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::context::{self, ContextCache, Turn};
use crate::error::{Error, Result};
use crate::guard;
use crate::orchestrator::Executor;
use crate::platform::Slash;
use crate::settings::ContextWindow;

const INDEX: &str = "index.json";

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub id: String,
    /// Titre choisi par l'utilisateur ; sinon on affiche celui déduit du transcript Claude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_opened: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Assistant de la conversation (Claude par défaut, pour les index d'avant).
    #[serde(default = "claude_engine")]
    pub engine: Executor,
    /// Codex : identifiant de sa session, connu une fois son journal apparu (Codex le choisit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_id: Option<String>,
}

fn claude_engine() -> Executor {
    Executor::Claude
}

impl IndexEntry {
    fn new(id: String) -> Self {
        Self {
            id,
            title: None,
            created_at: Utc::now(),
            branch: None,
            last_opened: None,
            hidden: false,
            engine: Executor::Claude,
            codex_id: None,
        }
    }

    /// Journal de la conversation (transcript de Claude ou de Codex).
    fn journal(&self, root: &Path) -> Option<PathBuf> {
        match self.engine {
            Executor::Claude => transcript_path(root, &self.id),
            _ => self.codex_id.as_deref().and_then(crate::codex_sessions::journal_of),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct Index {
    #[serde(default = "index_version")]
    pub version: u32,
    #[serde(default)]
    pub sessions: Vec<IndexEntry>,
}

fn index_version() -> u32 {
    1
}

/// Vue fusionnée (index + transcript Claude) envoyée au frontend.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub branch: Option<String>,
    pub last_activity: DateTime<Utc>,
    /// Claude a déjà écrit un transcript → on peut faire `--resume`.
    pub has_transcript: bool,
    /// Présente dans notre index (sinon : session lancée hors de l'IDE).
    pub tracked: bool,
    /// Créée mais jamais utilisée (ni prompt, ni titre) : l'UI ne l'affiche que si son onglet est ouvert.
    pub empty: bool,
    /// Claude ou Codex.
    pub engine: Executor,
    /// Taille du contexte au dernier tour ; absente si le transcript ne la donne pas.
    pub context: Option<context::ContextUsage>,
    /// Poids sur le disque : transcript (ou journal) plus son dossier compagnon, en octets.
    pub disk_bytes: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Session lancée sans aucune demande de permission (switch « bypass » actif).
    pub bypass: bool,
    /// Plugin intégré d'IDEuh chargé au lancement (`/ideuh:handoff` disponible).
    pub plugin: bool,
}

/// Titre extrait d'un transcript, avec la (mtime, taille) du fichier au moment de la lecture.
type CachedTitle = (SystemTime, u64, Option<String>);

/// Cache des titres extraits des transcripts, invalidé quand le fichier change.
#[derive(Default, Clone)]
pub struct TitleCache(Arc<Mutex<HashMap<PathBuf, CachedTitle>>>);

// ---------------------------------------------------------------------------
// Chemins
// ---------------------------------------------------------------------------

/// Index des conversations. Tant que la migration vers `.ideuh/` n'a pas déplacé l'ancien
/// (reportée : graphe actif…), c'est lui qui est lu et mis à jour, la migration le reprendra.
fn index_path(root: &Path) -> PathBuf {
    let new = crate::tasks::conversations_dir(root).join(INDEX);
    let old = root.join(crate::tasks::LEGACY_CONVERSATIONS_DIR).join(INDEX);
    if !new.exists() && old.exists() { old } else { new }
}

/// Claude Code range les sessions dans `~/.claude/projects/` en remplaçant
/// tout caractère non alphanumérique du chemin du projet par `-`.
pub fn encode_project_path(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Dossier de données de Claude Code (`~/.claude`, ou `CLAUDE_CONFIG_DIR`).
pub fn claude_home() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
}

pub fn claude_sessions_dir(root: &Path) -> Option<PathBuf> {
    Some(claude_home()?.join("projects").join(encode_project_path(root)))
}

pub fn transcript_path(root: &Path, id: &str) -> Option<PathBuf> {
    claude_sessions_dir(root).map(|d| d.join(format!("{id}.jsonl")))
}

/// Trouve le binaire `claude`. Une app lancée depuis le bureau n'hérite pas forcément
/// du PATH du shell (ex. `~/.local/bin`), d'où les emplacements de repli.
/// Binaire de Claude à lancer, ou une erreur qui dit pourquoi il est introuvable (plutôt que
/// l'échec obscur du lancement) : lien `~/.local/bin/claude` cassé, Claude Code absent.
pub fn claude_program(configured: &str) -> Result<String> {
    let program = resolve_claude(configured);
    let path = Path::new(&program);
    if path.is_absolute() && path.is_file() {
        return Ok(program);
    }
    if !configured.trim().is_empty() {
        return Err(Error::msg(format!(
            "claude introuvable : « {program} » (Préférences > Claude > binaire) n'existe pas"
        )));
    }
    if let Some(link) = dirs::home_dir().map(|h| h.join(".local/bin/claude"))
        && std::fs::symlink_metadata(&link).is_ok()
        && !link.exists()
    {
        let target = std::fs::read_link(&link)
            .map(|t| t.display().to_string())
            .unwrap_or_default();
        return Err(Error::msg(format!(
            "claude introuvable : {} pointe vers {target}, qui n'existe plus. Réparez le lien (ln -sfn \
             ~/.local/share/claude/versions/<version> ~/.local/bin/claude) ou réinstallez Claude Code \
             (curl -fsSL https://claude.ai/install.sh | bash).",
            link.display()
        )));
    }
    #[cfg(unix)]
    let install = "curl -fsSL https://claude.ai/install.sh | bash";
    #[cfg(windows)]
    let install = "dans PowerShell : irm https://claude.ai/install.ps1 | iex";
    Err(Error::msg(format!(
        "claude introuvable (PATH, ~/.local/bin, ~/.claude/local…) : installez Claude Code \
         ({install}) ou indiquez son chemin dans Préférences > Claude."
    )))
}

pub fn resolve_claude(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.trim().to_string();
    }
    if let Ok(p) = std::env::var("IDEUH_CLAUDE_BIN") {
        return p;
    }
    if let Some(paths) = crate::process::user_path()
        && let Some(candidate) = crate::platform::find_in(std::env::split_paths(&paths), "claude")
    {
        return candidate.slash();
    }
    #[cfg(unix)]
    const USER_PATHS: [&str; 4] = [
        ".local/bin/claude",
        ".claude/local/claude",
        ".npm-global/bin/claude",
        ".bun/bin/claude",
    ];
    // Installateur natif (`~/.local/bin/claude.exe`), npm, bun.
    #[cfg(windows)]
    const USER_PATHS: [&str; 4] = [
        ".local/bin/claude.exe",
        ".claude/local/claude.exe",
        "AppData/Roaming/npm/claude.cmd",
        ".bun/bin/claude.exe",
    ];
    if let Some(home) = dirs::home_dir() {
        for rel in USER_PATHS {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return candidate.slash();
            }
        }
    }
    "claude".into()
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

fn load_index(root: &Path) -> Result<Index> {
    match std::fs::read_to_string(index_path(root)) {
        Ok(s) => Ok(serde_json::from_str(&s)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index {
            version: 1,
            sessions: vec![],
        }),
        Err(e) => Err(e.into()),
    }
}

fn save_index(root: &Path, index: &Index) -> Result<()> {
    let path = index_path(root);
    let dir = path.parent().unwrap_or(root);
    if path.starts_with(root.join(crate::tasks::STATE_DIR)) {
        crate::tasks::ensure_state_dir(root)?;
    }
    std::fs::create_dir_all(dir)?;
    // Écriture atomique : un crash pendant la sauvegarde ne doit pas corrompre l'index.
    let tmp = dir.join(".index.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(index)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// Sérialise les lecture-modification-écriture de l'index entre commandes concurrentes (et la
/// migration, qui déplace l'ancien index).
pub(crate) static INDEX_LOCK: Mutex<()> = Mutex::new(());

fn update_index(root: &Path, f: impl FnOnce(&mut Index) -> Result<()>) -> Result<()> {
    let _guard = INDEX_LOCK.lock().unwrap();
    let mut index = load_index(root)?;
    f(&mut index)?;
    save_index(root, &index)
}

/// À l'ouverture d'un projet : complète le `.gitignore` d'un `.ideuh/` existant. Rien n'est créé
/// dans un projet sans `.ideuh/` : l'index naît à sa première écriture.
pub fn init(root: &Path) -> Result<()> {
    if root.join(crate::tasks::STATE_DIR).is_dir() {
        crate::tasks::ensure_state_dir(root)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lecture des transcripts Claude
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    summary: Option<String>,
    #[serde(rename = "lastPrompt")]
    last_prompt: Option<String>,
}

/// Message d'une conversation, pour l'aperçu d'une session pas encore relancée.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TailMessage {
    /// `user` ou `assistant`.
    pub role: String,
    pub text: String,
}

/// Fin de transcript lue pour l'aperçu : assez pour une dizaine d'échanges, même longs.
const TAIL_BYTES: u64 = 3_000_000;

/// Derniers messages d'une conversation (tes messages et les réponses de Claude, sans le détail
/// des outils ni les messages internes), lus à la fin de son transcript.
pub fn tail_messages(path: &Path, limit: usize) -> Vec<TailMessage> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = File::open(path) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL_BYTES);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let text = String::from_utf8_lossy(&buf);
    // Première ligne peut-être coupée : ignorée.
    let lines = text.lines().skip(usize::from(start > 0));
    let mut out: Vec<TailMessage> = Vec::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let role = v["type"].as_str().unwrap_or("");
        if !(role == "user" || role == "assistant") || v["isMeta"].as_bool() == Some(true) {
            continue;
        }
        let content = &v["message"]["content"];
        let text = match content {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(items) => items
                .iter()
                .filter(|i| i["type"] == "text")
                .filter_map(|i| i["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let text = text.trim();
        // Sorties de commandes et rappels du système : pas des messages.
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        out.push(TailMessage {
            role: role.to_string(),
            text: text.to_string(),
        });
    }
    let skip = out.len().saturating_sub(limit);
    out.split_off(skip)
}

/// Aperçu d'une session Claude : ses derniers messages.
#[tauri::command]
pub async fn conversation_tail(root: String, id: String, app: AppHandle) -> Result<Vec<TailMessage>> {
    let root = crate::guard::check(&app, &root)?;
    crate::error::blocking(move || {
        let entry = load_index(&root)?.sessions.into_iter().find(|s| s.id == id);
        Ok(match entry {
            Some(e) if e.engine != Executor::Claude => e
                .journal(&root)
                .map(|p| crate::codex_sessions::tail_messages(&p, 10))
                .unwrap_or_default(),
            _ => transcript_path(&root, &id)
                .map(|p| tail_messages(&p, 10))
                .unwrap_or_default(),
        })
    })
    .await
}

/// Déduit un titre lisible d'un transcript, par ordre de préférence :
/// titre personnalisé (`/rename`) > titre généré par Claude > résumé > premier prompt.
fn transcript_title(path: &Path) -> Option<String> {
    let reader = BufReader::new(File::open(path).ok()?);
    let (mut custom, mut ai, mut summary, mut prompt) = (None, None, None, None);
    for line in reader.lines().map_while(std::result::Result::ok) {
        // Filtre bon marché avant de parser : la plupart des lignes sont des messages volumineux.
        let interesting = line.contains("custom-title")
            || line.contains("ai-title")
            || line.contains("\"summary\"")
            || (prompt.is_none() && line.contains("last-prompt"));
        if !interesting {
            continue;
        }
        let Ok(l) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        match l.kind.as_deref() {
            Some("custom-title") => custom = l.custom_title.or(custom),
            Some("ai-title") => ai = l.ai_title.or(ai),
            Some("summary") => summary = l.summary.or(summary),
            Some("last-prompt") if prompt.is_none() => prompt = l.last_prompt,
            _ => {}
        }
    }
    custom
        .or(ai)
        .or(summary)
        .or(prompt.map(|p| truncate(p.lines().next().unwrap_or_default(), 60)))
        .filter(|t| !t.trim().is_empty())
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>().trim_end())
    }
}

impl TitleCache {
    fn title(&self, engine: Executor, path: &Path, meta: &std::fs::Metadata) -> Option<String> {
        let mtime = meta.modified().ok()?;
        let len = meta.len();
        if let Some((m, l, t)) = self.0.lock().unwrap().get(path)
            && *m == mtime
            && *l == len
        {
            return t.clone();
        }
        let title = match engine {
            Executor::Claude => transcript_title(path),
            _ => crate::codex_sessions::title(path),
        };
        self.0
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), (mtime, len, title.clone()));
        title
    }
}

/// Contexte et poids d'une conversation, d'après son transcript (Claude) ou son journal (Codex).
/// Le dossier compagnon d'un transcript Claude (`<id>/`) porte les sous-agents et résultats d'outils.
fn usage_of(engine: Executor, path: &Path, meta: &std::fs::Metadata, ctx: &ContextCache) -> (Option<Turn>, u64) {
    match engine {
        Executor::Claude => (
            ctx.get(path, meta, context::claude_context),
            ctx.disk_bytes(path, meta, Some(&path.with_extension(""))),
        ),
        _ => (
            ctx.get(path, meta, crate::codex_sessions::context_of),
            ctx.disk_bytes(path, meta, None),
        ),
    }
}

fn list(root: &Path, cache: &TitleCache, ctx: &ContextCache, pref: ContextWindow) -> Result<Vec<Conversation>> {
    list_in(root, claude_sessions_dir(root), cache, ctx, pref)
}

/// [`list`] avec les transcripts Claude lus dans `sessions_dir` (un dossier temporaire en test).
fn list_in(
    root: &Path,
    sessions_dir: Option<PathBuf>,
    cache: &TitleCache,
    ctx: &ContextCache,
    pref: ContextWindow,
) -> Result<Vec<Conversation>> {
    let index = load_index(root)?;

    // Transcripts présents sur disque : id -> métadonnées.
    let mut transcripts: HashMap<String, (PathBuf, std::fs::Metadata)> = HashMap::new();
    if let Some(dir) = &sessions_dir
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "jsonl")
                && let (Some(stem), Ok(meta)) = (p.file_stem(), e.metadata())
            {
                transcripts.insert(stem.slash(), (p, meta));
            }
        }
    }

    let mut out = Vec::new();
    // Dernier tour de chaque conversation, dans l'ordre de `out` : résolu après l'apprentissage des fenêtres.
    let mut turns: Vec<Option<Turn>> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // Sessions de Codex du projet (journaux de ~/.codex), et celles déjà rattachées.
    let codex = crate::codex_sessions::sessions_in(root);
    for e in &index.sessions {
        if let Some(c) = &e.codex_id {
            crate::codex_sessions::claim(c);
            seen.insert(c.clone());
        }
    }
    let codex_journals: HashMap<String, (PathBuf, std::fs::Metadata)> = codex
        .iter()
        .filter_map(|s| Some((s.id.clone(), (s.path.clone(), std::fs::metadata(&s.path).ok()?))))
        .collect();

    for entry in &index.sessions {
        seen.insert(entry.id.clone());
        if entry.hidden {
            continue;
        }
        let transcript = match entry.engine {
            Executor::Claude => transcripts.get(&entry.id),
            _ => entry.codex_id.as_ref().and_then(|c| codex_journals.get(c)),
        };
        let derived = transcript.and_then(|(p, m)| cache.title(entry.engine, p, m));
        let (context, disk_bytes) = transcript
            .map(|(p, m)| usage_of(entry.engine, p, m, ctx))
            .unwrap_or((None, 0));
        let modified = transcript
            .and_then(|(_, m)| m.modified().ok())
            .map(DateTime::<Utc>::from);
        turns.push(context);
        out.push(Conversation {
            id: entry.id.clone(),
            title: entry
                .title
                .clone()
                .or(derived)
                .unwrap_or_else(|| "Nouvelle conversation".into()),
            created_at: entry.created_at,
            branch: entry.branch.clone(),
            last_activity: [Some(entry.created_at), entry.last_opened, modified]
                .into_iter()
                .flatten()
                .max()
                .unwrap(),
            has_transcript: transcript.is_some(),
            tracked: true,
            empty: transcript.is_none() && entry.title.is_none(),
            engine: entry.engine,
            context: None,
            disk_bytes,
        });
    }

    // Sessions de Codex lancées hors de l'IDE (`codex` dans un terminal) dans ce projet.
    for (id, (path, meta)) in &codex_journals {
        if seen.contains(id) {
            continue;
        }
        let Some(title) = cache.title(Executor::Codex, path, meta) else {
            continue;
        };
        let (context, disk_bytes) = usage_of(Executor::Codex, path, meta, ctx);
        let modified = meta
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now());
        turns.push(context);
        out.push(Conversation {
            id: id.clone(),
            title,
            created_at: codex
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.started)
                .unwrap_or(modified),
            branch: None,
            last_activity: modified,
            has_transcript: true,
            tracked: false,
            empty: false,
            engine: Executor::Codex,
            context: None,
            disk_bytes,
        });
    }

    // Sessions lancées hors de l'IDE (ex. `claude` dans un terminal) : on les montre aussi.
    for (id, (path, meta)) in &transcripts {
        if seen.contains(id) {
            continue;
        }
        let Some(title) = cache.title(Executor::Claude, path, meta) else {
            // Transcript sans aucun prompt (session ouverte puis quittée) : sans intérêt.
            continue;
        };
        let (context, disk_bytes) = usage_of(Executor::Claude, path, meta, ctx);
        let modified = meta
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now());
        let created = meta.created().map(DateTime::<Utc>::from).unwrap_or(modified);
        turns.push(context);
        out.push(Conversation {
            id: id.clone(),
            title,
            created_at: created,
            branch: None,
            last_activity: modified,
            has_transcript: true,
            tracked: false,
            empty: false,
            engine: Executor::Claude,
            context: None,
            disk_bytes,
        });
    }

    // Fenêtres : les modèles dont un contexte a dépassé 200k sont appris avant de résoudre les autres.
    ctx.learn(turns.iter().flatten());
    for (c, turn) in out.iter_mut().zip(&turns) {
        c.context = turn.as_ref().map(|t| ctx.usage(t, pref));
    }
    // Transcripts et journaux disparus : leurs contextes et poids ne sont plus gardés.
    let live: std::collections::HashSet<PathBuf> = transcripts
        .values()
        .map(|(p, _)| p.clone())
        .chain(codex_journals.values().map(|(p, _)| p.clone()))
        .collect();
    ctx.retain(root, live);

    out.sort_by_key(|c| std::cmp::Reverse(c.last_activity));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn conversations_list(
    root: String,
    app: AppHandle,
    cache: State<'_, TitleCache>,
    ctx: State<'_, ContextCache>,
    settings: State<'_, crate::settings::SettingsState>,
) -> Result<Vec<Conversation>> {
    let pref = settings.get().claude.context_window;
    list(&guard::check(&app, &root)?, &cache, &ctx, pref)
}

#[tauri::command]
pub async fn conversation_create(
    root: String,
    title: Option<String>,
    engine: Option<Executor>,
    app: AppHandle,
    settings: State<'_, crate::settings::SettingsState>,
) -> Result<String> {
    let root = guard::check(&app, &root)?;
    let id = uuid::Uuid::new_v4().to_string();
    let entry = IndexEntry {
        title: title.filter(|t| !t.trim().is_empty()),
        branch: crate::git::status(&root).ok().and_then(|s| s.branch),
        // Pas encore de modèle local en interactif : Codex prend alors son modèle par défaut.
        engine: match engine.unwrap_or(settings.get().assistants.conversations) {
            Executor::Claude => Executor::Claude,
            _ => Executor::Codex,
        },
        ..IndexEntry::new(id.clone())
    };
    update_index(&root, |idx| {
        idx.sessions.push(entry);
        Ok(())
    })?;
    Ok(id)
}

/// Prépare la commande d'une conversation et note son ouverture. Claude : `--resume` s'il a
/// déjà un transcript, sinon `--session-id` pour démarrer une session neuve avec l'identifiant
/// qu'on a choisi. Codex : `codex resume <id>` une fois sa session connue, sinon `codex`.
#[tauri::command]
pub async fn conversation_launch(
    root: String,
    id: String,
    app: AppHandle,
    settings: State<'_, crate::settings::SettingsState>,
) -> Result<LaunchSpec> {
    let root = guard::check(&app, &root)?;
    uuid::Uuid::parse_str(&id).map_err(|_| Error::msg("identifiant de session invalide"))?;
    // Session de Codex lancée hors de l'IDE, ouverte depuis la liste : adoptée comme telle.
    let external_codex = crate::codex_sessions::sessions_in(&root).iter().any(|s| s.id == id);
    let mut entry = IndexEntry::new(id.clone());
    update_index(&root, |idx| {
        let now = Utc::now();
        match idx.sessions.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.last_opened = Some(now);
                s.hidden = false;
                entry = s.clone();
            }
            // Session externe ouverte depuis l'IDE : on l'adopte dans l'index.
            None => {
                entry.last_opened = Some(now);
                if external_codex {
                    entry.engine = Executor::Codex;
                    entry.codex_id = Some(id.clone());
                }
                idx.sessions.push(entry.clone());
            }
        }
        Ok(())
    })?;

    let settings = settings.get();
    let bypass = settings.security.bypass_permissions;
    if entry.engine != Executor::Claude {
        return codex_launch(&app, &root, &entry, &settings, bypass);
    }
    let has_transcript = transcript_path(&root, &id).is_some_and(|p| p.exists());
    crate::claude_cli::ensure_trusted(&root, &settings);
    let flag = if has_transcript { "--resume" } else { "--session-id" };
    let mut args = vec![flag.into(), id];
    args.extend(settings.claude.launch_args(bypass)?);
    // Orchestrateur pilotable depuis la conversation (outils mcp__ideuh__*), en plus des
    // serveurs MCP de l'utilisateur.
    if let Some(mcp) = crate::mcp::config_json(&app, &root) {
        args.extend(["--mcp-config".to_string(), mcp]);
    }
    // Plugin intégré d'IDEuh (/ideuh:handoff, /ideuh:reprise), sans rien installer.
    let plugin_args = {
        let (app, root, enabled) = (app.clone(), root.clone(), settings.plugins.claude_enabled);
        // Génération du plugin (écriture, verrou) hors du fil asynchrone.
        crate::error::blocking(move || Ok(crate::handoff::launch_args(&app, &root, enabled))).await?
    };
    let plugin = !plugin_args.is_empty();
    args.extend(plugin_args);
    // Hooks d'état (travaille / attend), ajoutés à ceux de l'utilisateur.
    if let Some(hooks) = crate::hooks::settings_value() {
        args.extend(["--settings".to_string(), crate::hooks::settings_arg("hooks", &hooks)]);
    }
    Ok(LaunchSpec {
        program: claude_program(&settings.claude.binary)?,
        args,
        bypass,
        plugin,
    })
}

/// Commande d'une conversation Codex, et suivi de sa session (rattachement, état).
fn codex_launch(
    app: &AppHandle,
    root: &Path,
    entry: &IndexEntry,
    settings: &crate::settings::Settings,
    bypass: bool,
) -> Result<LaunchSpec> {
    crate::codex_cli::ensure_trusted(root, settings);
    let mut args = Vec::new();
    if let Some(codex_id) = &entry.codex_id {
        args.extend(["resume".to_string(), codex_id.clone()]);
    }
    args.extend(crate::codex_cli::interactive_args(app, root, settings, None, bypass));
    let (r, id) = (root.to_path_buf(), entry.id.clone());
    crate::codex_sessions::follow(app, &entry.id, root, entry.codex_id.clone(), move |codex_id| {
        crate::codex_sessions::claim(codex_id);
        let _ = update_index(&r, |idx| {
            if let Some(s) = idx.sessions.iter_mut().find(|s| s.id == id) {
                s.codex_id = Some(codex_id.to_string());
            }
            Ok(())
        });
    });
    Ok(LaunchSpec {
        program: crate::codex_cli::program(&settings.tasks.codex_binary)?.slash(),
        args,
        bypass,
        plugin: false,
    })
}

#[tauri::command]
pub async fn conversation_rename(root: String, id: String, title: String, app: AppHandle) -> Result<()> {
    let title = title.trim().to_string();
    update_index(&guard::check(&app, &root)?, |idx| {
        match idx.sessions.iter_mut().find(|s| s.id == id) {
            Some(s) => s.title = (!title.is_empty()).then_some(title),
            None => idx.sessions.push(IndexEntry {
                title: (!title.is_empty()).then_some(title),
                ..IndexEntry::new(id)
            }),
        }
        Ok(())
    })
}

/// Masque une conversation de la liste. Le transcript n'est pas supprimé.
#[tauri::command]
pub async fn conversation_hide(root: String, id: String, app: AppHandle) -> Result<()> {
    update_index(&guard::check(&app, &root)?, |idx| {
        match idx.sessions.iter_mut().find(|s| s.id == id) {
            Some(s) => s.hidden = true,
            None => idx.sessions.push(IndexEntry {
                hidden: true,
                ..IndexEntry::new(id)
            }),
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn tail_keeps_prompts_and_answers() {
        let path = std::env::temp_dir().join(format!("ideuh-tail-{}.jsonl", uuid::Uuid::new_v4()));
        let lines = [
            r#"{"type":"user","message":{"content":"Corrige le bug"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Je regarde."},{"type":"tool_use","name":"Read"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"interne"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"C'est corrigé."}]}}"#,
            r#"{"type":"summary","summary":"x"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let tail = tail_messages(&path, 10);
        let got: Vec<(&str, &str)> = tail.iter().map(|m| (m.role.as_str(), m.text.as_str())).collect();
        assert_eq!(
            got,
            [
                ("user", "Corrige le bug"),
                ("assistant", "Je regarde."),
                ("assistant", "C'est corrigé.")
            ]
        );
        assert_eq!(tail_messages(&path, 1).len(), 1);
        std::fs::remove_file(path).unwrap();
    }

    use super::*;
    use std::io::Write;

    #[test]
    fn encodes_like_claude_code() {
        assert_eq!(
            encode_project_path(Path::new("/home/me/Programming/Rust/IDEuh")),
            "-home-me-Programming-Rust-IDEuh"
        );
        assert_eq!(encode_project_path(Path::new("/tmp/.mount_x")), "-tmp--mount-x");
    }

    #[test]
    fn title_priority() {
        let tmp = std::env::temp_dir().join(format!("ideuh-conv-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(
            &tmp,
            concat!(
                r#"{"type":"last-prompt","lastPrompt":"Premier prompt\nsuite"}"#,
                "\n",
                r#"{"type":"user","message":{"content":"ignore"}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Premier prompt"));

        let mut f = std::fs::OpenOptions::new().append(true).open(&tmp).unwrap();
        writeln!(f, r#"{{"type":"ai-title","aiTitle":"Titre IA"}}"#).unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Titre IA"));
        writeln!(f, r#"{{"type":"custom-title","customTitle":"Mon titre"}}"#).unwrap();
        assert_eq!(transcript_title(&tmp).as_deref(), Some("Mon titre"));
        std::fs::remove_file(tmp).unwrap();
    }

    #[test]
    fn init_keeps_conversations_out_of_git_without_exclude() {
        let tmp = std::env::temp_dir().join(format!("ideuh-excl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        git2::Repository::init(&tmp).unwrap();
        init(&tmp).unwrap();
        assert!(!tmp.join(".ideuh").exists(), "ouvrir ne crée rien");
        // La première écriture de l'index crée le dossier et son `.gitignore`.
        update_index(&tmp, |_| Ok(())).unwrap();
        init(&tmp).unwrap();
        let exclude = std::fs::read_to_string(tmp.join(".git/info/exclude")).unwrap_or_default();
        assert!(!exclude.contains("conversations"));
        assert!(tmp.join(".ideuh/conversations/index.json").exists());
        // Le dossier ne doit plus apparaître dans les changements Git.
        let st = crate::git::status(&tmp).unwrap();
        assert!(st.changes.is_empty());
        crate::test_util::remove_dir(tmp);
    }

    /// Migration reportée : l'ancien index reste lu et mis à jour, aucun index vide ne le masque.
    #[test]
    fn reads_legacy_index_until_migrated() {
        let tmp = std::env::temp_dir().join(format!("ideuh-legacy-{}", uuid::Uuid::new_v4()));
        let old = tmp.join(crate::tasks::LEGACY_CONVERSATIONS_DIR);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(
            old.join(INDEX),
            r#"{"version":1,"sessions":[{"id":"a","title":"a","createdAt":"2026-01-01T00:00:00Z"}]}"#,
        )
        .unwrap();
        init(&tmp).unwrap();
        assert!(!crate::tasks::conversations_dir(&tmp).join(INDEX).exists());
        assert_eq!(load_index(&tmp).unwrap().sessions[0].id, "a");
        update_index(&tmp, |index| {
            index.sessions[0].title = Some("b".into());
            Ok(())
        })
        .unwrap();
        assert!(!crate::tasks::conversations_dir(&tmp).join(INDEX).exists());
        let text = std::fs::read_to_string(old.join(INDEX)).unwrap();
        assert!(text.contains(r#""title": "b""#), "{text}");
        crate::test_util::remove_dir(tmp);
    }

    /// Jauge de bout en bout : chaque contexte reste sur sa conversation, les fenêtres apprises
    /// d'une conversation servent aux autres du même modèle, une conversation sans transcript n'a
    /// ni contexte ni poids, et deux projets partagent le cache sans se gêner.
    #[test]
    fn list_puts_each_context_on_its_conversation() {
        let answer = |model: &str, tokens: i64| {
            format!(
                r#"{{"type":"assistant","message":{{"model":"{model}","usage":{{"input_tokens":{tokens},"output_tokens":0}}}}}}"#
            )
        };
        let prompt = |text: &str| format!(r#"{{"type":"last-prompt","lastPrompt":"{text}"}}"#);
        let write = |dir: &Path, id: &str, lines: &[String]| {
            std::fs::write(dir.join(format!("{id}.jsonl")), lines.join("\n") + "\n").unwrap();
        };
        let tmp = std::env::temp_dir().join(format!("ideuh-list-{}", uuid::Uuid::new_v4()));
        let (root_a, root_b) = (tmp.join("a"), tmp.join("b"));
        let (dir_a, dir_b) = (tmp.join("sessions-a"), tmp.join("sessions-b"));
        for d in [&root_a, &root_b, &dir_a, &dir_b] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Projet A : « suivie » (transcript et dossier compagnon), « vide » (sans transcript),
        // « cachée », et une session lancée hors de l'IDE qui a dépassé 200k avec le même modèle.
        update_index(&root_a, |index| {
            for (id, title, hidden) in [
                ("suivie", "Suivie", false),
                ("vide", "Vide", false),
                ("cachee", "Cachée", true),
            ] {
                let mut e = IndexEntry::new(id.into());
                e.title = Some(title.into());
                e.hidden = hidden;
                index.sessions.push(e);
            }
            Ok(())
        })
        .unwrap();
        write(&dir_a, "suivie", &[prompt("Suivie"), answer("claude-x", 50_000)]);
        std::fs::create_dir_all(dir_a.join("suivie")).unwrap();
        std::fs::write(dir_a.join("suivie/outil.txt"), [0u8; 100]).unwrap();
        write(&dir_a, "cachee", &[prompt("Cachée"), answer("claude-x", 1_000)]);
        write(&dir_a, "externe", &[prompt("Externe"), answer("claude-x", 250_000)]);
        // Projet B : une session externe d'un autre modèle, en 200k.
        write(&dir_b, "autre", &[prompt("Autre"), answer("claude-y", 1_000)]);

        let (titles, ctx) = (TitleCache::default(), ContextCache::default());
        let list_a = || list_in(&root_a, Some(dir_a.clone()), &titles, &ctx, ContextWindow::Auto).unwrap();
        let list_b = || list_in(&root_b, Some(dir_b.clone()), &titles, &ctx, ContextWindow::Auto).unwrap();
        fn find<'a>(list: &'a [Conversation], id: &str) -> Option<&'a Conversation> {
            list.iter().find(|c| c.id == id)
        }
        let gauge = |c: &Conversation| c.context.as_ref().map(|u| (u.tokens, u.window));

        let check_a = |list: &[Conversation]| {
            assert_eq!(list.len(), 3, "{list:?}");
            assert!(find(list, "cachee").is_none());
            let suivie = find(list, "suivie").unwrap();
            assert!(suivie.has_transcript && suivie.tracked);
            // Appris de « externe », listée après elle : 1M.
            assert_eq!(gauge(suivie), Some((50_000, context::WINDOW_1M)));
            let len = std::fs::metadata(dir_a.join("suivie.jsonl")).unwrap().len();
            assert_eq!(suivie.disk_bytes, len + 100);
            let vide = find(list, "vide").unwrap();
            assert!(!vide.has_transcript);
            assert_eq!((gauge(vide), vide.disk_bytes), (None, 0));
            let externe = find(list, "externe").unwrap();
            assert!(!externe.tracked);
            assert_eq!(externe.title, "Externe");
            assert_eq!(gauge(externe), Some((250_000, context::WINDOW_1M)));
        };
        check_a(&list_a());
        let b = list_b();
        assert_eq!(b.len(), 1);
        assert_eq!(gauge(&b[0]), Some((1_000, context::WINDOW)));
        // Le listage de B n'a rien oublié de A, ni l'inverse.
        check_a(&list_a());
        assert_eq!(gauge(&list_b()[0]), Some((1_000, context::WINDOW)));
        crate::test_util::remove_dir(tmp);
    }
}

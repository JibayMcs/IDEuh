//! Registre des conversations propre à l'IDE.
//!
//! On ne touche pas au stockage interne des assistants : leurs transcripts et journaux sont
//! seulement lus, à travers [`crate::assistants::Assistant`], pour retrouver les sessions et leur
//! titre. Seule exception : [`delete`], à la demande de l'utilisateur, par le même trait. Notre
//! `.ideuh/conversations/index.json` ajoute ce qu'ils ne savent pas (titre choisi, branche de
//! création, masquage…).
//!
//! L'UUID d'une conversation est choisi par IDEuh ; un outil qui choisit le sien
//! ([`Assistant::tool_session`](crate::assistants::Assistant::tool_session)) a sa session
//! rattachée après coup.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::assistants::{Assistant, AssistantId, AssistantRegistry, ConversationSession, StoredSession, Trash};
use crate::context::{self, ContextCache, Turn};
use crate::core::{Core, ProjectEvent};
use crate::error::{Error, Result};
use crate::guard;
use crate::handoff::Activity;
use crate::hooks::HookEvent;
use crate::settings::ContextWindow;

const INDEX: &str = "index.json";

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub id: String,
    /// Titre choisi par l'utilisateur ; sinon on affiche celui déduit du transcript.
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
    #[serde(default = "first_engine", deserialize_with = "crate::assistants::stored_id")]
    pub engine: AssistantId,
    /// Identifiant de la session chez un outil qui le choisit, connu une fois son journal apparu.
    /// Son nom dans le fichier date du temps où seul Codex était dans ce cas.
    #[serde(default, rename = "codexId", skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
}

/// Assistant des entrées écrites avant le choix de l'assistant, et des sessions inconnues.
fn first_engine() -> AssistantId {
    AssistantId::CLAUDE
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
            engine: first_engine(),
            tool_id: None,
        }
    }

    /// Entrée d'une session absente de l'index : lancée hors de l'IDE, elle garde son assistant.
    fn adopt(root: &Path, id: String) -> Self {
        let mut entry = Self::new(id);
        if let Some(engine) = external_engine(root, &entry.id) {
            entry.engine = engine;
            entry.tool_id = Some(entry.id.clone());
        }
        entry
    }

    /// Assistant qui mène la conversation.
    fn assistant(&self) -> Arc<dyn Assistant> {
        self.engine.assistant().conversation_engine().assistant()
    }

    /// Identifiant de la session chez son outil, s'il est connu.
    fn session(&self) -> Option<&str> {
        self.assistant().tool_session(&self.id, self.tool_id.as_deref())
    }

    /// Transcript ou journal de la conversation.
    fn journal(&self, root: &Path) -> Option<PathBuf> {
        self.assistant().session_journal(root, self.session()?)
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

/// Vue fusionnée (index + transcript) envoyée au frontend.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub branch: Option<String>,
    pub last_activity: DateTime<Utc>,
    /// L'outil a déjà écrit un transcript → la session peut être reprise.
    pub has_transcript: bool,
    /// Présente dans notre index (sinon : session lancée hors de l'IDE).
    pub tracked: bool,
    /// Créée mais jamais utilisée (ni prompt, ni titre) : l'UI ne l'affiche que si son onglet est ouvert.
    pub empty: bool,
    /// Assistant de la conversation.
    pub engine: AssistantId,
    /// Commandes slash de l'assistant qui la mène ([`Capabilities::slash_commands`]).
    pub slash_commands: bool,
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
    /// Variables du terminal : elles le rattachent à la session ([`crate::handoff`]).
    pub env: Vec<(String, String)>,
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
// Titres, aperçus et contexte, lus par l'assistant de chaque conversation
// ---------------------------------------------------------------------------

/// Message d'une conversation, pour l'aperçu d'une session pas encore relancée.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TailMessage {
    /// `user` ou `assistant`.
    pub role: String,
    pub text: String,
}

/// Aperçu d'une session : ses derniers messages.
pub async fn tail(core: &Core, root: &str, id: String) -> Result<Vec<TailMessage>> {
    let root = guard::check(core, root)?;
    crate::error::blocking(move || {
        let entry = load_index(&root)?.sessions.into_iter().find(|s| s.id == id);
        let entry = entry.unwrap_or_else(|| IndexEntry::new(id));
        Ok(entry
            .journal(&root)
            .map(|p| entry.assistant().session_messages(&p, 10))
            .unwrap_or_default())
    })
    .await
}

impl TitleCache {
    fn title(&self, engine: AssistantId, path: &Path, meta: &std::fs::Metadata) -> Option<String> {
        let mtime = meta.modified().ok()?;
        let len = meta.len();
        if let Some((m, l, t)) = self.0.lock().unwrap().get(path)
            && *m == mtime
            && *l == len
        {
            return t.clone();
        }
        let title = engine.assistant().session_title(path);
        self.0
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), (mtime, len, title.clone()));
        title
    }
}

/// Contexte et poids d'une conversation, d'après son transcript ou son journal.
fn usage_of(
    assistant: &dyn Assistant,
    path: &Path,
    meta: &std::fs::Metadata,
    ctx: &ContextCache,
) -> (Option<Turn>, u64) {
    (
        ctx.get(path, meta, |p| assistant.session_context(p)),
        ctx.disk_bytes(path, meta, assistant.session_companion(path).as_deref()),
    )
}

/// Sessions enregistrées par les assistants pour un projet, avec leurs métadonnées.
type Stored = Vec<(AssistantId, Vec<(StoredSession, std::fs::Metadata)>)>;

fn stored_sessions(root: &Path) -> Stored {
    AssistantRegistry::shared()
        .iter()
        .map(|a| (a.id(), with_metadata(a.stored_sessions(root))))
        .collect()
}

fn with_metadata(sessions: Vec<StoredSession>) -> Vec<(StoredSession, std::fs::Metadata)> {
    sessions
        .into_iter()
        .filter_map(|s| {
            let meta = std::fs::metadata(&s.path).ok()?;
            Some((s, meta))
        })
        .collect()
}

/// Vrai si l'assistant qui mène une conversation de `engine` a des commandes slash.
fn slash_commands(engine: AssistantId) -> bool {
    engine
        .assistant()
        .conversation_engine()
        .assistant()
        .capabilities()
        .slash_commands
}

fn list(root: &Path, cache: &TitleCache, ctx: &ContextCache, pref: ContextWindow) -> Result<Vec<Conversation>> {
    list_in(root, &stored_sessions(root), cache, ctx, pref)
}

/// [`list`] avec les sessions des assistants données (un dossier temporaire en test).
fn list_in(
    root: &Path,
    stored: &Stored,
    cache: &TitleCache,
    ctx: &ContextCache,
    pref: ContextWindow,
) -> Result<Vec<Conversation>> {
    let index = load_index(root)?;
    let by_id: HashMap<(AssistantId, &str), &(StoredSession, std::fs::Metadata)> = stored
        .iter()
        .flat_map(|(engine, sessions)| sessions.iter().map(|s| ((*engine, s.0.id.as_str()), s)))
        .collect();

    let mut out = Vec::new();
    // Dernier tour de chaque conversation, dans l'ordre de `out` : résolu après l'apprentissage des fenêtres.
    let mut turns: Vec<Option<Turn>> = Vec::new();
    // Sessions des outils déjà listées ou rattachées.
    let mut seen = std::collections::HashSet::new();
    for e in &index.sessions {
        if let Some(tool_id) = &e.tool_id {
            e.assistant().claim_session(tool_id);
            seen.insert(tool_id.clone());
        }
    }

    for entry in &index.sessions {
        seen.insert(entry.id.clone());
        if entry.hidden {
            continue;
        }
        let assistant = entry.assistant();
        let transcript = entry.session().and_then(|s| by_id.get(&(assistant.id(), s)));
        let derived = transcript.and_then(|(s, m)| cache.title(assistant.id(), &s.path, m));
        let (context, disk_bytes) = transcript
            .map(|(s, m)| usage_of(assistant.as_ref(), &s.path, m, ctx))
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
            slash_commands: slash_commands(entry.engine),
            context: None,
            disk_bytes,
        });
    }

    // Sessions lancées hors de l'IDE (ex. `claude` ou `codex` dans un terminal) : on les montre
    // aussi.
    for (engine, sessions) in stored {
        let assistant = engine.assistant();
        for (session, meta) in sessions {
            if seen.contains(&session.id) {
                continue;
            }
            let Some(title) = cache.title(*engine, &session.path, meta) else {
                // Transcript sans aucun prompt (session ouverte puis quittée) : sans intérêt.
                continue;
            };
            let (context, disk_bytes) = usage_of(assistant.as_ref(), &session.path, meta, ctx);
            let modified = meta
                .modified()
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(|_| Utc::now());
            turns.push(context);
            out.push(Conversation {
                id: session.id.clone(),
                title,
                created_at: session.started.unwrap_or(modified),
                branch: None,
                last_activity: modified,
                has_transcript: true,
                tracked: false,
                empty: false,
                engine: *engine,
                slash_commands: slash_commands(*engine),
                context: None,
                disk_bytes,
            });
        }
    }

    // Fenêtres : les modèles dont un contexte a dépassé 200k sont appris avant de résoudre les autres.
    ctx.learn(turns.iter().flatten());
    for (c, turn) in out.iter_mut().zip(&turns) {
        c.context = turn.as_ref().map(|t| ctx.usage(t, pref));
    }
    // Transcripts et journaux disparus : leurs contextes et poids ne sont plus gardés.
    let live: std::collections::HashSet<PathBuf> = stored
        .iter()
        .flat_map(|(_, sessions)| sessions.iter().map(|(s, _)| s.path.clone()))
        .collect();
    ctx.retain(root, live);

    out.sort_by_key(|c| std::cmp::Reverse(c.last_activity));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Actions de l'interface
// ---------------------------------------------------------------------------

pub async fn conversations(core: &Core, root: &str) -> Result<Vec<Conversation>> {
    let pref = core.settings.get().claude.context_window;
    list(&guard::check(core, root)?, &core.titles, &core.contexts, pref)
}

/// Titre affiché d'une conversation du projet ; `None` si elle n'est pas dans sa liste.
pub(crate) fn title_of(core: &Core, root: &Path, id: &str) -> Option<String> {
    let pref = core.settings.get().claude.context_window;
    let all = list(root, &core.titles, &core.contexts, pref).ok()?;
    all.into_iter().find(|c| c.id == id).map(|c| c.title)
}

pub async fn create(core: &Core, root: &str, title: Option<String>, engine: Option<AssistantId>) -> Result<String> {
    create_in(core, &guard::check(core, root)?, title, engine)
}

/// [`create`] pour un projet déjà vérifié.
pub(crate) fn create_in(
    core: &Core,
    root: &Path,
    title: Option<String>,
    engine: Option<AssistantId>,
) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    let entry = IndexEntry {
        title: title.filter(|t| !t.trim().is_empty()),
        branch: crate::git::status(root).ok().and_then(|s| s.branch),
        engine: engine
            .unwrap_or(core.settings.get().assistants.conversations)
            .assistant()
            .conversation_engine(),
        ..IndexEntry::new(id.clone())
    };
    update_index(root, |idx| {
        idx.sessions.push(entry);
        Ok(())
    })?;
    Ok(id)
}

/// Assistant d'une conversation du projet ; `None` si elle est inconnue.
pub(crate) fn engine_of(root: &Path, id: &str) -> Option<AssistantId> {
    let index = load_index(root).unwrap_or_default();
    let known = index.sessions.iter().find(|s| s.id == id);
    known.map(|s| s.engine).or_else(|| external_engine(root, id))
}

/// Session lancée hors de l'IDE par un outil qui choisit ses identifiants : son assistant. Les
/// autres se retrouvent par leur identifiant seul.
fn external_engine(root: &Path, id: &str) -> Option<AssistantId> {
    AssistantRegistry::shared()
        .iter()
        .find(|a| a.tool_session(id, None).is_none() && a.stored_sessions(root).iter().any(|s| s.id == id))
        .map(|a| a.id())
}

/// Prépare la commande d'une conversation et note son ouverture : reprise de la session de son
/// assistant si elle existe, sinon session neuve.
pub async fn launch(core: &Core, root: &str, id: String) -> Result<LaunchSpec> {
    let root = guard::check(core, root)?;
    uuid::Uuid::parse_str(&id).map_err(|_| Error::msg("identifiant de session invalide"))?;
    // Session lancée hors de l'IDE, ouverte depuis la liste : adoptée comme telle.
    let mut entry = IndexEntry::adopt(&root, id.clone());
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
                idx.sessions.push(entry.clone());
            }
        }
        Ok(())
    })?;

    let settings = core.settings.get();
    let bypass = settings.security.bypass_permissions;
    let assistant = entry.assistant();
    let command = {
        let (core, root, assistant, entry) = (core.clone(), root.clone(), assistant.clone(), entry.clone());
        // Écritures disque (confiance, plugin intégré) : hors du fil asynchrone.
        crate::error::blocking(move || {
            assistant.interactive_command(
                &core,
                &ConversationSession {
                    settings: &settings,
                    root: &root,
                    id: &entry.id,
                    resume: entry.session(),
                    bypass,
                },
            )
        })
        .await?
    };
    // Session à rattacher et à suivre, pour un outil sans hooks.
    let (r, id, tool) = (root.clone(), entry.id.clone(), assistant.clone());
    assistant.follow_session(
        core,
        &entry.id,
        &root,
        entry.tool_id.clone(),
        Box::new(move |tool_id| {
            tool.claim_session(tool_id);
            let _ = update_index(&r, |idx| {
                if let Some(s) = idx.sessions.iter_mut().find(|s| s.id == id) {
                    s.tool_id = Some(tool_id.to_string());
                }
                Ok(())
            });
        }),
    );
    crate::handoff::launched(core, &root, &entry.id, entry.engine, command.plugin);
    let mut env = vec![(crate::handoff::CONVERSATION_VAR.into(), entry.id.clone())];
    // Celles d'un assistant déclaré, comme pour la session d'une tâche.
    env.extend(command.env);
    Ok(LaunchSpec {
        program: command.program,
        args: command.args,
        bypass,
        plugin: command.plugin,
        env,
    })
}

/// Modifie l'entrée d'une conversation, ajoutée à l'index si elle n'y est pas (session lancée hors
/// de l'IDE).
fn update_entry(root: &Path, id: String, f: impl FnOnce(&mut IndexEntry)) -> Result<()> {
    update_index(root, |idx| {
        match idx.sessions.iter_mut().find(|s| s.id == id) {
            Some(s) => f(s),
            None => {
                let mut entry = IndexEntry::adopt(root, id);
                f(&mut entry);
                idx.sessions.push(entry);
            }
        }
        Ok(())
    })
}

pub async fn rename(core: &Core, root: &str, id: String, title: String) -> Result<()> {
    let title = Some(title.trim().to_string()).filter(|t| !t.is_empty());
    update_entry(&guard::check(core, root)?, id, |s| s.title = title)
}

/// Masque une conversation de la liste. Le transcript n'est pas supprimé.
pub async fn hide(core: &Core, root: &str, id: String) -> Result<()> {
    update_entry(&guard::check(core, root)?, id, |s| s.hidden = true)
}

// ---------------------------------------------------------------------------
// Suppression
// ---------------------------------------------------------------------------

/// Résultat d'une suppression, conversation par conversation.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Deletion {
    pub deleted: Vec<String>,
    pub refused: Vec<Refusal>,
}

/// Conversation gardée, et pourquoi.
#[derive(Debug, PartialEq, Serialize)]
pub struct Refusal {
    pub id: String,
    pub reason: String,
}

/// Supprime des conversations : leur session et ses fichiers vont à la corbeille du système, leur
/// entrée quitte l'index. Chacune est traitée à part, et refusée si elle est ouverte dans un
/// terminal. L'interface doit avoir demandé confirmation.
pub async fn delete(core: &Core, root: &str, ids: Vec<String>) -> Result<Deletion> {
    let root = guard::check(core, root)?;
    let core = core.clone();
    crate::error::blocking(move || {
        let done = delete_in(&core, &root, ids, |assistant, session| {
            assistant.delete_session(&root, session, &crate::fs::to_trash as &Trash)
        });
        if !done.deleted.is_empty() {
            crate::tabs::emit_project(&core, &root, ProjectEvent::ConversationsChanged);
        }
        Ok(done)
    })
    .await
}

/// [`delete`] pour un projet déjà vérifié ; `remove` supprime la session de l'assistant.
fn delete_in(
    core: &Core,
    root: &Path,
    ids: Vec<String>,
    remove: impl Fn(&dyn Assistant, Option<&str>) -> Result<()>,
) -> Deletion {
    let mut done = Deletion::default();
    for id in ids {
        match delete_one(core, root, &id, &remove) {
            Ok(()) => done.deleted.push(id),
            Err(e) => done.refused.push(Refusal {
                id,
                reason: e.to_string(),
            }),
        }
    }
    done
}

fn delete_one(
    core: &Core,
    root: &Path,
    id: &str,
    remove: impl Fn(&dyn Assistant, Option<&str>) -> Result<()>,
) -> Result<()> {
    let known = load_index(root)?.sessions.into_iter().find(|s| s.id == id);
    let tracked = known.is_some();
    let entry = known.unwrap_or_else(|| IndexEntry::adopt(root, id.to_string()));
    // Le terminal d'une conversation porte son identifiant ; un autre programme, celui de l'outil.
    let names = [Some(id), entry.session()];
    // Vérifiée puis supprimée sous le verrou des sessions de l'instance : une session ne peut pas
    // s'ouvrir entre les deux. Le verrou couvre la mise à la corbeille (le temps de la copie).
    crate::handoff::with_open_sessions(core, |is_open| {
        if names.iter().flatten().any(|name| is_open(name)) {
            return Err(Error::msg(
                "la conversation est ouverte dans un terminal : fermez-le d'abord",
            ));
        }
        if let Some(pid) = names.iter().flatten().find_map(|name| used_by(name)) {
            return Err(Error::msg(format!(
                "la conversation est ouverte dans un autre programme (PID {pid}) : fermez-le d'abord"
            )));
        }
        remove(entry.assistant().as_ref(), entry.session())
    })?;
    if tracked {
        update_index(root, |idx| {
            idx.sessions.retain(|s| s.id != id);
            Ok(())
        })?;
    }
    Ok(())
}

/// Programme lancé avec cette session en argument (`claude --resume <id>`), dans un terminal du
/// système ou une autre instance d'IDEuh. Linux seulement : ailleurs, seuls les terminaux de cette
/// instance sont connus.
///
/// Limite : ne voit qu'un identifiant passé sur la ligne de commande. Une session lancée autrement
/// (`claude` puis `/resume`, par exemple) n'est pas vue : seul son terminal, s'il est dans cette
/// instance, la protège.
fn used_by(session: &str) -> Option<u32> {
    // Un identifiant court se retrouverait dans n'importe quelle commande.
    uuid::Uuid::parse_str(session).ok()?;
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let args = std::fs::read(entry.path().join("cmdline")).ok()?;
            args.split(|b| *b == 0)
                .any(|arg| arg == session.as_bytes())
                .then_some(pid)
        })
    }
    #[cfg(not(target_os = "linux"))]
    None
}

// ---------------------------------------------------------------------------
// État d'une session ouverte
// ---------------------------------------------------------------------------

/// Ce qu'une session ouverte est en train de faire, d'après ses hooks.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionStatus {
    pub activity: Activity,
    /// Au repos après avoir fini un tour, et non parce qu'elle vient de démarrer.
    pub done: bool,
    /// Ce que l'assistant demande, quand il attend une réponse.
    pub message: Option<String>,
}

impl SessionStatus {
    /// État après un événement ; `None` : inconnu, ou session terminée.
    pub fn after(previous: Option<Self>, event: &HookEvent) -> Option<Self> {
        let activity = crate::handoff::activity_after(previous.as_ref().map(|s| s.activity), event)?;
        let done = match event.event.as_str() {
            "SessionStart" => false,
            "Stop" => true,
            // Rappel d'inactivité : ne dit rien de neuf d'une session déjà au repos.
            _ => previous.as_ref().is_none_or(|s| s.activity != Activity::Idle || s.done),
        };
        let message = match event.event.as_str() {
            "Notification" => event.message.clone(),
            _ => previous.and_then(|s| s.message),
        };
        Some(Self {
            activity,
            done: done && activity == Activity::Idle,
            message: message.filter(|_| activity == Activity::Waiting),
        })
    }
}

#[cfg(test)]
mod tests {

    use super::*;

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

    const OPEN: &str = "11111111-1111-4111-8111-111111111111";

    #[test]
    fn slash_commands_follow_the_assistant_of_the_conversation() {
        assert!(slash_commands(AssistantId::CLAUDE));
        // Un assistant sans commandes slash, et le modèle local que mène Codex : rien n'est proposé.
        assert!(!slash_commands(AssistantId::CODEX));
        assert!(!slash_commands(AssistantId::LOCAL));
    }

    #[test]
    fn deletes_closed_conversations_only() {
        let root = std::env::temp_dir().join(format!("ideuh-delete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let (core, _) = crate::core::testing::core_in(&root);
        update_index(&root, |idx| {
            for id in [OPEN, "a", "b", "vide", "garde"] {
                idx.sessions.push(IndexEntry::new(id.into()));
            }
            let codex = |id: &str, tool: Option<&str>| IndexEntry {
                engine: AssistantId::CODEX,
                tool_id: tool.map(String::from),
                ..IndexEntry::new(id.into())
            };
            idx.sessions.push(codex("codex", Some("fil-1")));
            idx.sessions.push(codex("codex-vide", None));
            Ok(())
        })
        .unwrap();
        crate::handoff::opened(&core, OPEN, 1, false);

        let asked = std::cell::RefCell::new(Vec::new());
        let ids = [OPEN, "a", "b", "codex", "codex-vide"].map(String::from).to_vec();
        let done = delete_in(&core, &root, ids, |assistant, session| {
            asked.borrow_mut().push((assistant.id(), session.map(String::from)));
            if session == Some("b") {
                return Err(Error::msg("corbeille pleine"));
            }
            Ok(())
        });
        assert_eq!(done.deleted, ["a", "codex", "codex-vide"]);
        let refused: Vec<&str> = done.refused.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(refused, [OPEN, "b"]);
        assert!(done.refused[0].reason.contains("ouverte"), "{done:?}");
        // La session ouverte n'est jamais demandée à l'assistant ; celle de Codex l'est par l'identifiant
        // de Codex.
        let session = |s: &str| Some(s.to_string());
        assert_eq!(
            asked.take(),
            [
                (AssistantId::CLAUDE, session("a")),
                (AssistantId::CLAUDE, session("b")),
                (AssistantId::CODEX, session("fil-1")),
                (AssistantId::CODEX, None),
            ]
        );
        let left = || -> Vec<String> {
            let index = load_index(&root).unwrap();
            index.sessions.into_iter().map(|s| s.id).collect()
        };
        assert_eq!(left(), [OPEN, "b", "vide", "garde"]);

        // Terminal fermé : la suppression passe.
        crate::handoff::closed(&core, OPEN, 1);
        let done = delete_in(&core, &root, vec![OPEN.into()], |_, _| Ok(()));
        assert_eq!(done.deleted, [OPEN]);
        assert_eq!(left(), ["b", "vide", "garde"]);
        crate::test_util::remove_dir(root);
    }

    /// Un autre programme tient la session : son transcript ne part pas sous ses pieds.
    #[cfg(target_os = "linux")]
    #[test]
    fn sees_sessions_open_in_another_program() {
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(used_by(&id), None);
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 30; :", "sh", "--resume", &id])
            .spawn()
            .unwrap();
        assert_eq!(used_by(&id), Some(child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn follows_the_state_of_a_session() {
        let event = |name: &str, message: Option<&str>, kind: Option<&str>| HookEvent {
            session_id: "s".into(),
            event: name.into(),
            message: message.map(String::from),
            notification_type: kind.map(String::from),
        };
        let mut state = None;
        let mut step = |name: &str, message: Option<&str>, kind: Option<&str>| {
            state = SessionStatus::after(state.take(), &event(name, message, kind));
            state.clone().map(|s| (s.activity, s.done, s.message))
        };
        let reminder = Some("idle_prompt");
        // Rappel d'inactivité d'une session inconnue : rien à montrer.
        assert_eq!(step("Notification", None, reminder), None);
        assert_eq!(step("SessionStart", None, None), Some((Activity::Idle, false, None)));
        assert_eq!(
            step("Notification", None, reminder),
            Some((Activity::Idle, false, None))
        );
        assert_eq!(
            step("UserPromptSubmit", None, None),
            Some((Activity::Working, false, None))
        );
        let ask = Some((Activity::Waiting, false, Some("Bash ?".to_string())));
        assert_eq!(step("Notification", Some("Bash ?"), None), ask);
        // Événement sans rapport avec l'activité.
        assert_eq!(step("PreCompact", None, None), ask);
        assert_eq!(step("PreToolUse", None, None), Some((Activity::Working, false, None)));
        assert_eq!(step("Stop", None, None), Some((Activity::Idle, true, None)));
        assert_eq!(step("Notification", None, reminder), Some((Activity::Idle, true, None)));
        assert_eq!(step("SessionEnd", None, None), None);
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
        let claude = |dir: &Path| {
            let sessions = crate::assistants::claude::sessions::sessions_from(dir);
            vec![(AssistantId::CLAUDE, with_metadata(sessions))]
        };
        let list_a = || list_in(&root_a, &claude(&dir_a), &titles, &ctx, ContextWindow::Auto).unwrap();
        let list_b = || list_in(&root_b, &claude(&dir_b), &titles, &ctx, ContextWindow::Auto).unwrap();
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

//! Migration des anciens dossiers d'IDEuh vers `.ideuh/` : `.conversations/` devient
//! `.ideuh/conversations/` et `.agent-worktrees/` devient `.ideuh/worktrees/`.
//!
//! Lancée à l'ouverture d'un projet et avant tout lancement de graphe. Idempotente (rien à faire
//! une fois les anciens dossiers disparus), sans écrasement, et refusée tant qu'un graphe tourne :
//! un agent travaille dans ces worktrees. En cas d'échec, ce qui n'a pas pu bouger reste à
//! l'ancien emplacement et l'erreur le dit.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{CONVERSATIONS_DIR, LEGACY_CONVERSATIONS_DIR, LEGACY_WORKTREES_DIR, WORKTREES_DIR, sql};
use crate::error::{Error, Result};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::platform::Slash;

/// Une seule migration à la fois (ouverture du projet dans plusieurs onglets, lancement de graphe).
static MIGRATING: Mutex<()> = Mutex::new(());

/// Anciens dossiers encore présents dans le projet ?
pub(crate) fn pending(root: &Path) -> bool {
    root.join(LEGACY_WORKTREES_DIR).exists() || root.join(LEGACY_CONVERSATIONS_DIR).exists()
}

/// Déplace les anciens dossiers vers `.ideuh/`. Renvoie ce qui a été fait (une ligne par
/// opération) ; une erreur résume ce qui est resté à l'ancien emplacement.
pub(crate) fn migrate(root: &Path) -> Result<Vec<String>> {
    let _guard = MIGRATING.lock().unwrap_or_else(|e| e.into_inner());
    let mut done = Vec::new();
    if pending(root) {
        let running = crate::scheduler::running_graphs(root);
        if !running.is_empty() {
            return Err(Error::msg(format!(
                "Migration vers .ideuh/ reportée : un graphe tourne ({}). Relancez-la une fois \
                 le graphe terminé ou en pause (rouvrir le projet suffit).",
                running.join(", ")
            )));
        }
        let mut failed = Vec::new();
        match merge_conversations(root) {
            Ok(Some(note)) => done.push(note),
            Ok(None) => {}
            Err(e) => failed.push(format!("conversations : {e}")),
        }
        match move_worktrees(root) {
            Ok(notes) => done.extend(notes),
            Err((notes, errors)) => {
                done.extend(notes);
                failed.extend(errors);
            }
        }
        if !failed.is_empty() {
            return Err(Error::msg(format!(
                "Migration vers .ideuh/ incomplète, ce qui n'a pas bougé reste à l'ancien \
                 emplacement : {}",
                failed.join(" ; ")
            )));
        }
    }
    // Ligne ajoutée jadis par IDEuh : sans objet une fois les worktrees dans `.ideuh/`.
    if !root.join(LEGACY_WORKTREES_DIR).exists() {
        crate::git::unexclude_locally(root, LEGACY_WORKTREES_DIR)?;
    }
    Ok(done)
}

/// `.conversations/` → `.ideuh/conversations/`, en fusionnant si les deux existent (l'index est
/// fusionné par identifiant de session, les autres fichiers présents des deux côtés restent).
fn merge_conversations(root: &Path) -> Result<Option<String>> {
    let old = root.join(LEGACY_CONVERSATIONS_DIR);
    let new = root.join(CONVERSATIONS_DIR);
    if !old.is_dir() {
        return Ok(None);
    }
    super::ensure_state_dir(root)?;
    if !new.exists() {
        std::fs::rename(&old, &new)?;
        return Ok(Some(format!(
            "{LEGACY_CONVERSATIONS_DIR} déplacé vers {CONVERSATIONS_DIR}"
        )));
    }
    let mut left = 0;
    for entry in std::fs::read_dir(&old)? {
        let entry = entry?;
        let name = entry.file_name();
        let dest = new.join(&name);
        if name == "index.json" && dest.exists() {
            merge_index(&entry.path(), &dest)?;
            std::fs::remove_file(entry.path())?;
        } else if dest.exists() {
            left += 1;
        } else {
            std::fs::rename(entry.path(), dest)?;
        }
    }
    // Reste : fichiers présents des deux côtés, jamais écrasés.
    let _ = std::fs::remove_dir(&old);
    Ok(Some(if left == 0 {
        format!("{LEGACY_CONVERSATIONS_DIR} fusionné dans {CONVERSATIONS_DIR}")
    } else {
        format!("{LEGACY_CONVERSATIONS_DIR} fusionné dans {CONVERSATIONS_DIR} ({left} fichier(s) en double laissé(s))")
    }))
}

/// Ajoute à l'index `into` les sessions de `from` qu'il ne connaît pas (écriture atomique).
fn merge_index(from: &Path, into: &Path) -> Result<()> {
    use crate::conversations::Index;
    let old: Index = serde_json::from_str(&std::fs::read_to_string(from)?)?;
    let mut new: Index = serde_json::from_str(&std::fs::read_to_string(into)?)?;
    for entry in old.sessions {
        if !new.sessions.iter().any(|s| s.id == entry.id) {
            new.sessions.push(entry);
        }
    }
    let tmp = into.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&new)?)?;
    std::fs::rename(tmp, into)?;
    Ok(())
}

/// Dépôt principal d'un worktree lié : son fichier `.git` pointe sur `<dépôt>/.git/worktrees/<nom>`.
fn main_workdir(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let admin = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let common = admin.parent()?.parent()?;
    (common.file_name()? == ".git").then(|| common.parent().map(Path::to_path_buf))?
}

type Moves = std::result::Result<Vec<String>, (Vec<String>, Vec<String>)>;

/// Chaque entrée de `.agent-worktrees/` passe dans `.ideuh/worktrees/` : les worktrees par
/// `git worktree move` (Git garde ses liens), le reste (build partagé, rapports) tel quel.
fn move_worktrees(root: &Path) -> Moves {
    let old = root.join(LEGACY_WORKTREES_DIR);
    let new = root.join(WORKTREES_DIR);
    if !old.is_dir() {
        return Ok(vec![]);
    }
    let (mut done, mut failed, mut moved) = (Vec::new(), Vec::new(), Vec::new());
    let entries = match std::fs::read_dir(&old) {
        Ok(e) => e.flatten().map(|e| e.file_name()).collect::<Vec<_>>(),
        Err(e) => return Err((done, vec![format!("{LEGACY_WORKTREES_DIR} illisible : {e}")])),
    };
    if let Err(e) = super::ensure_state_dir(root).and_then(|_| Ok(std::fs::create_dir_all(&new)?)) {
        return Err((done, vec![format!("{WORKTREES_DIR} non créé : {e}")]));
    }
    for name in entries {
        let (from, to) = (old.join(&name), new.join(&name));
        let label = name.to_string_lossy();
        if to.exists() {
            failed.push(format!("{label} existe déjà dans {WORKTREES_DIR}"));
            continue;
        }
        let result = match main_workdir(&from).filter(|_| from.join(".git").is_file()) {
            Some(workdir) => git(
                &workdir,
                &["worktree", "move", &from.slash(), &to.slash()],
                LOCAL_TIMEOUT,
            )
            .map(|_| ()),
            None => std::fs::rename(&from, &to).map_err(Error::from),
        };
        match result {
            Ok(()) => moved.push((from, to)),
            Err(e) => failed.push(format!("{label} : {e}")),
        }
    }
    if !moved.is_empty() {
        done.push(format!(
            "{} élément(s) de {LEGACY_WORKTREES_DIR} déplacé(s) vers {WORKTREES_DIR}",
            moved.len()
        ));
        super::storage::invalidate(None);
        if let Err(e) = update_database(root, &old, &new, &moved) {
            failed.push(format!("base : {e}"));
        }
        for (from, to) in &moved {
            keep_claude_session(from, to);
        }
    }
    // Supprimé seulement s'il est vide : jamais de contenu perdu.
    let _ = std::fs::remove_dir(&old);
    if failed.is_empty() {
        Ok(done)
    } else {
        Err((done, failed))
    }
}

/// Chemins enregistrés en base sous l'ancien dossier (médias reçus des agents).
fn update_database(root: &Path, old: &Path, new: &Path, _moved: &[(PathBuf, PathBuf)]) -> Result<()> {
    if !root.join(super::STATE_DIR).join("ideuh.db").exists() {
        return Ok(());
    }
    let db = super::open_db(root)?;
    let (old, new) = (old.slash(), new.slash());
    db.execute(
        "UPDATE graph_media SET source = ?2 || substr(source, length(?1) + 1) \
         WHERE substr(source, 1, length(?1)) = ?1",
        [&old, &new],
    )
    .map_err(sql)?;
    Ok(())
}

/// Claude range ses sessions par dossier de travail : celle d'un worktree déplacé le suit.
fn keep_claude_session(from: &Path, to: &Path) {
    use crate::conversations::claude_sessions_dir;
    if let (Some(a), Some(b)) = (claude_sessions_dir(from), claude_sessions_dir(to))
        && a.is_dir()
        && !b.exists()
    {
        let _ = std::fs::rename(a, b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{Repository, Signature};

    fn project() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-migrate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();
        let repo = Repository::init(&root).unwrap();
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[]).unwrap();
        root
    }

    fn legacy_worktree(root: &Path, slug: &str) -> PathBuf {
        let wt = root.join(LEGACY_WORKTREES_DIR).join(slug);
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        git(
            root,
            &["worktree", "add", "-b", &format!("agent/{slug}"), &wt.slash()],
            LOCAL_TIMEOUT,
        )
        .unwrap();
        wt
    }

    #[test]
    fn moves_worktrees_keeps_git_links_and_updates_database() {
        let root = project();
        let wt = legacy_worktree(&root, "t1");
        let target = root.join(LEGACY_WORKTREES_DIR).join(".target");
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(target.join("debug/x"), "x").unwrap();
        // Exclusion ajoutée jadis par IDEuh, à côté d'une ligne de l'utilisateur.
        let exclude = root.join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(&exclude, "mien/\n# Ajouté par IDEuh\n/.agent-worktrees/\n").unwrap();
        let db = super::super::open_db(&root).unwrap();
        db.execute_batch(
            "INSERT INTO graph_media (graph_id, node_id, at, file, source, tool, size, hash)
             VALUES (1, 'n', 0, 'f', 'SRC', 't', 1, 'h')",
        )
        .unwrap();
        db.execute("UPDATE graph_media SET source = ?1", [wt.join("shot.png").slash()])
            .unwrap();
        drop(db);

        let notes = migrate(&root).unwrap();
        assert!(!notes.is_empty());
        let moved = root.join(WORKTREES_DIR).join("t1");
        assert!(moved.join("a.txt").exists());
        assert!(!root.join(LEGACY_WORKTREES_DIR).exists());
        assert!(root.join(WORKTREES_DIR).join(".target/debug/x").exists());
        // Git suit le worktree à son nouvel emplacement et l'ouvre sans erreur.
        let list = git(&root, &["worktree", "list", "--porcelain"], LOCAL_TIMEOUT).unwrap();
        assert!(
            list.contains(&moved.slash()) && !list.contains(LEGACY_WORKTREES_DIR),
            "{list}"
        );
        Repository::open(&moved).unwrap();
        assert_eq!(
            git(&moved, &["branch", "--show-current"], LOCAL_TIMEOUT)
                .unwrap()
                .trim(),
            "agent/t1"
        );
        assert!(
            git(&moved, &["status", "--porcelain"], LOCAL_TIMEOUT)
                .unwrap()
                .is_empty()
        );
        // La base pointe vers le nouveau chemin.
        let db = super::super::open_db(&root).unwrap();
        let source: String = db
            .query_row("SELECT source FROM graph_media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(source, moved.join("shot.png").slash());
        // Seule la ligne d'IDEuh a quitté `.git/info/exclude`.
        let text = std::fs::read_to_string(&exclude).unwrap();
        assert!(
            text.starts_with("mien/\n") && !text.contains(".agent-worktrees"),
            "{text}"
        );
        // Le .gitignore de l'utilisateur n'est pas touché et `.ideuh/` couvre les nouveaux dossiers.
        assert!(!root.join(".gitignore").exists());
        assert!(
            Repository::open(&root)
                .unwrap()
                .is_path_ignored(format!("{WORKTREES_DIR}/t1/").as_str())
                .unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn is_idempotent() {
        let root = project();
        legacy_worktree(&root, "t1");
        std::fs::create_dir_all(root.join(LEGACY_CONVERSATIONS_DIR)).unwrap();
        std::fs::write(
            root.join(LEGACY_CONVERSATIONS_DIR).join("index.json"),
            r#"{"sessions":[]}"#,
        )
        .unwrap();
        assert!(pending(&root));
        assert!(!migrate(&root).unwrap().is_empty());
        assert!(!pending(&root));
        assert!(migrate(&root).unwrap().is_empty());
        assert!(root.join(WORKTREES_DIR).join("t1/a.txt").exists());
        assert!(root.join(CONVERSATIONS_DIR).join("index.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merges_conversations_without_overwriting() {
        let root = project();
        let (old, new) = (root.join(LEGACY_CONVERSATIONS_DIR), root.join(CONVERSATIONS_DIR));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let entry = |id: &str| format!(r#"{{"id":"{id}","title":"{id}","createdAt":"2026-01-01T00:00:00Z"}}"#);
        std::fs::write(
            old.join("index.json"),
            format!(r#"{{"version":1,"sessions":[{},{}]}}"#, entry("a"), entry("b")),
        )
        .unwrap();
        std::fs::write(
            new.join("index.json"),
            format!(r#"{{"version":1,"sessions":[{}]}}"#, entry("b")),
        )
        .unwrap();
        std::fs::write(old.join("note.txt"), "ancien").unwrap();
        std::fs::write(old.join("seul.txt"), "seul").unwrap();
        std::fs::write(new.join("note.txt"), "nouveau").unwrap();

        migrate(&root).unwrap();
        let index: crate::conversations::Index =
            serde_json::from_str(&std::fs::read_to_string(new.join("index.json")).unwrap()).unwrap();
        let mut ids: Vec<_> = index.sessions.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(std::fs::read_to_string(new.join("note.txt")).unwrap(), "nouveau");
        assert_eq!(std::fs::read_to_string(new.join("seul.txt")).unwrap(), "seul");
        // Le fichier en double reste à l'ancien emplacement, rien n'est perdu.
        assert_eq!(std::fs::read_to_string(old.join("note.txt")).unwrap(), "ancien");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leaves_existing_destination_alone() {
        let root = project();
        legacy_worktree(&root, "t1");
        std::fs::create_dir_all(root.join(WORKTREES_DIR).join("t1")).unwrap();
        let err = migrate(&root).unwrap_err().to_string();
        assert!(err.contains("t1") && err.contains("existe déjà"), "{err}");
        assert!(root.join(LEGACY_WORKTREES_DIR).join("t1/a.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_paths_live_in_state_dir() {
        let root = Path::new("/p");
        assert_eq!(super::super::worktrees_dir(root), root.join(".ideuh/worktrees"));
        assert_eq!(super::super::conversations_dir(root), root.join(".ideuh/conversations"));
        assert_eq!(
            super::super::storage::shared_target(root),
            root.join(".ideuh/worktrees/.target")
        );
        assert!(WORKTREES_DIR.starts_with(super::super::STATE_DIR));
        assert!(CONVERSATIONS_DIR.starts_with(super::super::STATE_DIR));
    }
}

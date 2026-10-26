//! Migration des anciens dossiers d'IDEuh vers `.ideuh/` : `.conversations/` devient
//! `.ideuh/conversations/` et `.agent-worktrees/` devient `.ideuh/worktrees/`.
//!
//! Lancée à l'ouverture d'un projet et avant tout lancement de graphe. Idempotente (rien à faire
//! une fois les anciens dossiers disparus), sans écrasement, et reportée tant qu'un graphe tourne
//! ou qu'un processus travaille dans un ancien dossier. Tout ou rien par élément : ce qui n'a pas
//! pu bouger reste à l'ancien emplacement (et en base à son ancien chemin, voir
//! [`super::worktree_path`]), le rapport le dit et la migration sera retentée.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use super::{
    CONVERSATIONS_DIR, LEGACY_CONVERSATIONS_DIR, LEGACY_REPORTS_DIR, LEGACY_WORKTREES_DIR, WORKTREES_DIR, sql,
};
use crate::error::{Error, Result};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::platform::Slash;

/// Une seule migration à la fois (ouverture du projet dans plusieurs onglets, lancement de graphe).
/// Un lancement de graphe la tient jusqu'à ce que son exécution soit enregistrée, et la migration
/// la tient pendant tout le contrôle des graphes actifs et le déplacement : aucun graphe ne
/// démarre au milieu d'un déplacement, aucun déplacement n'a lieu entre le contrôle et le départ.
static MIGRATING: Mutex<()> = Mutex::new(());

pub(crate) type Guard = MutexGuard<'static, ()>;

pub(crate) fn lock() -> Guard {
    MIGRATING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Résultat d'une migration : ce qui a été fait, et ce qui est resté à l'ancien emplacement
/// (avec la raison). Rien n'est une erreur : un élément non migré reste utilisable là où il est,
/// la migration sera retentée à la prochaine ouverture du projet ou du prochain lancement.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub done: Vec<String>,
    pub pending: Vec<String>,
}

impl Report {
    /// Avertissement à montrer à l'utilisateur, s'il reste quelque chose à migrer.
    pub fn warning(&self) -> Option<String> {
        (!self.pending.is_empty()).then(|| {
            format!(
                "Migration vers .ideuh/ incomplète, ce qui n'a pas bougé reste à l'ancien \
                 emplacement (utilisable tel quel, nouvelle tentative plus tard) : {}",
                self.pending.join(" ; ")
            )
        })
    }
}

/// Anciens dossiers encore présents dans le projet ? Un `.conversations/` qui ne contient plus que
/// des doublons déjà signalés, inchangés depuis, ne compte pas : rien de neuf à tenter.
pub(crate) fn pending(root: &Path) -> bool {
    root.join(LEGACY_WORKTREES_DIR).exists()
        || (root.join(LEGACY_CONVERSATIONS_DIR).exists() && !duplicates_reported(root))
}

/// Doublons laissés dans `.conversations/` à la dernière migration, notés dans ce fichier de
/// `.ideuh/` (nom, taille, date de chaque fichier) pour ne pas relancer la même fusion à chaque
/// ouverture.
const DUPLICATES_NOTE: &str = "migration-conversations-doublons";

/// État de `.conversations/` : une ligne par fichier (nom, taille, date de modification).
fn legacy_conversations_state(root: &Path) -> Option<String> {
    let mut lines = std::fs::read_dir(root.join(LEGACY_CONVERSATIONS_DIR))
        .ok()?
        .flatten()
        .map(|e| {
            let meta = e.metadata().ok();
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let size = meta.map_or(0, |m| m.len());
            format!("{}\t{size}\t{modified}", e.file_name().to_string_lossy())
        })
        .collect::<Vec<_>>();
    lines.sort();
    Some(lines.join("\n"))
}

/// Les doublons de `.conversations/` ont-ils déjà été signalés, sans changement depuis ?
fn duplicates_reported(root: &Path) -> bool {
    std::fs::read_to_string(root.join(super::STATE_DIR).join(DUPLICATES_NOTE))
        .is_ok_and(|note| legacy_conversations_state(root).is_some_and(|state| state == note))
}

/// Déplace les anciens dossiers vers `.ideuh/` (verrou pris ici).
pub(crate) fn migrate(root: &Path) -> Result<Report> {
    migrate_held(root, &lock())
}

/// Comme [`migrate`], pour l'appelant qui tient déjà le verrou.
pub(crate) fn migrate_held(root: &Path, _guard: &Guard) -> Result<Report> {
    let mut report = Report::default();
    if pending(root) {
        let running = active_graphs(root);
        if !running.is_empty() {
            report.pending.push(format!(
                "reportée, un graphe tourne ({}) ; elle reprendra une fois le graphe terminé ou en pause",
                running.join(", ")
            ));
            return Ok(report);
        }
        if !duplicates_reported(root) {
            // Aucune écriture de l'index pendant qu'il change de dossier.
            let _index = crate::conversations::INDEX_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Err(e) = merge_conversations(root, &mut report) {
                report.pending.push(format!("conversations : {e}"));
            }
        }
        let (notes, errors) = move_worktrees(root);
        report.done.extend(notes);
        report.pending.extend(errors);
    }
    // Lignes ajoutées jadis par IDEuh : sans objet une fois les anciens dossiers disparus.
    // Une erreur d'écriture de `.git/info/exclude` est journalisée, jamais bloquante.
    // Les rapports vivent maintenant sous `.ideuh/` : leur ancienne ligne n'a plus d'objet.
    for legacy in [LEGACY_WORKTREES_DIR, LEGACY_CONVERSATIONS_DIR, LEGACY_REPORTS_DIR] {
        if (legacy == LEGACY_REPORTS_DIR || !root.join(legacy).exists())
            && let Err(e) = crate::git::unexclude_locally(root, legacy)
        {
            eprintln!("[ideuh] migration : .git/info/exclude non mis à jour pour {legacy} : {e}");
        }
    }
    Ok(report)
}

/// Graphes actifs du projet : ceux qui tournent dans cette instance, et ceux que la base dit en
/// cours (autre instance d'IDEuh, ou plantage pas encore rattrapé par la reprise).
fn active_graphs(root: &Path) -> Vec<String> {
    let mut titles = crate::scheduler::running_graphs(root);
    if !root.join(super::STATE_DIR).join("ideuh.db").exists() {
        return titles;
    }
    let running = super::open_db(root).and_then(|db| {
        db.prepare("SELECT title FROM graphs WHERE status = 'running'")
            .and_then(|mut s| {
                s.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(sql)
    });
    match running {
        Ok(running) => {
            for title in running {
                if !titles.contains(&title) {
                    titles.push(title);
                }
            }
        }
        // Base illisible : dans le doute, la migration attend.
        Err(e) => titles.push(format!("base illisible : {e}")),
    }
    titles
}

/// `.conversations/` → `.ideuh/conversations/`, en fusionnant si les deux existent (l'index est
/// fusionné par identifiant de session, les autres fichiers présents des deux côtés restent et
/// sont signalés une fois, voir [`DUPLICATES_NOTE`]).
fn merge_conversations(root: &Path, report: &mut Report) -> Result<()> {
    let old = root.join(LEGACY_CONVERSATIONS_DIR);
    let new = root.join(CONVERSATIONS_DIR);
    if !old.is_dir() {
        return Ok(());
    }
    super::ensure_state_dir(root)?;
    if !new.exists() {
        std::fs::rename(&old, &new)?;
        report
            .done
            .push(format!("{LEGACY_CONVERSATIONS_DIR} déplacé vers {CONVERSATIONS_DIR}"));
        return Ok(());
    }
    let mut left = Vec::new();
    for entry in std::fs::read_dir(&old)? {
        let entry = entry?;
        let name = entry.file_name();
        let dest = new.join(&name);
        if name == "index.json" && dest.exists() {
            merge_index(&entry.path(), &dest)?;
            std::fs::remove_file(entry.path())?;
        } else if dest.exists() {
            left.push(name.to_string_lossy().into_owned());
        } else {
            std::fs::rename(entry.path(), dest)?;
        }
    }
    report
        .done
        .push(format!("{LEGACY_CONVERSATIONS_DIR} fusionné dans {CONVERSATIONS_DIR}"));
    let note = root.join(super::STATE_DIR).join(DUPLICATES_NOTE);
    if left.is_empty() {
        let _ = std::fs::remove_dir(&old);
        let _ = std::fs::remove_file(note);
        return Ok(());
    }
    // Reste : fichiers présents des deux côtés, jamais écrasés. Signalé une fois : tant que
    // `.conversations/` ne change pas, la fusion n'est pas relancée.
    left.sort();
    report.pending.push(format!(
        "{} fichier(s) de {LEGACY_CONVERSATIONS_DIR} déjà présent(s) dans {CONVERSATIONS_DIR}, laissé(s) \
         en place ({}) : à comparer puis supprimer à la main",
        left.len(),
        left.join(", ")
    ));
    if let Some(state) = legacy_conversations_state(root) {
        std::fs::write(note, state)?;
    }
    Ok(())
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

/// Chaque entrée de `.agent-worktrees/` passe dans `.ideuh/worktrees/` : les worktrees par
/// `git worktree move` (Git garde ses liens), le reste (build partagé, rapports) tel quel.
/// Renvoie ce qui a été fait et ce qui est resté en place (avec la raison).
fn move_worktrees(root: &Path) -> (Vec<String>, Vec<String>) {
    let old = root.join(LEGACY_WORKTREES_DIR);
    let new = root.join(WORKTREES_DIR);
    if !old.is_dir() {
        return (vec![], vec![]);
    }
    let (mut done, mut failed, mut moved) = (Vec::new(), Vec::new(), Vec::new());
    let entries = match std::fs::read_dir(&old) {
        Ok(e) => e.flatten().map(|e| e.file_name()).collect::<Vec<_>>(),
        Err(e) => return (done, vec![format!("{LEGACY_WORKTREES_DIR} illisible : {e}")]),
    };
    if let Err(e) = super::ensure_state_dir(root).and_then(|_| Ok(std::fs::create_dir_all(&new)?)) {
        return (done, vec![format!("{WORKTREES_DIR} non créé : {e}")]);
    }
    let cwds = crate::platform::all_cwds();
    for name in entries {
        let (from, to) = (old.join(&name), new.join(&name));
        let label = name.to_string_lossy();
        if to.exists() {
            failed.push(format!("{label} existe déjà dans {WORKTREES_DIR}, laissé en place"));
            continue;
        }
        if let Some((pid, _)) = cwds.iter().find(|(_, cwd)| cwd.starts_with(&from)) {
            failed.push(format!("{label} laissé en place : le processus {pid} travaille dedans"));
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
            Err(e) => failed.push(format!("{label} laissé en place : {e}")),
        }
    }
    if !moved.is_empty() {
        done.push(format!(
            "{} élément(s) de {LEGACY_WORKTREES_DIR} déplacé(s) vers {WORKTREES_DIR}",
            moved.len()
        ));
        super::storage::invalidate(None);
        if let Err(e) = update_database(root, &moved) {
            failed.push(format!("base : {e}"));
        }
        for (from, to) in &moved {
            if let Some(note) = keep_claude_session(from, to) {
                done.push(note);
            }
        }
    }
    // Supprimé seulement s'il est vide : jamais de contenu perdu.
    let _ = std::fs::remove_dir(&old);
    (done, failed)
}

/// Chemins enregistrés en base sous un élément déplacé (médias reçus des agents) ; ceux des
/// éléments restés en place ne changent pas.
fn update_database(root: &Path, moved: &[(PathBuf, PathBuf)]) -> Result<()> {
    if !root.join(super::STATE_DIR).join("ideuh.db").exists() {
        return Ok(());
    }
    let db = super::open_db(root)?;
    for (from, to) in moved {
        let (from, to) = (from.slash(), to.slash());
        db.execute(
            "UPDATE graph_media SET source = ?2 || substr(source, length(?1) + 1) \
             WHERE source = ?1 OR substr(source, 1, length(?1) + 1) = ?1 || '/'",
            [&from, &to],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// Claude range ses sessions par dossier de travail : celle d'un worktree déplacé le suit.
/// Si la destination existe déjà, les fichiers de session absents de celle-ci y sont ajoutés
/// (la reprise `--resume` les retrouve) et le reste est signalé.
fn keep_claude_session(from: &Path, to: &Path) -> Option<String> {
    use crate::conversations::claude_sessions_dir;
    let (a, b) = (claude_sessions_dir(from)?, claude_sessions_dir(to)?);
    if !a.is_dir() {
        return None;
    }
    let name = to.file_name()?.to_string_lossy().into_owned();
    if !b.exists() {
        return std::fs::rename(a, b)
            .is_err()
            .then(|| format!("sessions Claude de {name} non déplacées : la reprise de la conversation peut échouer"));
    }
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(&a).ok()?.flatten() {
        let target = b.join(entry.file_name());
        if target.exists() || std::fs::rename(entry.path(), &target).is_err() {
            kept.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    // Supprimé seulement s'il est vide : jamais de session perdue.
    let _ = std::fs::remove_dir(&a);
    Some(if kept.is_empty() {
        format!("sessions Claude de {name} fusionnées dans le dossier existant")
    } else {
        format!(
            "sessions Claude de {name} : le dossier de destination existe déjà, {} fichier(s) \
             restent à l'ancien emplacement ({}), leur reprise peut échouer",
            kept.len(),
            kept.join(", ")
        )
    })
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
        std::fs::write(
            &exclude,
            "mien/\n# Ajouté par IDEuh\n/.agent-worktrees/\n# Ajouté par IDEuh\n/.conversations/\n",
        )
        .unwrap();
        let db = super::super::open_db(&root).unwrap();
        db.execute_batch(
            "INSERT INTO graph_media (graph_id, node_id, at, file, source, tool, size, hash)
             VALUES (1, 'n', 0, 'f', 'SRC', 't', 1, 'h')",
        )
        .unwrap();
        db.execute("UPDATE graph_media SET source = ?1", [wt.join("shot.png").slash()])
            .unwrap();
        drop(db);

        let report = migrate(&root).unwrap();
        assert!(!report.done.is_empty() && report.pending.is_empty());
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
            text.starts_with("mien/\n") && !text.contains(".agent-worktrees") && !text.contains(".conversations"),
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
        assert!(!migrate(&root).unwrap().done.is_empty());
        assert!(!pending(&root));
        assert!(migrate(&root).unwrap().done.is_empty());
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

        let report = migrate(&root).unwrap();
        let warning = report.warning().unwrap();
        assert!(
            warning.contains("note.txt") && !warning.contains("seul.txt"),
            "{warning}"
        );
        // Rien n'a changé : pas de nouvelle tentative ni de nouvel avertissement.
        assert!(!pending(&root));
        let again = migrate(&root).unwrap();
        assert!(again.done.is_empty() && again.pending.is_empty(), "{again:?}");
        // Un changement dans l'ancien dossier relance la fusion.
        std::fs::write(old.join("autre.txt"), "autre").unwrap();
        assert!(pending(&root));
        let again = migrate(&root).unwrap();
        assert!(again.warning().unwrap().contains("note.txt"));
        assert!(new.join("autre.txt").exists() && !pending(&root));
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
        let wt = legacy_worktree(&root, "t1");
        let other = root.join(WORKTREES_DIR).join("t1");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("autre.txt"), "autre").unwrap();
        let report = migrate(&root).unwrap();
        let warning = report.warning().unwrap();
        assert!(warning.contains("t1") && warning.contains("existe déjà"), "{warning}");
        // Rien n'est écrasé et le worktree d'origine reste utilisable à l'ancien endroit.
        assert!(wt.join("a.txt").exists());
        assert_eq!(std::fs::read_to_string(other.join("autre.txt")).unwrap(), "autre");
        assert_eq!(super::super::worktree_path(&root, "t1"), wt);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_while_a_graph_runs() {
        let root = project();
        let wt = legacy_worktree(&root, "t1");
        let _running = crate::scheduler::test_running(&root);
        let report = migrate(&root).unwrap();
        assert!(report.done.is_empty());
        assert!(report.warning().unwrap().contains("un graphe tourne"));
        assert!(wt.join("a.txt").exists() && !root.join(WORKTREES_DIR).join("t1").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Graphe en cours d'après la base, sans exécution dans cette instance (autre instance
    /// d'IDEuh, plantage) : la migration attend aussi.
    #[test]
    fn refuses_while_the_database_says_a_graph_runs() {
        let root = project();
        let wt = legacy_worktree(&root, "t1");
        let db = super::super::open_db(&root).unwrap();
        db.execute_batch(
            "INSERT INTO graphs (title, objective, summary, status, config, created_at)
             VALUES ('Ailleurs', '', '', 'running', '{}', 0)",
        )
        .unwrap();
        let report = migrate(&root).unwrap();
        let warning = report.warning().unwrap();
        assert!(
            warning.contains("un graphe tourne") && warning.contains("Ailleurs"),
            "{warning}"
        );
        assert!(wt.join("a.txt").exists() && !root.join(WORKTREES_DIR).join("t1").exists());
        // En pause, il ne retient plus la migration.
        db.execute_batch("UPDATE graphs SET status = 'paused'").unwrap();
        drop(db);
        assert!(migrate(&root).unwrap().pending.is_empty());
        assert!(root.join(WORKTREES_DIR).join("t1/a.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_worktree_with_live_process_and_database_path() {
        let root = project();
        let busy = legacy_worktree(&root, "occupe");
        let free = legacy_worktree(&root, "libre");
        let db = super::super::open_db(&root).unwrap();
        for (node, wt) in [("a", &busy), ("b", &free)] {
            db.execute(
                "INSERT INTO graph_media (graph_id, node_id, at, file, source, tool, size, hash)
                 VALUES (1, ?1, 0, 'f', ?2, 't', 1, 'h')",
                [node, &wt.join("shot.png").slash()],
            )
            .unwrap();
        }
        drop(db);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&busy)
            .spawn()
            .unwrap();
        let report = migrate(&root).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let warning = report.warning().unwrap();
        assert!(warning.contains("occupe") && warning.contains("processus"), "{warning}");
        // L'élément occupé reste en place (chemin en base inchangé), l'autre est déplacé.
        assert!(busy.join("a.txt").exists());
        assert_eq!(super::super::worktree_path(&root, "occupe"), busy);
        assert!(root.join(WORKTREES_DIR).join("libre/a.txt").exists());
        let db = super::super::open_db(&root).unwrap();
        let source = |node: &str| -> String {
            db.query_row("SELECT source FROM graph_media WHERE node_id = ?1", [node], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(source("a"), busy.join("shot.png").slash());
        assert_eq!(source("b"), root.join(WORKTREES_DIR).join("libre/shot.png").slash());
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

//! Brouillon de commit d'un dépôt : message, fichiers décochés, blocs écartés, amend. Le message
//! et les fichiers décochés sont gardés d'une session à l'autre, au même endroit et au même format
//! que la version Tauri (`ideuh.commit:<racine>`, voir [`crate::local_store`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::messages::{Refusal, is_resumable};
use crate::core::Core;
use crate::error::Result;
use crate::git::{ChangeKind, FileChange, GitStatus};
use crate::git_cli::{Hunk, PartialFile};
use crate::local_store::{self, CommitDraft};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    root: String,
    pub message: String,
    amend: bool,
    /// Fichiers décochés ; tout le reste (y compris ce qui apparaît ensuite) est coché.
    excluded: BTreeSet<String>,
    /// Blocs écartés du commit, par fichier (commit partiel) ; jamais de liste vide.
    hunks: BTreeMap<String, Vec<Hunk>>,
    /// Message du dernier commit, repris par l'amend.
    last_message: String,
}

/// Paramètres de [`crate::git_cli::git_commit`].
#[derive(Debug, Clone, PartialEq)]
pub struct CommitRequest {
    pub message: String,
    /// Fichiers commités en entier.
    pub paths: Vec<String>,
    pub amend: bool,
    pub partial: Vec<PartialFile>,
}

impl Draft {
    /// Brouillon vide du dépôt `root`.
    pub fn empty(root: &str) -> Self {
        Self {
            root: root.to_string(),
            ..Self::default()
        }
    }

    /// Brouillon enregistré du dépôt `root`, vide s'il n'y en a pas.
    pub fn load(core: &Core, root: &str) -> Result<Self> {
        let saved = local_store::commit_draft(core, root)?.unwrap_or_default();
        Ok(Self {
            root: root.to_string(),
            message: saved.message,
            excluded: saved
                .excluded
                .into_iter()
                .filter_map(|(path, excluded)| excluded.then_some(path))
                .collect(),
            ..Self::default()
        })
    }

    /// Enregistre le message et les fichiers décochés.
    pub fn save(&self, core: &Core) -> Result<()> {
        let saved = CommitDraft {
            message: self.message.clone(),
            excluded: self.excluded.iter().map(|path| (path.clone(), true)).collect(),
        };
        local_store::save_commit_draft(core, &self.root, &saved)
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn is_checked(&self, path: &str) -> bool {
        !self.excluded.contains(path)
    }

    pub fn set_checked(&mut self, path: &str, on: bool) {
        if on {
            self.excluded.remove(path);
        } else {
            self.excluded.insert(path.to_string());
        }
    }

    /// Fichiers cochés parmi les modifications actuelles (avec l'ancien chemin des renommés).
    pub fn checked_paths(&self, changes: &[FileChange]) -> Vec<String> {
        changes
            .iter()
            .filter(|c| self.is_checked(&c.path))
            .flat_map(|c| std::iter::once(&c.path).chain(&c.old_path))
            .cloned()
            .collect()
    }

    /// Blocs écartés d'un fichier.
    pub fn excluded_hunks(&self, path: &str) -> &[Hunk] {
        self.hunks.get(path).map_or(&[], Vec::as_slice)
    }

    /// Oublie les blocs écartés d'un fichier qui n'existent plus dans `current`, ses blocs relus :
    /// le commit serait refusé, sans moyen de les inclure de nouveau.
    pub fn retain_hunks(&mut self, path: &str, current: &[Hunk]) {
        if let Some(hunks) = self.hunks.get_mut(path) {
            hunks.retain(|hunk| current.contains(hunk));
            if hunks.is_empty() {
                self.hunks.remove(path);
            }
        }
    }

    /// Inclut ou écarte un bloc du prochain commit.
    pub fn toggle_hunk(&mut self, path: &str, hunk: Hunk) {
        let mut hunks = self.hunks.remove(path).unwrap_or_default();
        match hunks.iter().position(|h| *h == hunk) {
            Some(i) => {
                hunks.remove(i);
            }
            None => hunks.push(hunk),
        }
        if !hunks.is_empty() {
            self.hunks.insert(path.to_string(), hunks);
        }
    }

    pub fn amend(&self) -> bool {
        self.amend
    }

    /// Coche ou décoche l'amend. Vrai : le message est vide, celui du dernier commit
    /// ([`crate::git_cli::git_last_message`]) est à donner à [`Self::fill_last_message`]. À la
    /// décoche, un message repris et resté tel quel est retiré.
    pub fn set_amend(&mut self, on: bool) -> bool {
        self.amend = on;
        if !on && self.message == self.last_message {
            self.message.clear();
        }
        on && self.message.trim().is_empty()
    }

    /// Reprend le message du dernier commit, sauf si l'amend a été décoché ou un message écrit
    /// pendant sa lecture.
    pub fn fill_last_message(&mut self, message: String) {
        if self.amend && self.message.trim().is_empty() {
            self.message.clone_from(&message);
        }
        self.last_message = message;
    }

    /// Fichiers dont Claude doit décrire les modifications.
    pub fn paths_to_describe(&self, changes: &[FileChange]) -> std::result::Result<Vec<String>, Refusal> {
        let paths = self.checked_paths(changes);
        if paths.is_empty() && !self.amend {
            return Err(Refusal::NothingToDescribe);
        }
        Ok(paths)
    }

    /// L'état du dépôt permet un commit : aucune opération en cours (la conclure passe par
    /// [`crate::git_rebase::git_continue`], un commit partiel fausserait l'index et perdrait le second
    /// parent d'une fusion), et aucun fichier coché en conflit. Une bissection n'empêche rien. Les
    /// commandes de [`crate::git_cli`] refusent aussi ces cas.
    pub fn can_commit(&self, status: &GitStatus) -> std::result::Result<(), Refusal> {
        if status.operation.as_deref().is_some_and(is_resumable) {
            return Err(Refusal::OperationPending);
        }
        let conflicted = |c: &FileChange| c.kind == ChangeKind::Conflicted && self.is_checked(&c.path);
        if status.changes.iter().any(conflicted) {
            return Err(Refusal::Conflicted);
        }
        Ok(())
    }

    /// Commit à lancer : fichiers cochés, en partie pour ceux dont des blocs sont écartés. Refusé
    /// quand l'état du dépôt ne le permet pas ([`Self::can_commit`]).
    pub fn commit_request(&self, status: &GitStatus) -> std::result::Result<CommitRequest, Refusal> {
        self.can_commit(status)?;
        if self.message.trim().is_empty() {
            return Err(Refusal::NoMessage);
        }
        let paths = self.checked_paths(&status.changes);
        if paths.is_empty() && !self.amend {
            return Err(Refusal::NoFiles);
        }
        let (partial, paths): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| self.hunks.contains_key(path));
        Ok(CommitRequest {
            message: self.message.clone(),
            paths,
            amend: self.amend,
            partial: partial
                .into_iter()
                .map(|path| PartialFile {
                    excluded: self.excluded_hunks(&path).to_vec(),
                    path,
                })
                .collect(),
        })
    }

    /// Après un commit réussi, dont le message était `sent` : celui écrit entre-temps est gardé. Les
    /// fichiers décochés le restent ; on oublie ceux qui n'ont plus de modification. `changes` :
    /// l'état relu après le commit.
    pub fn committed(&mut self, sent: &str, changes: &[FileChange]) {
        if self.message == sent {
            self.message.clear();
        }
        self.amend = false;
        self.hunks.clear();
        let remaining: HashSet<&str> = changes.iter().map(|c| c.path.as_str()).collect();
        self.excluded.retain(|path| remaining.contains(path.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testing::core_in;
    use crate::git::ChangeKind;

    fn change(path: &str, old_path: Option<&str>) -> FileChange {
        FileChange {
            path: path.into(),
            rel_path: path.into(),
            kind: ChangeKind::Modified,
            staged: false,
            old_path: old_path.map(String::from),
        }
    }

    fn status(changes: Vec<FileChange>, operation: Option<&str>) -> GitStatus {
        GitStatus {
            is_repo: true,
            changes,
            operation: operation.map(String::from),
            ..Default::default()
        }
    }

    fn hunk(line: u32) -> Hunk {
        Hunk {
            old_start: line,
            old_lines: 1,
            new_start: line,
            new_lines: 1,
        }
    }

    #[test]
    fn the_draft_of_each_repository_is_kept_between_sessions() {
        let base = std::env::temp_dir().join(format!("ideuh-draft-{}", uuid::Uuid::new_v4()));
        let (core, _) = core_in(&base);
        let mut draft = Draft::load(&core, "/p").unwrap();
        assert_eq!((draft.root(), draft.message.as_str()), ("/p", ""));
        draft.message = "Titre\n\ndétail".into();
        draft.set_checked("/p/a", false);
        draft.set_checked("/p/b", false);
        draft.set_checked("/p/b", true);
        draft.toggle_hunk("/p/c", hunk(1));
        draft.set_amend(true);
        draft.save(&core).unwrap();

        let again = Draft::load(&core, "/p").unwrap();
        let other = Draft::load(&core, "/autre").unwrap();
        crate::test_util::remove_dir(&base);
        assert_eq!(again.message, "Titre\n\ndétail");
        assert!(!again.is_checked("/p/a") && again.is_checked("/p/b"));
        // Ni l'amend ni les blocs écartés ne sont mémorisés.
        assert!(!again.amend() && again.excluded_hunks("/p/c").is_empty());
        assert_eq!((other.message.as_str(), other.is_checked("/p/a")), ("", true));
    }

    #[test]
    fn a_commit_takes_the_checked_files_and_hunks() {
        let changes = status(
            vec![change("a", None), change("b", Some("vieux")), change("c", None)],
            None,
        );
        let mut draft = Draft::default();
        assert_eq!(draft.commit_request(&changes), Err(Refusal::NoMessage));
        draft.message = "m".into();
        draft.set_checked("a", false);
        draft.toggle_hunk("c", hunk(1));
        draft.toggle_hunk("c", hunk(5));
        draft.toggle_hunk("c", hunk(1));
        let request = draft.commit_request(&changes).unwrap();
        assert_eq!(request.paths, ["b", "vieux"]);
        assert_eq!(
            request.partial,
            [PartialFile {
                path: "c".into(),
                excluded: vec![hunk(5)]
            }]
        );
        // Tous les blocs de nouveau inclus : le fichier part en entier.
        draft.toggle_hunk("c", hunk(5));
        assert_eq!(draft.commit_request(&changes).unwrap().paths, ["b", "vieux", "c"]);
    }

    #[test]
    fn excluded_hunks_that_no_longer_exist_are_forgotten() {
        let mut draft = Draft::empty("/p");
        draft.toggle_hunk("c", hunk(1));
        draft.toggle_hunk("c", hunk(5));
        draft.retain_hunks("c", &[hunk(5), hunk(9)]);
        assert_eq!(draft.excluded_hunks("c"), [hunk(5)]);
        draft.retain_hunks("c", &[]);
        assert!(draft.hunks.is_empty());
    }

    #[test]
    fn without_a_file_only_an_amend_is_possible() {
        let mut draft = Draft {
            message: "m".into(),
            ..Default::default()
        };
        let clean = status(vec![], None);
        assert_eq!(draft.commit_request(&clean), Err(Refusal::NoFiles));
        assert_eq!(draft.paths_to_describe(&[]), Err(Refusal::NothingToDescribe));
        draft.set_amend(true);
        assert!(draft.commit_request(&clean).unwrap().amend);
        assert_eq!(draft.paths_to_describe(&[]), Ok(vec![]));
    }

    #[test]
    fn amend_borrows_the_last_message() {
        let mut draft = Draft::default();
        assert!(draft.set_amend(true));
        draft.fill_last_message("dernier".into());
        assert_eq!(draft.message, "dernier");
        // Repris tel quel : retiré à la décoche.
        assert!(!draft.set_amend(false));
        assert_eq!(draft.message, "");
        // Modifié : gardé.
        draft.set_amend(true);
        draft.fill_last_message("dernier".into());
        draft.message.push_str(" corrigé");
        draft.set_amend(false);
        assert_eq!(draft.message, "dernier corrigé");
        // Un message déjà écrit n'est pas remplacé.
        assert!(!draft.set_amend(true));
        draft.fill_last_message("autre".into());
        assert_eq!(draft.message, "dernier corrigé");
    }

    #[test]
    fn after_a_commit_only_files_still_changed_stay_unchecked() {
        let mut draft = Draft {
            message: "m".into(),
            ..Default::default()
        };
        draft.set_checked("a", false);
        draft.set_checked("parti", false);
        draft.toggle_hunk("c", hunk(1));
        draft.set_amend(true);
        draft.committed("m", &[change("a", None)]);
        assert_eq!((draft.message.as_str(), draft.amend()), ("", false));
        assert!(!draft.is_checked("a") && draft.is_checked("parti"));
        assert!(draft.excluded_hunks("c").is_empty());
    }

    #[test]
    fn a_message_written_during_the_commit_is_kept() {
        let mut draft = Draft {
            message: "suivant".into(),
            ..Default::default()
        };
        draft.committed("envoyé", &[]);
        assert_eq!(draft.message, "suivant");
        draft.committed("suivant", &[]);
        assert_eq!(draft.message, "");
    }

    #[test]
    fn no_commit_during_an_operation_or_with_a_checked_conflict() {
        let mut draft = Draft {
            message: "m".into(),
            ..Default::default()
        };
        let modified = || vec![change("a", None)];
        for operation in ["merge", "rebase", "cherry-pick", "revert"] {
            let pending = status(modified(), Some(operation));
            assert_eq!(draft.can_commit(&pending), Err(Refusal::OperationPending));
            assert_eq!(draft.commit_request(&pending), Err(Refusal::OperationPending));
        }
        assert!(draft.commit_request(&status(modified(), Some("bisect"))).is_ok());

        // Mise de côté réappliquée : un conflit, sans opération en cours.
        let conflicted = FileChange {
            kind: ChangeKind::Conflicted,
            ..change("b", None)
        };
        let status = status(vec![change("a", None), conflicted], None);
        assert_eq!(draft.can_commit(&status), Err(Refusal::Conflicted));
        assert_eq!(draft.commit_request(&status), Err(Refusal::Conflicted));
        draft.set_checked("b", false);
        assert_eq!(draft.commit_request(&status).unwrap().paths, ["a"]);
    }
}

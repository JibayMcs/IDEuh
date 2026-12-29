//! Règles du rebase interactif : commits que l'on peut réécrire, et liste valable. Les mêmes que
//! dans la version Tauri ; le cœur vérifie encore la liste avant de lancer Git.

use ideuh_core::git::CommitInfo;
use ideuh_core::git_rebase::Action;

/// Commits proposés d'office quand rien ne dit lesquels sont déjà poussés.
const DEFAULT_COUNT: usize = 10;

pub(super) const ACTIONS: [Action; 5] = [
    Action::Pick,
    Action::Reword,
    Action::Squash,
    Action::Fixup,
    Action::Drop,
];

/// Clé de traduction d'une action.
pub(super) fn action_key(action: Action) -> &'static str {
    match action {
        Action::Pick => "git.rebase.actions.pick",
        Action::Reword => "git.rebase.actions.reword",
        Action::Squash => "git.rebase.actions.squash",
        Action::Fixup => "git.rebase.actions.fixup",
        Action::Drop => "git.rebase.actions.drop",
    }
}

/// Suite de commits depuis HEAD, du plus récent au plus ancien, jusqu'à la première fusion exclue :
/// un rebase la mettrait à plat.
pub(super) fn chain(log: Vec<CommitInfo>) -> Vec<CommitInfo> {
    let mut expected = log.first().map(|commit| commit.id.clone());
    let mut chain = Vec::new();
    for commit in log {
        // Un journal mêle les commits des branches fusionnées.
        if expected.as_ref() != Some(&commit.id) || commit.parents.len() > 1 {
            break;
        }
        expected = commit.parents.first().cloned();
        chain.push(commit);
    }
    chain
}

/// Nombre de commits à montrer : jusqu'à `upto` compris (`None` s'il est hors d'atteinte), sinon
/// ceux qui ne sont pas encore poussés.
pub(super) fn depth(chain: &[CommitInfo], upto: Option<&str>, tracked: bool) -> Option<usize> {
    if let Some(upto) = upto {
        let index = chain.iter().position(|commit| commit.id == upto)?;
        return Some(index + 1);
    }
    if chain.is_empty() {
        return None;
    }
    let count = match tracked {
        true => chain.iter().take_while(|commit| commit.unpushed).count(),
        false => DEFAULT_COUNT,
    };
    Some(count.clamp(1, chain.len()))
}

/// La liste (du plus ancien au plus récent) peut être lancée : un commit gardé en tête, sans
/// fusion avec un précédent qui n'existe pas, et pas de message vide.
pub(super) fn is_valid<'a>(steps: impl IntoIterator<Item = (Action, Option<&'a str>)>) -> bool {
    let mut first = None;
    for (action, message) in steps {
        if action == Action::Reword && message.unwrap_or_default().trim().is_empty() {
            return false;
        }
        if action != Action::Drop {
            first.get_or_insert(action);
        }
    }
    first.is_some_and(|action| !matches!(action, Action::Squash | Action::Fixup))
}

/// Ce qu'un rebase de la liste efface ou réécrit, à confirmer avant de le lancer : les lignes
/// retirées (supprimées, ou fondues dans le commit précédent par squash ou fixup), puis celles dont
/// le commit est déjà poussé. `rows` : action, commit pas encore poussé, libellé.
pub(super) fn at_risk<'a>(
    rows: impl IntoIterator<Item = (Action, bool, &'a str)>,
    tracked: bool,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut removed, mut pushed) = (Vec::new(), Vec::new());
    for (action, unpushed, label) in rows {
        if matches!(action, Action::Drop | Action::Squash | Action::Fixup) {
            removed.push(label);
        }
        // Sans branche distante suivie, rien n'est « poussé ».
        if tracked && !unpushed {
            pushed.push(label);
        }
    }
    (removed, pushed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_squashes_and_pushed_commits_need_a_confirmation() {
        let rows = [
            (Action::Pick, true, "a"),
            (Action::Fixup, true, "b"),
            (Action::Drop, false, "c"),
            (Action::Reword, false, "d"),
        ];
        assert_eq!(at_risk(rows, true), (vec!["b", "c"], vec!["c", "d"]));
        // Sans branche distante, les commits ne sont jamais « poussés ».
        assert_eq!(at_risk(rows, false), (vec!["b", "c"], vec![]));
        // Rien à confirmer : des commits pas encore poussés, gardés ou reformulés.
        let safe = [(Action::Pick, true, "a"), (Action::Reword, true, "b")];
        assert_eq!(at_risk(safe, true), (vec![], vec![]));
    }

    fn commit(id: &str, parents: &[&str], unpushed: bool) -> CommitInfo {
        CommitInfo {
            id: id.into(),
            short: id.into(),
            summary: id.into(),
            message: id.into(),
            author: String::new(),
            email: String::new(),
            time: 0,
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            refs: Vec::new(),
            tags: Vec::new(),
            unpushed,
        }
    }

    #[test]
    fn a_merge_ends_the_chain() {
        let ids = |log| -> Vec<String> { chain(log).into_iter().map(|c| c.id).collect() };
        let log = vec![
            commit("d", &["c"], true),
            commit("c", &["b"], true),
            commit("b", &["a", "x"], false),
            commit("a", &[], false),
        ];
        assert_eq!(ids(log), ["d", "c"]);
        // Jusqu'à la racine.
        assert_eq!(
            ids(vec![commit("b", &["a"], true), commit("a", &[], true)]),
            ["b", "a"]
        );
        assert!(ids(vec![commit("m", &["a", "b"], true)]).is_empty());
    }

    #[test]
    fn the_commits_to_push_are_offered_first() {
        let chain = [
            commit("c", &["b"], true),
            commit("b", &["a"], true),
            commit("a", &[], false),
        ];
        assert_eq!(depth(&chain, None, true), Some(2));
        assert_eq!(depth(&chain, None, false), Some(3));
        assert_eq!(depth(&chain[2..], None, true), Some(1));
        assert_eq!(depth(&chain, Some("a"), true), Some(3));
        assert_eq!(depth(&chain, Some("ailleurs"), true), None);
        assert_eq!(depth(&[], None, true), None);
    }

    #[test]
    fn the_first_kept_commit_stands_alone() {
        use Action::{Drop, Fixup, Pick, Reword, Squash};
        let valid = |actions: &[Action]| is_valid(actions.iter().map(|a| (*a, Some("message"))));
        assert!(valid(&[Pick, Squash, Fixup, Drop]));
        assert!(valid(&[Drop, Reword, Squash]));
        assert!(!valid(&[Drop, Squash, Pick]));
        assert!(!valid(&[Fixup, Pick]));
        assert!(!valid(&[Drop, Drop]));
        assert!(!is_valid([(Pick, None), (Reword, Some("  \n"))]));
    }
}

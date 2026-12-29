//! Mises de côté (`git stash`) : agir sur celle que l'utilisateur a vue, et pas sur une autre.

use crate::git::StashInfo;

/// La mise de côté `seen`, telle qu'affichée, est toujours à sa place dans `current`, la pile relue
/// juste avant d'agir. Git ne la désigne que par son rang, et la pile est commune à tous les
/// worktrees : un autre outil a pu y toucher depuis l'affichage.
pub fn is_in_place(current: &[StashInfo], seen: &StashInfo) -> bool {
    current.contains(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stash(index: usize, message: &str, time: i64) -> StashInfo {
        StashInfo {
            index,
            message: message.into(),
            time,
        }
    }

    #[test]
    fn a_stash_that_moved_is_not_the_one_seen() {
        let seen = stash(0, "On main: essai", 10);
        assert!(is_in_place(&[seen.clone(), stash(1, "autre", 5)], &seen));
        // Une nouvelle mise de côté l'a poussée d'un rang, même avec le même message.
        let pushed = [stash(0, "On main: essai", 20), stash(1, "On main: essai", 10)];
        assert!(!is_in_place(&pushed, &seen));
        assert!(!is_in_place(&[], &seen));
    }
}

//! Actions du rebase interactif et leurs libellés. Les règles (commits que l'on peut réécrire, liste
//! valable, risques) sont dans le cœur.

pub(super) use ideuh_core::git_model::rebase_plan::{at_risk, chain, depth, is_valid};
use ideuh_core::git_rebase::Action;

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

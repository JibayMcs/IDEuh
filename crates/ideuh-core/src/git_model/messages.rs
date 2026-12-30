//! Textes des opérations Git, dans la langue de l'interface : opération en cours, réussite, refus
//! et erreurs. Les questions de confirmation restent à l'interface (clés `git.*`).

use super::queue::Failure;
use crate::error::Error;
use crate::git_rebase::RebaseOutcome;
use crate::i18n::{Lang, Param, catalog};

/// Opérations que Git laisse en cours sur un conflit, et que l'on peut reprendre ou abandonner.
const RESUMABLE: [&str; 4] = ["merge", "rebase", "cherry-pick", "revert"];

fn t(lang: Lang, key: &str, params: &[(&str, Param)]) -> String {
    catalog().translate(lang, key, params).into_owned()
}

/// Opération Git demandée par l'utilisateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    Commit,
    Amend,
    /// Fichiers ou bloc ramenés à HEAD.
    Rollback,
    Push,
    Pull,
    Fetch,
    /// `remote` : `name` est une branche distante (`origin/x`), suivie par une branche locale.
    Checkout {
        name: String,
        remote: bool,
    },
    CreateBranch {
        name: String,
    },
    /// `name` : nouveau nom.
    RenameBranch {
        name: String,
    },
    DeleteBranch {
        name: String,
    },
    Merge {
        name: String,
    },
    Revert,
    CherryPick,
    /// Conflit d'un fichier (`name`) résolu : tout un côté, ou marqué résolu.
    Resolve {
        name: String,
    },
    CreateTag {
        name: String,
    },
    DeleteTag {
        name: String,
    },
    PushTag {
        name: String,
    },
    Rebase,
    /// Reprise de l'opération arrêtée (`merge`, `rebase`…).
    Continue {
        operation: String,
    },
    Abort,
    StashPush,
    StashApply,
    StashPop,
    StashDrop,
}

impl GitOp {
    /// « Push… », affiché pendant l'opération.
    pub fn label(&self, lang: Lang) -> String {
        let name = match self {
            Self::Checkout { name, .. } | Self::Merge { name } => name.as_str(),
            _ => "",
        };
        let key = match self {
            Self::Commit => "commit",
            Self::Amend => "amend",
            Self::Rollback => "rollback",
            Self::Push | Self::PushTag { .. } => "push",
            Self::Pull => "pull",
            Self::Fetch => "fetch",
            Self::Checkout { .. } => "checkout",
            Self::CreateBranch { .. } => "createBranch",
            Self::RenameBranch { .. } => "renameBranch",
            Self::DeleteBranch { .. } | Self::StashDrop => "deleting",
            Self::Merge { .. } => "merge",
            Self::Revert => "revert",
            Self::CherryPick => "cherryPick",
            Self::Resolve { .. } | Self::StashApply | Self::StashPop => "applying",
            Self::CreateTag { .. } | Self::DeleteTag { .. } => "tag",
            Self::Rebase => "rebase",
            Self::Continue { .. } => "continue",
            Self::Abort => "abort",
            Self::StashPush => "stash",
        };
        t(lang, &format!("git.busy.{key}"), &[("name", name.into())])
    }

    /// Message de réussite. `output` : ce qu'a renvoyé la commande (résumé du commit, sortie de
    /// push, de pull ou de merge), vide sinon. `None` : la réussite se voit d'elle-même.
    pub fn done(&self, lang: Lang, output: &str) -> Option<String> {
        let result = |empty: &str| match last_line(output) {
            "" => t(lang, empty, &[]),
            line => line.to_string(),
        };
        let named = |key: &str, name: &str| t(lang, key, &[("name", name.into())]);
        let summary = |key: &str| t(lang, key, &[("summary", output.into())]);
        Some(match self {
            Self::Rollback => return None,
            Self::Commit => summary("git.commit.created"),
            Self::Amend => summary("git.commit.amended"),
            Self::Push => t(
                lang,
                "git.remote.pushDone",
                &[("result", result("git.remote.upToDate").into())],
            ),
            Self::Pull => t(
                lang,
                "git.remote.pullDone",
                &[("result", result("git.remote.upToDate").into())],
            ),
            Self::Fetch => t(lang, "git.remote.fetchDone", &[]),
            Self::Checkout { name, remote } => {
                let local = match name.split_once('/') {
                    Some((_, local)) if *remote => local,
                    _ => name,
                };
                named("git.branch.checkedOut", local)
            }
            Self::CreateBranch { name } => named("git.branch.created", name),
            Self::RenameBranch { name } => named("git.branch.renamed", name),
            Self::DeleteBranch { name } => named("git.branch.deleted", name),
            Self::Merge { .. } => t(
                lang,
                "git.merge.done",
                &[("result", result("git.merge.finished").into())],
            ),
            Self::Revert => summary("git.revert.done"),
            Self::CherryPick => summary("git.cherryPick.done"),
            Self::Resolve { name } => named("conflicts.resolved", name),
            Self::CreateTag { name } => named("git.tag.created", name),
            Self::DeleteTag { name } => named("git.tag.deleted", name),
            Self::PushTag { name } => named("git.tag.pushed", name),
            Self::Rebase => t(lang, "git.rebase.done", &[]),
            // Une phrase par opération : le genre et l'article changent de l'une à l'autre.
            Self::Continue { operation } if is_resumable(operation) => {
                t(lang, &format!("git.continue.completed.{operation}"), &[])
            }
            Self::Continue { operation } => t(lang, "git.continue.done", &[("op", capitalized(operation).into())]),
            Self::Abort => t(lang, "git.abort.done", &[]),
            Self::StashPush => t(lang, "git.stash.pushed", &[]),
            Self::StashApply => t(lang, "git.stash.applied", &[]),
            Self::StashPop => t(lang, "git.stash.popped", &[]),
            Self::StashDrop => t(lang, "git.stash.dropped", &[]),
        })
    }

    /// Fin d'un rebase ou d'une reprise : terminé, ou arrêté sur un conflit (la suite se fait
    /// depuis le panneau Changes).
    pub fn outcome(&self, lang: Lang, outcome: &RebaseOutcome) -> Option<String> {
        match outcome {
            RebaseOutcome::Done => self.done(lang, ""),
            RebaseOutcome::Stopped { message } => {
                let text = with_changes_view(lang, "git.continue.conflicts");
                Some(if message.is_empty() {
                    text
                } else {
                    format!("{text}\n{message}")
                })
            }
        }
    }

    /// Conflits laissés par une fusion, un revert ou un cherry-pick : à dire après l'opération,
    /// qu'elle ait réussi ou non. `pending` : `GitStatus::operation`, relue après elle.
    pub fn conflicts(&self, lang: Lang, pending: Option<&str>) -> Option<String> {
        let own = match self {
            Self::Merge { .. } => "merge",
            Self::Revert => "revert",
            Self::CherryPick => "cherry-pick",
            _ => return None,
        };
        (pending == Some(own)).then(|| with_changes_view(lang, "git.conflictsToResolve"))
    }
}

fn with_changes_view(lang: Lang, key: &str) -> String {
    t(lang, key, &[("view", t(lang, "common.views.changes", &[]).into())])
}

/// Réussite d'un « Commit et push » : le commit, puis le résultat du push.
pub fn commit_and_push_done(lang: Lang, summary: &str, push_output: &str) -> String {
    let commit = t(lang, "git.commit.pushPrefix", &[("summary", summary.into())]);
    let push = GitOp::Push.done(lang, push_output).unwrap_or_default();
    format!("{commit}\n{push}")
}

/// L'opération peut être reprise ou abandonnée depuis IDEuh.
pub fn is_resumable(operation: &str) -> bool {
    RESUMABLE.contains(&operation)
}

/// « la fusion », « le rebase »… (nom brut pour une opération inconnue).
pub fn operation_label(operation: &str, lang: Lang) -> String {
    if is_resumable(operation) {
        t(lang, &format!("git.operations.{operation}"), &[])
    } else {
        operation.to_string()
    }
}

/// Bandeau de Changes pendant une opération en cours.
pub fn operation_banner(operation: &str, lang: Lang) -> String {
    if is_resumable(operation) {
        t(lang, &format!("git.banner.{operation}"), &[])
    } else {
        t(lang, "git.banner.other", &[("op", capitalized(operation).into())])
    }
}

/// Action refusée avant de lancer Git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NoMessage,
    NoFiles,
    /// Aucun fichier coché dont décrire les modifications.
    NothingToDescribe,
    /// Le fichier a des modifications non enregistrées, que Git ne verrait pas.
    Unsaved,
    /// Fusion, rebase, cherry-pick ou revert en cours : seul « Continuer » le conclut.
    OperationPending,
    /// Un fichier coché est en conflit.
    Conflicted,
}

impl Refusal {
    pub fn message(self, lang: Lang) -> String {
        let key = match self {
            Self::NoMessage => "git.commit.noMessage",
            Self::NoFiles => "git.commit.noFiles",
            Self::NothingToDescribe => "git.generate.noFiles",
            Self::Unsaved => "git.hunks.saveFirst",
            Self::OperationPending => "git.commit.operationPending",
            Self::Conflicted => "git.commit.conflicted",
        };
        t(lang, key, &[])
    }
}

impl Failure {
    /// Texte à afficher ; `None` si l'utilisateur a lui-même arrêté l'opération.
    pub fn message(&self, lang: Lang) -> Option<String> {
        match self {
            Self::Busy(op) => Some(t(lang, "git.busyOperation", &[("op", op.label(lang).into())])),
            Self::Failed(error) => error_text(error),
        }
    }
}

/// Texte d'une erreur ; `None` pour une annulation demandée (génération du message arrêtée).
pub fn error_text(error: &Error) -> Option<String> {
    (!error.is_cancelled()).then(|| error.to_string())
}

fn last_line(output: &str) -> &str {
    output.trim().lines().last().unwrap_or("")
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lang::{En, Fr};

    fn merge() -> GitOp {
        GitOp::Merge { name: "f".into() }
    }

    /// Toutes les opérations ont un libellé et un message traduits, dans les deux langues.
    #[test]
    fn every_operation_has_its_texts() {
        let name = || "x".to_string();
        let all = [
            GitOp::Commit,
            GitOp::Amend,
            GitOp::Rollback,
            GitOp::Push,
            GitOp::Pull,
            GitOp::Fetch,
            GitOp::Checkout {
                name: name(),
                remote: false,
            },
            GitOp::CreateBranch { name: name() },
            GitOp::RenameBranch { name: name() },
            GitOp::DeleteBranch { name: name() },
            merge(),
            GitOp::Revert,
            GitOp::CherryPick,
            GitOp::Resolve { name: name() },
            GitOp::CreateTag { name: name() },
            GitOp::DeleteTag { name: name() },
            GitOp::PushTag { name: name() },
            GitOp::Rebase,
            GitOp::Continue {
                operation: "rebase".into(),
            },
            GitOp::Abort,
            GitOp::StashPush,
            GitOp::StashApply,
            GitOp::StashPop,
            GitOp::StashDrop,
        ];
        let refusals = [
            Refusal::NoMessage,
            Refusal::NoFiles,
            Refusal::NothingToDescribe,
            Refusal::Unsaved,
            Refusal::OperationPending,
            Refusal::Conflicted,
        ];
        for lang in [Fr, En] {
            let texts = all
                .iter()
                .flat_map(|op| [Some(op.label(lang)), op.done(lang, "")])
                .flatten()
                .chain(refusals.map(|r| r.message(lang)));
            for text in texts {
                assert!(!text.starts_with("git.") && !text.starts_with("conflicts."), "{text}");
                assert!(!text.contains('{'), "{text}");
            }
        }
    }

    #[test]
    fn results_quote_the_last_line_of_git() {
        let push = |out| GitOp::Push.done(Fr, out).unwrap();
        assert_eq!(
            push("To origin\n  a..b  main -> main\n\n"),
            "Push :   a..b  main -> main"
        );
        assert_eq!(push("\n"), "Push : à jour");
        assert_eq!(merge().done(Fr, "").unwrap(), "Fusion : terminée");
        assert_eq!(GitOp::Commit.done(Fr, "Titre").unwrap(), "Commit créé : Titre");
        assert_eq!(commit_and_push_done(Fr, "Titre", ""), "Commit Titre\nPush : à jour");
    }

    #[test]
    fn a_remote_branch_is_named_without_its_remote() {
        let done = |name: &str, remote| {
            GitOp::Checkout {
                name: name.into(),
                remote,
            }
            .done(Fr, "")
        };
        assert_eq!(done("origin/feat/x", true).unwrap(), "Branche feat/x");
        assert_eq!(done("feat/x", false).unwrap(), "Branche feat/x");
    }

    #[test]
    fn a_stopped_operation_points_to_the_changes_view() {
        let stopped = |message: &str| {
            let outcome = RebaseOutcome::Stopped {
                message: message.into(),
            };
            GitOp::Rebase.outcome(Fr, &outcome).unwrap()
        };
        let view = t(Fr, "common.views.changes", &[]);
        assert!(stopped("").contains(&view) && !stopped("").contains('\n'));
        assert!(stopped("détail").ends_with("\ndétail"));
        let resumed = GitOp::Continue {
            operation: "merge".into(),
        };
        assert_eq!(
            resumed.outcome(Fr, &RebaseOutcome::Done).unwrap(),
            "La fusion est terminée."
        );
        for operation in RESUMABLE {
            for lang in [Fr, En] {
                let resumed = GitOp::Continue {
                    operation: operation.into(),
                };
                let text = resumed.outcome(lang, &RebaseOutcome::Done).unwrap();
                assert!(!text.starts_with("git.") && !text.contains(':'), "{text}");
            }
        }

        assert!(merge().conflicts(Fr, Some("merge")).unwrap().contains(&view));
        assert_eq!(merge().conflicts(Fr, None), None);
        assert_eq!(GitOp::Push.conflicts(Fr, Some("merge")), None);
    }

    #[test]
    fn names_of_the_pending_operation() {
        assert_eq!(operation_label("rebase", Fr), "le rebase");
        assert_eq!(operation_label("bisect", Fr), "bisect");
        assert_eq!(operation_banner("bisect", Fr), "Bisect en cours.");
        assert!(operation_banner("merge", Fr).starts_with("Fusion en cours"));
        assert!(is_resumable("revert") && !is_resumable("bisect"));
    }

    #[test]
    fn failures_are_explained_unless_the_user_stopped() {
        assert_eq!(
            Failure::Busy(GitOp::Push).message(Fr).unwrap(),
            "Opération Git en cours : Push…"
        );
        assert_eq!(Failure::Failed(Error::msg("refusé")).message(Fr).unwrap(), "refusé");
        assert_eq!(Failure::Failed(Error::Cancelled).message(Fr), None);
        // Un texte qui y ressemble reste une erreur à dire.
        assert!(Failure::Failed(Error::msg("annulé")).message(Fr).is_some());
    }
}

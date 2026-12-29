//! Actions possibles sur un nœud selon son type et son état, comme `src/lib/nodeActions.ts`.
//! Règles pures ; ce que fait chaque action est dans la vue.

use ideuh_core::graph_model::edit;
use ideuh_core::orchestrator::{GraphNode, GraphStatus, NodeKind, NodeState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeActionId {
    /// Correction (nœud Correction) ou, s'il n'y a qu'à écarter, relance.
    Fix,
    /// Consigne à l'agent arrêté.
    Instruct,
    /// « C'est fait » d'une action humaine.
    Done,
    Approve,
    SeeChanges,
    /// Refuser une action humaine ou une validation : ses dépendants restent bloqués.
    Reject,
    /// Relancer (« Revérifier » pour un agent).
    Retry,
    Reset,
    /// Valider tel quel.
    MarkDone,
    Skip,
    /// Annuler la montée : retire le relais en attente d'accord.
    CancelClimb,
    Session,
    Watch,
    TakeOver,
    Stop,
}

#[derive(Debug, Clone, Copy)]
pub struct ActionNode {
    pub kind: NodeKind,
    pub state: NodeState,
    /// Le nœud a une tâche (worktree et session).
    pub task: bool,
    /// Montée proposée, qui attend un accord (état donné par le cœur).
    pub climb_pending: bool,
}

impl ActionNode {
    pub fn of(node: &GraphNode) -> Self {
        Self {
            kind: node.kind,
            state: node.state,
            task: node.task_id.is_some(),
            climb_pending: node.climb_pending(),
        }
    }

    /// Nœud qui attend une décision de l'utilisateur.
    pub fn waiting(&self) -> bool {
        matches!(self.state, NodeState::Blocked | NodeState::Failed)
    }

    fn report(&self) -> bool {
        matches!(
            self.kind,
            NodeKind::Check | NodeKind::Test | NodeKind::Shell
        )
    }
}

/// Le nœud peut être corrigé par un nœud Correction.
pub fn can_fix(n: ActionNode) -> bool {
    let blocked = n.state == NodeState::Blocked
        && (n.report() || matches!(n.kind, NodeKind::Review | NodeKind::Approval));
    blocked || (n.state == NodeState::Failed && n.kind != NodeKind::Agent)
}

/// Vérification arrêtée : son rapport suffit à lancer une correction.
pub fn has_report(n: ActionNode) -> bool {
    n.state == NodeState::Blocked && n.report()
}

/// Décisions d'un nœud arrêté ou en échec, dans l'ordre des boutons. `run` : un run est en cours,
/// ses changements peuvent être montrés.
pub fn decision_actions(n: ActionNode, run: bool) -> Vec<NodeActionId> {
    use NodeActionId as A;
    let mut out = Vec::new();
    if !n.waiting() {
        return out;
    }
    let blocked = n.state == NodeState::Blocked;
    let gate = matches!(n.kind, NodeKind::Human | NodeKind::Approval);
    let mut add = |on: bool, action| {
        if on {
            out.push(action);
        }
    };
    add(can_fix(n), A::Fix);
    add(blocked && n.kind == NodeKind::Agent, A::Instruct);
    add(blocked && n.kind == NodeKind::Human, A::Done);
    add(blocked && n.kind == NodeKind::Approval, A::Approve);
    add(
        blocked && n.kind == NodeKind::Approval && run,
        A::SeeChanges,
    );
    add(blocked && gate, A::Reject);
    add((blocked && !gate) || n.state == NodeState::Failed, A::Retry);
    add(n.kind == NodeKind::Agent && n.task, A::Reset);
    add(blocked && !gate, A::MarkDone);
    add(n.climb_pending, A::CancelClimb);
    add(true, A::Skip);
    out
}

/// Actions sur l'exécution (pied du panneau). `session` : la session de l'agent est connue.
pub fn run_actions(n: ActionNode, session: bool) -> Vec<NodeActionId> {
    use NodeActionId as A;
    let mut out = Vec::new();
    if n.task {
        if !n.state.is_active() {
            out.push(A::Session);
        } else {
            if n.kind == NodeKind::Agent {
                out.push(A::Watch);
            }
            if session {
                out.push(A::TakeOver);
            }
            if matches!(n.state, NodeState::Running | NodeState::Repairing) {
                out.push(A::Stop);
            }
        }
    }
    if matches!(n.state, NodeState::Pending | NodeState::Ready) {
        out.push(A::Skip);
    }
    out
}

/// L'action fait encore partie de celles que propose l'état du nœud : à vérifier juste avant de la
/// lancer, l'état a pu changer depuis le dessin du bouton ou pendant une confirmation.
pub fn allowed(n: ActionNode, run: bool, action: NodeActionId) -> bool {
    decision_actions(n, run).contains(&action) || run_actions(n, n.task).contains(&action)
}

/// Décisions d'un nœud, rangées pour l'affichage : les mêmes que [`decision_actions`], ni plus ni
/// moins.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Arranged {
    /// Les changements se regardent avant de décider.
    pub changes: bool,
    /// Ce qui fait avancer le graphe, mis en évidence.
    pub main: Option<NodeActionId>,
    pub others: Vec<NodeActionId>,
    /// Refus et actions exceptionnelles, à l'écart dans un menu.
    pub rare: Vec<NodeActionId>,
}

pub fn arrange(n: ActionNode, run: bool) -> Arranged {
    use NodeActionId as A;
    let mut actions = decision_actions(n, run);
    let mut take = |wanted: A| {
        let at = actions.iter().position(|action| *action == wanted)?;
        Some(actions.remove(at))
    };
    let changes = take(A::SeeChanges).is_some();
    // Une montée proposée s'accepte en relançant.
    let climb = if n.climb_pending {
        take(A::Retry)
    } else {
        None
    };
    let main = climb.or_else(|| {
        [A::Approve, A::Done, A::Instruct, A::Fix, A::Retry]
            .into_iter()
            .find_map(take)
    });
    let usual = |action: &A| matches!(action, A::Fix | A::Instruct | A::Retry | A::CancelClimb);
    let (others, rare) = actions.into_iter().partition(usual);
    Arranged {
        changes,
        main,
        others,
        rare,
    }
}

/// Ce que devient un message écrit à un nœud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkMode {
    /// Consigne à l'agent arrêté.
    Instruct,
    /// Demande de correction.
    Fix,
    /// Agent au travail : l'arrêter ou prendre la main d'abord.
    Busy,
    Nothing,
}

pub fn talk_mode(n: ActionNode) -> TalkMode {
    if n.state == NodeState::Blocked && n.kind == NodeKind::Agent {
        TalkMode::Instruct
    } else if can_fix(n) {
        TalkMode::Fix
    } else if matches!(n.kind, NodeKind::Agent | NodeKind::Explore) && n.state.is_active() {
        TalkMode::Busy
    } else {
        TalkMode::Nothing
    }
}

/// Point de pause possible : graphe modifiable et nœud pas terminé (`canPauseAfter`).
pub fn can_pause_after(graph: GraphStatus, state: NodeState) -> bool {
    edit::can_edit(graph) && !state.is_done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use NodeActionId as A;
    use NodeKind::{Agent, Approval, Check, Explore, Human, Review, Shell, Test};
    use NodeState::{Blocked, Failed, Merged, Pending, Ready, Running, Verifying};

    fn n(kind: NodeKind, state: NodeState, task: bool) -> ActionNode {
        ActionNode {
            kind,
            state,
            task,
            climb_pending: false,
        }
    }

    /// Table partagée avec `src/lib/nodeActions.test.ts` : les règles recopiées ici et dans
    /// `src/lib/nodeActions.ts` doivent donner les mêmes réponses. « Refuser » n'existe qu'ici.
    #[test]
    fn same_rules_as_the_tauri_version() {
        use serde_json::{Value, json};

        let table: Value =
            serde_json::from_str(include_str!("../../../../src/lib/nodeActions.parity.json"))
                .unwrap();
        let names = |key: &str| table[key].as_array().unwrap().clone();
        let parse = |v: &Value| -> (NodeKind, NodeState) {
            (
                serde_json::from_value(v["kind"].clone()).unwrap(),
                serde_json::from_value(v["state"].clone()).unwrap(),
            )
        };
        let id = |action: A| match action {
            A::Fix => "fix",
            A::Instruct => "instruct",
            A::Done => "done",
            A::Approve => "approve",
            A::SeeChanges => "seeChanges",
            A::Retry => "retry",
            A::Reset => "reset",
            A::MarkDone => "markDone",
            A::Skip => "skip",
            A::CancelClimb => "cancelClimb",
            other => panic!("{other:?} n'est pas une décision"),
        };
        let check = |case: &Value, node: ActionNode, run: bool| {
            let decisions: Vec<&str> = decision_actions(node, run)
                .into_iter()
                .filter(|a| *a != A::Reject)
                .map(id)
                .collect();
            let talk = match talk_mode(node) {
                TalkMode::Instruct => "instruct",
                TalkMode::Fix => "fix",
                TalkMode::Busy => "busy",
                TalkMode::Nothing => "none",
            };
            let expected = |key: &str, default: Value| case.get(key).cloned().unwrap_or(default);
            assert_eq!(
                json!(decisions),
                expected("decisions", json!([])),
                "{node:?}"
            );
            assert_eq!(
                json!(can_fix(node)),
                expected("canFix", json!(false)),
                "{node:?}"
            );
            assert_eq!(json!(talk), expected("talk", json!("none")), "{node:?}");
        };
        let cases = names("cases");
        for kind in names("kinds") {
            for state in names("states") {
                let at = json!({ "kind": kind, "state": state });
                let (kind, state) = parse(&at);
                let case = cases.iter().find(|c| parse(c) == (kind, state));
                check(case.unwrap_or(&at), n(kind, state, true), true);
            }
        }
        for case in names("variants") {
            let (kind, state) = parse(&case);
            let node = ActionNode {
                climb_pending: case["climbPending"] == true,
                ..n(kind, state, case["task"] == true)
            };
            check(&case, node, case["run"] == true);
        }
    }

    #[test]
    fn stopped_agent() {
        assert_eq!(
            decision_actions(n(Agent, Blocked, true), false),
            [A::Instruct, A::Retry, A::Reset, A::MarkDone, A::Skip]
        );
        // Sans tâche, pas de worktree à recréer.
        assert!(!decision_actions(n(Agent, Blocked, false), false).contains(&A::Reset));
    }

    #[test]
    fn failed_agent_is_retried_or_skipped() {
        assert_eq!(
            decision_actions(n(Agent, Failed, false), false),
            [A::Retry, A::Skip]
        );
        assert!(!can_fix(n(Agent, Failed, false)));
    }

    #[test]
    fn stopped_check() {
        assert_eq!(
            decision_actions(n(Check, Blocked, false), false),
            [A::Fix, A::Retry, A::MarkDone, A::Skip]
        );
        assert_eq!(
            decision_actions(n(Shell, Failed, false), false),
            [A::Fix, A::Retry, A::Skip]
        );
    }

    // `reject` s'ajoute aux boutons de la version Tauri.
    #[test]
    fn human_and_approval() {
        assert_eq!(
            decision_actions(n(Human, Blocked, false), false),
            [A::Done, A::Reject, A::Skip]
        );
        assert_eq!(
            decision_actions(n(Approval, Blocked, false), false),
            [A::Fix, A::Approve, A::Reject, A::Skip]
        );
        assert_eq!(
            decision_actions(n(Approval, Blocked, false), true),
            [A::Fix, A::Approve, A::SeeChanges, A::Reject, A::Skip]
        );
    }

    #[test]
    fn nothing_to_decide_unless_waiting() {
        for state in [Pending, Running, Merged] {
            assert!(decision_actions(n(Agent, state, true), false).is_empty());
        }
    }

    #[test]
    fn climb_waiting_for_approval_can_be_cancelled() {
        let climb = ActionNode {
            climb_pending: true,
            ..n(Agent, Blocked, false)
        };
        assert!(decision_actions(climb, false).contains(&A::CancelClimb));
    }

    #[test]
    fn running_agent() {
        assert_eq!(
            run_actions(n(Agent, Running, true), true),
            [A::Watch, A::TakeOver, A::Stop]
        );
        // Session inconnue : pas de reprise en main.
        assert_eq!(
            run_actions(n(Agent, Running, true), false),
            [A::Watch, A::Stop]
        );
        // En vérification : on ne l'arrête pas.
        assert_eq!(run_actions(n(Agent, Verifying, true), false), [A::Watch]);
    }

    #[test]
    fn stopped_agent_opens_its_session() {
        assert_eq!(run_actions(n(Agent, Blocked, true), true), [A::Session]);
    }

    #[test]
    fn waiting_node_is_only_skipped() {
        assert_eq!(run_actions(n(Agent, Pending, false), false), [A::Skip]);
        assert_eq!(run_actions(n(Check, Ready, false), false), [A::Skip]);
    }

    /// Rien n'est ajouté ni perdu par la mise en page, quel que soit le nœud.
    #[test]
    fn the_layout_neither_adds_nor_drops_an_action() {
        use NodeState::{Escalated, Integrating, Queued, Repairing, Reviewing, Skipped};
        let states = [
            Pending,
            Ready,
            Running,
            Verifying,
            Repairing,
            Reviewing,
            Queued,
            Integrating,
            Merged,
            Failed,
            Blocked,
            Skipped,
            Escalated,
        ];
        let kinds = [
            Agent,
            Approval,
            Check,
            Explore,
            Human,
            Review,
            Shell,
            Test,
            NodeKind::Notify,
        ];
        for kind in kinds {
            for state in states {
                for bits in 0..8 {
                    let node = ActionNode {
                        climb_pending: bits & 1 != 0,
                        ..n(kind, state, bits & 2 != 0)
                    };
                    let run = bits & 4 != 0;
                    let mut expected = decision_actions(node, run);
                    let Arranged {
                        changes,
                        main,
                        others,
                        rare,
                    } = arrange(node, run);
                    assert_eq!(main.is_some(), node.waiting(), "{node:?}");
                    let mut shown: Vec<A> = changes.then_some(A::SeeChanges).into_iter().collect();
                    shown.extend(main.into_iter().chain(others).chain(rare));
                    let key = |action: &A| format!("{action:?}");
                    shown.sort_by_key(key);
                    expected.sort_by_key(key);
                    assert_eq!(shown, expected, "{node:?}");
                }
            }
        }
    }

    #[test]
    fn an_approval_shows_the_changes_then_its_answer() {
        let shown = arrange(n(Approval, Blocked, false), true);
        assert_eq!((shown.changes, shown.main), (true, Some(A::Approve)));
        assert_eq!(shown.others, [A::Fix]);
        assert_eq!(shown.rare, [A::Reject, A::Skip]);
        // Sans run, il n'y a pas de changements à montrer.
        assert!(!arrange(n(Approval, Blocked, false), false).changes);
        // Refusée : elle ne se valide plus, elle se corrige.
        let refused = arrange(n(Approval, Failed, false), true);
        assert_eq!(refused.main, Some(A::Fix));
        assert_eq!(refused.others, [A::Retry]);
        // En attente de son tour : rien à décider.
        assert_eq!(
            arrange(n(Approval, Pending, false), true),
            Arranged::default()
        );
    }

    #[test]
    fn the_main_action_follows_the_node() {
        let main = |kind, state| arrange(n(kind, state, true), false).main;
        assert_eq!(main(Agent, Blocked), Some(A::Instruct));
        assert_eq!(main(Agent, Failed), Some(A::Retry));
        assert_eq!(main(Check, Blocked), Some(A::Fix));
        assert_eq!(main(Human, Blocked), Some(A::Done));
        let climb = ActionNode {
            climb_pending: true,
            ..n(Agent, Blocked, false)
        };
        let climb = arrange(climb, false);
        assert_eq!(climb.main, Some(A::Retry));
        assert!(climb.others.contains(&A::CancelClimb));
    }

    #[test]
    fn an_action_is_refused_once_the_state_has_changed() {
        let blocked = n(Approval, Blocked, false);
        assert!(allowed(blocked, true, A::Approve) && allowed(blocked, true, A::Reject));
        for state in [Merged, Pending, Failed] {
            assert!(!allowed(n(Approval, state, false), true, A::Approve));
        }
        // Run clos entre-temps : plus de changements à montrer.
        assert!(!allowed(blocked, false, A::SeeChanges));
        // L'agent s'est arrêté pendant la question.
        assert!(allowed(n(Agent, Running, true), false, A::Stop));
        assert!(!allowed(n(Agent, Blocked, true), false, A::Stop));
        assert!(!allowed(n(Agent, Verifying, true), false, A::Stop));
    }

    #[test]
    fn talk_follows_the_state() {
        for (kind, state, mode) in [
            (Agent, Blocked, TalkMode::Instruct),
            (Review, Blocked, TalkMode::Fix),
            (Test, Failed, TalkMode::Fix),
            (Agent, Running, TalkMode::Busy),
            (Explore, Running, TalkMode::Busy),
            (Agent, Merged, TalkMode::Nothing),
            (Human, Blocked, TalkMode::Nothing),
        ] {
            assert_eq!(talk_mode(n(kind, state, false)), mode, "{kind:?} {state:?}");
        }
    }

    #[test]
    fn pause_point_while_the_node_is_not_done() {
        assert!(can_pause_after(GraphStatus::Running, Blocked));
        assert!(!can_pause_after(GraphStatus::Running, Merged));
        assert!(!can_pause_after(GraphStatus::Done, Pending));
    }
}

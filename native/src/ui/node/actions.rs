//! Actions possibles sur un nœud selon son type et son état, comme `src/lib/nodeActions.ts`.
//! Règles pures ; ce que fait chaque action est dans la vue.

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
pub struct ActionNode<'a> {
    pub kind: NodeKind,
    pub state: NodeState,
    /// Le nœud a une tâche (worktree et session).
    pub task: bool,
    /// Relais d'une montée (greffé après un nœud qui a buté).
    pub climb: bool,
    pub message: Option<&'a str>,
}

impl<'a> ActionNode<'a> {
    pub fn of(node: &'a GraphNode) -> Self {
        Self {
            kind: node.kind,
            state: node.state,
            task: node.task_id.is_some(),
            climb: node.climb.is_some(),
            message: node.message.as_deref(),
        }
    }

    /// Nœud qui attend une décision de l'utilisateur.
    pub fn waiting(&self) -> bool {
        matches!(self.state, NodeState::Blocked | NodeState::Failed)
    }

    /// Montée proposée, qui attend un accord (message posé par `scheduler/escalate.rs`).
    pub fn climb_pending(&self) -> bool {
        self.state == NodeState::Blocked
            && self.climb
            && self.message.is_some_and(|m| m.starts_with("Montée vers"))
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
    add(n.climb_pending(), A::CancelClimb);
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
    graph.is_editable() && !state.is_done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use NodeActionId as A;
    use NodeKind::{Agent, Approval, Check, Explore, Human, Review, Shell, Test};
    use NodeState::{Blocked, Failed, Merged, Pending, Ready, Running, Verifying};

    fn n(kind: NodeKind, state: NodeState, task: bool) -> ActionNode<'static> {
        ActionNode {
            kind,
            state,
            task,
            climb: false,
            message: None,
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
            climb: true,
            message: Some("Montée vers opus à valider"),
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

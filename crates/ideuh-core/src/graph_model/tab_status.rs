//! État affiché par l'icône d'un onglet de graphe : il ne dépend que du statut du graphe et de
//! l'état de ses nœuds.

use crate::orchestrator::{GraphStatus, NodeState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphTabState {
    /// Un nœud attend l'utilisateur (bloqué, ou en échec). La plus visible.
    Decision,
    /// Un agent ou une étape travaille, ou le graphe tourne.
    Running,
    Paused,
    Cancelled,
    /// Graphe terminé, prêt à fusionner.
    Done,
    /// Brouillon ou rien en cours (pas d'icône).
    None,
}

pub fn graph_tab_state(status: Option<GraphStatus>, nodes: &[NodeState]) -> GraphTabState {
    // Annulé : c'est terminé, rien ne reste à décider ni à suivre.
    if status == Some(GraphStatus::Cancelled) {
        GraphTabState::Cancelled
    } else if nodes
        .iter()
        .any(|s| matches!(s, NodeState::Blocked | NodeState::Failed))
    {
        GraphTabState::Decision
    } else if status == Some(GraphStatus::Paused) {
        GraphTabState::Paused
    } else if status == Some(GraphStatus::Running) || nodes.iter().any(|s| s.is_active()) {
        GraphTabState::Running
    } else if status == Some(GraphStatus::Done) {
        GraphTabState::Done
    } else {
        GraphTabState::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GraphStatus as G;
    use GraphTabState as T;
    use NodeState as N;

    #[test]
    fn draft_without_activity_has_no_icon() {
        assert_eq!(graph_tab_state(Some(G::Draft), &[N::Pending, N::Ready]), T::None);
        assert_eq!(graph_tab_state(None, &[]), T::None);
    }

    #[test]
    fn one_active_node_means_running() {
        let state = |nodes: &[N]| graph_tab_state(Some(G::Running), nodes);
        assert_eq!(state(&[N::Running, N::Pending]), T::Running);
        assert_eq!(state(&[N::Merged, N::Queued]), T::Running);
        assert_eq!(state(&[N::Verifying]), T::Running);
        // Graphe en cours sans nœud chargé (liste seulement) : déjà en cours.
        assert_eq!(state(&[]), T::Running);
    }

    #[test]
    fn a_blocked_or_failed_node_waits_for_a_decision() {
        assert_eq!(
            graph_tab_state(Some(G::Running), &[N::Running, N::Blocked]),
            T::Decision
        );
        assert_eq!(graph_tab_state(Some(G::Running), &[N::Failed, N::Running]), T::Decision);
        assert_eq!(graph_tab_state(Some(G::Paused), &[N::Blocked]), T::Decision);
        assert_eq!(graph_tab_state(Some(G::Done), &[N::Merged, N::Failed]), T::Decision);
        let climb = [N::Merged, N::Blocked, N::Pending];
        assert_eq!(graph_tab_state(Some(G::Running), &climb), T::Decision);
    }

    #[test]
    fn paused_cancelled_and_done() {
        let paused = [N::Merged, N::Pending, N::Ready];
        assert_eq!(graph_tab_state(Some(G::Paused), &paused), T::Paused);
        assert_eq!(
            graph_tab_state(Some(G::Cancelled), &[N::Blocked, N::Running]),
            T::Cancelled
        );
        assert_eq!(graph_tab_state(Some(G::Cancelled), &[N::Skipped]), T::Cancelled);
        assert_eq!(graph_tab_state(Some(G::Done), &[N::Merged, N::Skipped]), T::Done);
    }

    #[test]
    fn states_without_action_trigger_nothing() {
        let idle = [N::Pending, N::Ready, N::Merged, N::Skipped, N::Escalated];
        assert_eq!(graph_tab_state(Some(G::Draft), &idle), T::None);
    }
}

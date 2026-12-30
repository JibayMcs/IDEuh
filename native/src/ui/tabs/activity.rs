//! Ce que l'onglet d'un projet signale : une décision ou une réponse attendue, sinon du travail en
//! cours. Vaut aussi pour les projets ouverts qui ne sont pas à l'écran ; un onglet restauré que rien
//! n'a encore ouvert se lit par `ideuh_core::orchestrator::activity::awaits_decision`.

use gpui::App;
use ideuh_core::graph_model::tab_status::GraphTabState;

use crate::ui::workspace::WorkspaceView;

/// Le plus pressant de `states` ; un graphe terminé ou en pause n'occupe personne.
fn most_urgent(states: impl IntoIterator<Item = GraphTabState>) -> GraphTabState {
    let mut found = GraphTabState::None;
    for state in states {
        match state {
            GraphTabState::Decision => return state,
            GraphTabState::Running => found = state,
            _ => {}
        }
    }
    found
}

/// État du projet, d'après ses graphes, ses vérifications et ses conversations.
pub fn of(project: &WorkspaceView, cx: &App) -> GraphTabState {
    let lists = project.tasks().read(cx).lists();
    let checking = !lists.gates.is_empty() || !lists.reviewing.is_empty();
    let checking = checking.then_some(GraphTabState::Running);
    let graphs = lists.graphs.iter().map(|graph| lists.graph_state(graph));
    let sessions = project.conversations().read(cx).activity();
    most_urgent(graphs.chain(checking).chain([sessions]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_hides_the_work_in_progress() {
        use GraphTabState::{Cancelled, Decision, Done, None, Paused, Running};
        assert_eq!(most_urgent([Running, Decision, Running]), Decision);
        assert_eq!(most_urgent([Done, Running, Paused]), Running);
        assert_eq!(most_urgent([Done, Paused, Cancelled]), None);
        assert_eq!(most_urgent([]), None);
    }
}

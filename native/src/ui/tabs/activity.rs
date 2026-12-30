//! Ce que l'onglet d'un projet signale : une décision ou une réponse attendue, sinon du travail en
//! cours. Vaut aussi pour les projets qui ne sont pas à l'écran.

use gpui::App;
use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::orchestrator::store::graph_list;
use ideuh_core::tasks::task_list;

use crate::ui::tasks::state::Lists;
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

/// Un graphe de ce projet attend une décision. Pour un onglet restauré que rien n'a encore ouvert :
/// seule sa base est lue, et rien n'y tourne.
pub async fn awaits_decision(core: &Core, root: &str) -> Result<bool> {
    let lists = Lists {
        graphs: graph_list(core, root).await?,
        tasks: task_list(core, root).await?,
        ..Lists::default()
    };
    let mut graphs = lists.graphs.iter();
    Ok(graphs.any(|graph| lists.graph_state(graph) == GraphTabState::Decision))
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

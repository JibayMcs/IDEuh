//! Ce que le panneau montre, sans affichage : quels graphes, quelles tâches, leurs pastilles et
//! les actions permises.

use std::collections::{HashMap, HashSet};

use ideuh_core::graph_model::tab_status::{GraphTabState, graph_tab_state};
use ideuh_core::i18n::Lang;
use ideuh_core::integration::{ItemStatus, RunInfo, RunItem};
use ideuh_core::orchestrator::{GraphStatus, GraphSummary};
use ideuh_core::tasks::TaskInfo;

use crate::ui::graph::Tone;

#[derive(Default)]
pub struct Lists {
    pub graphs: Vec<GraphSummary>,
    pub tasks: Vec<TaskInfo>,
    pub runs: Vec<RunInfo>,
    /// Gate en cours de chaque tâche en vérification.
    pub gates: HashMap<String, String>,
    /// Tâches en cours de relecture.
    pub reviewing: HashSet<String>,
}

/// Pastille d'une tâche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Badge {
    /// Texte tel quel : la gate en cours.
    Gate(String),
    /// Clé de traduction.
    Key(&'static str),
    /// Points relevés par la relecture.
    Points(usize),
}

impl Lists {
    /// Graphes de la liste ; un graphe annulé n'y est plus, comme dans la version Tauri.
    pub fn shown_graphs(&self) -> impl Iterator<Item = &GraphSummary> {
        let hidden = |s: GraphStatus| matches!(s, GraphStatus::Cancelled | GraphStatus::Deleted);
        self.graphs.iter().filter(move |g| !hidden(g.status))
    }

    pub fn total_cost(&self) -> f64 {
        self.shown_graphs().map(|g| g.cost_usd).sum()
    }

    /// Tâches d'un graphe de la liste.
    pub fn tasks_of(&self, graph: i64) -> impl Iterator<Item = &TaskInfo> {
        let of = move |t: &&TaskInfo| t.graph.as_ref().is_some_and(|link| link.graph_id == graph);
        self.tasks.iter().filter(of)
    }

    /// Tâches créées à la main, et celles d'un graphe qui n'est plus dans la liste : leur travail
    /// existe toujours.
    pub fn own_tasks(&self) -> impl Iterator<Item = &TaskInfo> {
        let shown: HashSet<i64> = self.shown_graphs().map(|g| g.id).collect();
        let driven = move |t: &TaskInfo| {
            let link = t.graph.as_ref();
            link.is_some_and(|link| shown.contains(&link.graph_id))
        };
        self.tasks.iter().filter(move |t| !driven(t))
    }

    pub fn task(&self, id: &str) -> Option<&TaskInfo> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Icône d'un graphe : celle de son onglet, d'après ses tâches connues.
    pub fn graph_state(&self, graph: &GraphSummary) -> GraphTabState {
        let links = self.tasks_of(graph.id).filter_map(|t| t.graph.as_ref());
        let states: Vec<_> = links.map(|link| link.state).collect();
        graph_tab_state(Some(graph.status), &states)
    }

    /// Place d'une tâche dans la file d'intégration.
    pub fn item(&self, task: &str) -> Option<&RunItem> {
        let mut items = self.runs.iter().flat_map(|run| &run.items);
        items.find(|item| item.task_id == task)
    }

    /// L'agent d'un graphe travaille dans cette tâche : on n'y touche pas.
    pub fn is_busy(task: &TaskInfo) -> bool {
        let link = task.graph.as_ref();
        link.is_some_and(|link| link.state.is_active())
    }

    /// Du travail à intégrer, et pas déjà en file.
    pub fn can_enqueue(&self, task: &TaskInfo) -> bool {
        let queued =
            |item: &RunItem| item.status.is_pending() || item.status == ItemStatus::Integrated;
        task.exists
            && !Self::is_busy(task)
            && !task.merged
            && is_unmerged(task)
            && !self.item(&task.id).is_some_and(queued)
    }

    /// En file, et pas encore prise en charge.
    pub fn can_dequeue(&self, task: &TaskInfo) -> bool {
        let item = self.item(&task.id);
        !Self::is_busy(task)
            && item.is_some_and(|item| {
                !matches!(
                    item.status,
                    ItemStatus::Merging | ItemStatus::Verifying | ItemStatus::Integrated
                )
            })
    }

    /// Pastilles d'une tâche, la plus importante d'abord.
    pub fn badges(&self, task: &TaskInfo) -> Vec<(Badge, Tone)> {
        let mut out = Vec::new();
        if !task.exists {
            out.push((Badge::Key("tasks.card.gone"), Tone::Idle));
        }
        if task.needs_human {
            out.push((Badge::Key("tasks.verify.human"), Tone::Wait));
        }
        if let Some(gate) = self.gates.get(&task.id) {
            out.push((Badge::Gate(gate.clone()), Tone::Run));
        } else if let Some(done) = task.verification.as_ref().filter(|v| v.current) {
            out.push(if done.passed {
                (Badge::Key("tasks.verify.ok"), Tone::Ok)
            } else {
                (Badge::Gate(done.failed.join(", ")), Tone::Error)
            });
        }
        if self.reviewing.contains(&task.id) {
            out.push((Badge::Key("tasks.review.running"), Tone::Run));
        } else if let Some(review) = task.review.as_ref().filter(|r| r.current) {
            out.push(if review.approved {
                (Badge::Key("tasks.review.ok"), Tone::Ok)
            } else {
                (Badge::Points(review.blockers + review.majors), Tone::Wait)
            });
        }
        if let Some(item) = self.item(&task.id) {
            out.push((
                Badge::Key(status_label(item.status)),
                item_tone(item.status),
            ));
        } else if task.merged && task.ahead > 0 {
            out.push((Badge::Key("tasks.card.merged"), Tone::Ok));
        }
        out
    }
}

/// Du travail serait perdu en supprimant la tâche.
pub fn is_unmerged(task: &TaskInfo) -> bool {
    task.uncommitted > 0 || (task.ahead > 0 && !task.merged)
}

/// Tâches intégrées, en file et à reprendre d'un run.
pub fn counts(run: &RunInfo) -> [usize; 3] {
    let mut out = [0; 3];
    for item in &run.items {
        let slot = match item.status {
            ItemStatus::Integrated => 0,
            status if status.is_pending() => 1,
            _ => 2,
        };
        out[slot] += 1;
    }
    out
}

pub fn status_key(status: ItemStatus) -> &'static str {
    let label = status_label(status);
    label.rsplit('.').next().unwrap_or(label)
}

fn status_label(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Queued => "tasks.run.status.queued",
        ItemStatus::Merging => "tasks.run.status.merging",
        ItemStatus::Verifying => "tasks.run.status.verifying",
        ItemStatus::Integrated => "tasks.run.status.integrated",
        ItemStatus::Conflict => "tasks.run.status.conflict",
        ItemStatus::Failed => "tasks.run.status.failed",
        ItemStatus::Blocked => "tasks.run.status.blocked",
    }
}

pub fn item_tone(status: ItemStatus) -> Tone {
    match status {
        ItemStatus::Integrated => Tone::Ok,
        ItemStatus::Merging | ItemStatus::Verifying => Tone::Run,
        ItemStatus::Queued => Tone::Idle,
        ItemStatus::Conflict | ItemStatus::Failed => Tone::Error,
        ItemStatus::Blocked => Tone::Wait,
    }
}

/// Coût en dollars, dans la langue de l'interface : « 0,42 $ », « $0.42 ».
pub fn cost(usd: f64, lang: Lang) -> String {
    let amount = format!("{usd:.2}");
    match lang {
        Lang::Fr => format!("{} $", amount.replace('.', ",")),
        Lang::En => format!("${amount}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ideuh_core::assistants::AssistantId;
    use ideuh_core::orchestrator::NodeState;
    use ideuh_core::tasks::{Autonomy, GraphLink, VerifySummary};

    fn task(id: &str, graph: Option<(i64, NodeState)>) -> TaskInfo {
        TaskInfo {
            id: id.into(),
            repo: String::new(),
            slug: id.into(),
            title: id.into(),
            prompt: String::new(),
            branch: format!("agent/{id}"),
            cwd: String::new(),
            worktree: String::new(),
            base_branch: None,
            base_sha: String::new(),
            model: None,
            autonomy: Autonomy::Auto,
            session_id: String::new(),
            created_at: 0,
            exists: true,
            uncommitted: 0,
            ahead: 1,
            merged: false,
            started: true,
            attempts: 0,
            needs_human: false,
            verification: None,
            review: None,
            graph: graph.map(|(graph_id, state)| GraphLink {
                graph_id,
                node_id: "a".into(),
                state,
            }),
            executor: AssistantId::CLAUDE,
        }
    }

    fn graph(id: i64, status: GraphStatus, cost_usd: f64) -> GraphSummary {
        GraphSummary {
            id,
            title: format!("Graphe {id}"),
            status,
            created_at: 0,
            nodes: 3,
            merged: 1,
            cost_usd,
        }
    }

    fn run(items: &[(&str, ItemStatus)]) -> RunInfo {
        let item = |(id, status): &(&str, ItemStatus)| RunItem {
            task_id: (*id).into(),
            title: (*id).into(),
            status: *status,
            message: None,
            results: None,
            sha: None,
        };
        RunInfo {
            repo: String::new(),
            number: 1,
            branch: "integration/run-1".into(),
            target: "main".into(),
            worktree: String::new(),
            cwd: String::new(),
            base_sha: String::new(),
            created_at: 0,
            items: items.iter().map(item).collect(),
            processing: false,
        }
    }

    #[test]
    fn cancelled_graphs_leave_the_list_but_not_their_tasks() {
        let lists = Lists {
            graphs: vec![
                graph(1, GraphStatus::Running, 1.5),
                graph(2, GraphStatus::Cancelled, 4.),
            ],
            tasks: vec![
                task("seule", None),
                task("pilotee", Some((1, NodeState::Running))),
                task("orpheline", Some((2, NodeState::Failed))),
            ],
            ..Default::default()
        };
        let shown: Vec<i64> = lists.shown_graphs().map(|g| g.id).collect();
        assert_eq!(shown, [1]);
        assert!((lists.total_cost() - 1.5).abs() < 1e-9);
        let own: Vec<&str> = lists.own_tasks().map(|t| t.id.as_str()).collect();
        assert_eq!(own, ["seule", "orpheline"]);
        assert_eq!(lists.tasks_of(1).count(), 1);
        assert_eq!(lists.graph_state(&lists.graphs[0]), GraphTabState::Running);
    }

    #[test]
    fn a_waiting_node_shows_on_its_graph() {
        let lists = Lists {
            graphs: vec![graph(1, GraphStatus::Running, 0.)],
            tasks: vec![task("a", Some((1, NodeState::Blocked)))],
            ..Default::default()
        };
        assert_eq!(lists.graph_state(&lists.graphs[0]), GraphTabState::Decision);
    }

    #[test]
    fn the_queue_takes_work_once() {
        let mut lists = Lists {
            runs: vec![run(&[
                ("en-file", ItemStatus::Queued),
                ("faite", ItemStatus::Integrated),
                ("conflit", ItemStatus::Conflict),
            ])],
            ..Default::default()
        };
        assert_eq!(counts(&lists.runs[0]), [1, 1, 1]);
        assert!(lists.can_enqueue(&task("libre", None)));
        assert!(!lists.can_enqueue(&task("en-file", None)));
        assert!(lists.can_dequeue(&task("en-file", None)));
        assert!(!lists.can_enqueue(&task("faite", None)));
        assert!(!lists.can_dequeue(&task("faite", None)));
        assert!(lists.can_enqueue(&task("conflit", None)), "à reprendre");
        let busy = task("active", Some((1, NodeState::Running)));
        assert!(!lists.can_enqueue(&busy));
        let mut empty = task("vide", None);
        empty.ahead = 0;
        assert!(!lists.can_enqueue(&empty) && !is_unmerged(&empty));
        lists.runs.clear();
        assert!(!lists.can_dequeue(&task("en-file", None)));
    }

    #[test]
    fn badges_tell_what_the_task_is_doing() {
        let mut lists = Lists::default();
        let mut task = task("a", None);
        assert!(lists.badges(&task).is_empty());
        task.verification = Some(VerifySummary {
            at: 0,
            passed: false,
            failed: vec!["clippy".into()],
            current: true,
        });
        task.needs_human = true;
        assert_eq!(
            lists.badges(&task),
            [
                (Badge::Key("tasks.verify.human"), Tone::Wait),
                (Badge::Gate("clippy".into()), Tone::Error),
            ]
        );
        // La vérification en cours remplace le dernier résultat.
        lists.gates.insert("a".into(), "vitest".into());
        lists.runs = vec![run(&[("a", ItemStatus::Verifying)])];
        task.needs_human = false;
        assert_eq!(
            lists.badges(&task),
            [
                (Badge::Gate("vitest".into()), Tone::Run),
                (Badge::Key("tasks.run.status.verifying"), Tone::Run),
            ]
        );
        assert_eq!(status_key(ItemStatus::Conflict), "conflict");
    }

    #[test]
    fn costs_follow_the_language() {
        assert_eq!(cost(0.424, Lang::Fr), "0,42 $");
        assert_eq!(cost(1.5, Lang::En), "$1.50");
    }
}

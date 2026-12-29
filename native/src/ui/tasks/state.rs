//! Ce que le panneau montre, sans affichage : quels graphes, quelles tâches, leurs pastilles et
//! les actions permises.

use std::collections::{HashMap, HashSet};

use ideuh_core::graph_model::tab_status::{GraphTabState, graph_tab_state};
use ideuh_core::i18n::Lang;
use ideuh_core::integration::{ItemStatus, RunInfo, RunItem};
use ideuh_core::orchestrator::{GraphStatus, GraphSummary};
use ideuh_core::tasks::TaskInfo;

use crate::ui::state_style::{self, StateStyle, TaskMark, Tone};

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
    /// Vérification : la gate en cours, ou celles en échec, par leur nom.
    Gate(TaskMark, String),
    /// État de la tâche.
    Mark(TaskMark),
    /// Points relevés par la relecture.
    Points(usize),
    /// Place dans la file d'intégration.
    Item(ItemStatus),
}

/// Détail d'une tâche, déplié sous sa ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Detail {
    Files,
    Checks,
    Review,
}

impl Badge {
    /// Son mot, son icône et sa couleur.
    pub fn style(&self) -> StateStyle {
        match self {
            Self::Gate(mark, _) | Self::Mark(mark) => state_style::task(*mark),
            Self::Points(_) => state_style::task(TaskMark::ToFix),
            Self::Item(status) => state_style::item(*status),
        }
    }

    /// Détail que la pastille ouvre.
    pub fn detail(&self) -> Option<Detail> {
        match self {
            Self::Gate(..) => Some(Detail::Checks),
            Self::Points(_) => Some(Detail::Review),
            Self::Mark(mark) => match mark {
                TaskMark::NeedsHuman
                | TaskMark::VerifyWaiting
                | TaskMark::Verifying
                | TaskMark::Verified
                | TaskMark::VerifyFailed => Some(Detail::Checks),
                TaskMark::Reviewing | TaskMark::Reviewed | TaskMark::ToFix => Some(Detail::Review),
                TaskMark::Gone | TaskMark::Merged => None,
            },
            Self::Item(_) => None,
        }
    }
}

/// Une pastille et son âge : un résultat antérieur au dernier changement de la tâche est grisé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub badge: Badge,
    pub outdated: bool,
}

impl Shown {
    pub fn style(&self) -> StateStyle {
        let style = self.badge.style();
        if self.outdated { style.faded() } else { style }
    }
}

/// Ce qu'on peut demander à une tâche.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Verify,
    /// Transmettre à l'agent le rapport de la vérification en échec.
    Repair,
    /// Tentatives épuisées : en accorder de nouvelles.
    Retry,
    Review,
    /// Transmettre la relecture à l'agent.
    SendReview,
    Enqueue,
    Dequeue,
    /// Conflit ou échec dans la file : l'agent intègre le run dans sa branche.
    AskIntegration,
    /// Fusionner sans passer par la file.
    Merge,
}

impl Action {
    pub const ALL: [Self; 9] = [
        Self::Verify,
        Self::Repair,
        Self::Retry,
        Self::Review,
        Self::SendReview,
        Self::Enqueue,
        Self::Dequeue,
        Self::AskIntegration,
        Self::Merge,
    ];

    /// Clé du nom de l'action.
    pub fn label(self) -> &'static str {
        match self {
            Self::Verify => "tasks.actions.verify",
            Self::Repair => "tasks.actions.requestRepair",
            Self::Retry => "tasks.actions.retry",
            Self::Review => "tasks.actions.review",
            Self::SendReview => "tasks.actions.sendReview",
            Self::Enqueue => "tasks.actions.enqueue",
            Self::Dequeue => "tasks.actions.dequeue",
            Self::AskIntegration => "tasks.actions.askIntegrate",
            Self::Merge => "tasks.actions.mergeDirect",
        }
    }
}

/// Annonce du cœur au lieu d'une gate : la vérification attend une ressource ou son tour.
fn is_wait(gate: &str) -> bool {
    gate.starts_with("en attente") || gate.starts_with("en file")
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
            && task.unmerged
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

    pub fn allows(&self, task: &TaskInfo, action: Action) -> bool {
        let free = task.exists && !Self::is_busy(task);
        let item = self.item(&task.id).map(|item| item.status);
        let verifying = self.gates.contains_key(&task.id);
        let reviewing = self.reviewing.contains(&task.id);
        match action {
            Action::Verify => free && !verifying,
            Action::Repair => {
                let failed = task.verification.as_ref().is_some_and(|v| !v.passed);
                free && !verifying && failed
            }
            Action::Retry => free && !verifying && task.needs_human,
            Action::Review => free && !reviewing,
            Action::SendReview => {
                let points = task.review.as_ref().is_some_and(|r| !r.approved);
                free && !reviewing && points
            }
            Action::Enqueue => self.can_enqueue(task),
            Action::Dequeue => self.can_dequeue(task),
            Action::AskIntegration => {
                free && matches!(item, Some(ItemStatus::Conflict | ItemStatus::Failed))
            }
            Action::Merge => {
                // La file fusionne ou vérifie justement cette tâche.
                let taken = matches!(item, Some(ItemStatus::Merging | ItemStatus::Verifying));
                free && !taken && !task.merged && task.unmerged
            }
        }
    }

    /// Pourquoi la tâche n'avance pas : ce que sa vérification attend, ou ce qui l'arrête dans la
    /// file d'intégration.
    pub fn reason(&self, task: &TaskInfo) -> Option<(&str, Tone)> {
        if let Some(gate) = self.gates.get(&task.id).filter(|gate| is_wait(gate)) {
            return Some((gate, Tone::Idle));
        }
        let item = self.item(&task.id)?;
        let message = item.message.as_deref().filter(|text| !text.is_empty())?;
        (item.status != ItemStatus::Integrated)
            .then(|| (message, state_style::item(item.status).tone))
    }

    /// Pastilles d'une tâche, la plus importante d'abord.
    pub fn badges(&self, task: &TaskInfo) -> Vec<Shown> {
        let mut out = Vec::new();
        let mut add = |badge, current: bool| {
            out.push(Shown {
                badge,
                outdated: !current,
            });
        };
        if !task.exists {
            add(Badge::Mark(TaskMark::Gone), true);
        }
        if task.needs_human {
            add(Badge::Mark(TaskMark::NeedsHuman), true);
        }
        if let Some(gate) = self.gates.get(&task.id) {
            // Ce qu'elle attend est dit en entier sous la tâche ([`Self::reason`]) ; « … » : annoncée,
            // pas encore commencée.
            let badge = if is_wait(gate) || gate == "…" {
                Badge::Mark(TaskMark::VerifyWaiting)
            } else {
                Badge::Gate(TaskMark::Verifying, gate.clone())
            };
            add(badge, true);
        } else if let Some(done) = &task.verification {
            let badge = if done.passed {
                Badge::Mark(TaskMark::Verified)
            } else {
                Badge::Gate(TaskMark::VerifyFailed, done.failed.join(", "))
            };
            add(badge, done.current);
        }
        if self.reviewing.contains(&task.id) {
            add(Badge::Mark(TaskMark::Reviewing), true);
        } else if let Some(review) = &task.review {
            let badge = if review.approved {
                Badge::Mark(TaskMark::Reviewed)
            } else {
                Badge::Points(review.blockers + review.majors)
            };
            add(badge, review.current);
        }
        if let Some(item) = self.item(&task.id) {
            add(Badge::Item(item.status), true);
        } else if task.merged && task.ahead > 0 {
            add(Badge::Mark(TaskMark::Merged), true);
        }
        out
    }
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
    use ideuh_core::reviewer::ReviewSummary;
    use ideuh_core::tasks::{Autonomy, GraphLink, VerifySummary};

    fn fresh(badge: Badge) -> Shown {
        Shown {
            badge,
            outdated: false,
        }
    }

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
            unmerged: true,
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
        (empty.ahead, empty.unmerged) = (0, false);
        assert!(!lists.can_enqueue(&empty));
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
                fresh(Badge::Mark(TaskMark::NeedsHuman)),
                fresh(Badge::Gate(TaskMark::VerifyFailed, "clippy".into())),
            ]
        );
        // La vérification en cours remplace le dernier résultat.
        lists.gates.insert("a".into(), "vitest".into());
        lists.runs = vec![run(&[("a", ItemStatus::Verifying)])];
        task.needs_human = false;
        assert_eq!(
            lists.badges(&task),
            [
                fresh(Badge::Gate(TaskMark::Verifying, "vitest".into())),
                fresh(Badge::Item(ItemStatus::Verifying)),
            ]
        );
    }

    #[test]
    fn old_results_are_dimmed_and_open_their_details() {
        let mut task = task("a", None);
        task.verification = Some(VerifySummary {
            at: 0,
            passed: true,
            failed: vec![],
            current: false,
        });
        task.review = Some(ReviewSummary {
            at: 0,
            approved: false,
            blockers: 1,
            majors: 2,
            minors: 4,
            externals: 0,
            current: true,
        });
        let badges = Lists::default().badges(&task);
        assert_eq!(
            badges,
            [
                Shown {
                    badge: Badge::Mark(TaskMark::Verified),
                    outdated: true,
                },
                fresh(Badge::Points(3)),
            ]
        );
        let tones: Vec<_> = badges.iter().map(|shown| shown.style().tone).collect();
        assert_eq!(tones, [Tone::Idle, Tone::Wait]);
        let details: Vec<_> = badges.iter().map(|shown| shown.badge.detail()).collect();
        assert_eq!(details, [Some(Detail::Checks), Some(Detail::Review)]);
        assert_eq!(Badge::Mark(TaskMark::Merged).detail(), None);
    }

    #[test]
    fn actions_depend_on_where_the_task_stands() {
        let mut lists = Lists::default();
        let allowed = |lists: &Lists, task: &TaskInfo| {
            let all = Action::ALL.into_iter();
            all.filter(|a| lists.allows(task, *a)).collect::<Vec<_>>()
        };
        let mut task = task("a", None);
        let base = [
            Action::Verify,
            Action::Review,
            Action::Enqueue,
            Action::Merge,
        ];
        assert_eq!(allowed(&lists, &task), base);

        // Vérification en échec, tentatives épuisées, relecture avec des points, conflit.
        task.verification = Some(VerifySummary {
            at: 0,
            passed: false,
            failed: vec!["clippy".into()],
            current: true,
        });
        task.needs_human = true;
        task.review = Some(ReviewSummary {
            at: 0,
            approved: false,
            blockers: 1,
            majors: 0,
            minors: 0,
            externals: 0,
            current: true,
        });
        lists.runs = vec![run(&[("a", ItemStatus::Conflict)])];
        assert_eq!(allowed(&lists, &task), Action::ALL);

        // Vérification en cours : ni nouvelle vérification, ni correction.
        lists.gates.insert("a".into(), "clippy".into());
        for action in [Action::Verify, Action::Repair, Action::Retry] {
            assert!(!lists.allows(&task, action), "{action:?}");
        }
        lists.gates.clear();

        // La file s'en occupe : pas de fusion à côté.
        lists.runs = vec![run(&[("a", ItemStatus::Merging)])];
        assert!(!lists.allows(&task, Action::Merge));
        assert!(!lists.allows(&task, Action::AskIntegration));

        // L'agent d'un graphe y travaille, ou le worktree n'existe plus : on n'y touche pas.
        lists.runs.clear();
        task.exists = false;
        assert_eq!(allowed(&lists, &task), []);
        task.exists = true;
        task.graph = Some(GraphLink {
            graph_id: 1,
            node_id: "n".into(),
            state: NodeState::Running,
        });
        assert_eq!(allowed(&lists, &task), []);
    }

    #[test]
    fn a_waiting_task_says_why() {
        use ideuh_core::gates::waiting_message;
        use ideuh_core::resources::Wait;

        let mut lists = Lists::default();
        let task = task("a", None);
        assert_eq!(lists.reason(&task), None);
        let waits = [
            Wait::Resources(vec!["gpu".into()]).message(),
            Wait::Machine.message(),
            Wait::Barrier.message(),
            waiting_message("nœud n2"),
            waiting_message(""),
        ];
        for wait in waits {
            lists.gates.insert("a".into(), wait.clone());
            assert_eq!(lists.reason(&task), Some((wait.as_str(), Tone::Idle)));
            let badge = Badge::Mark(TaskMark::VerifyWaiting);
            assert_eq!(lists.badges(&task), [fresh(badge)]);
        }
        // Une gate qui tourne n'est pas une attente.
        lists.gates.insert("a".into(), "tests".into());
        assert_eq!(lists.reason(&task), None);

        lists.gates.clear();
        lists.runs = vec![run(&[("a", ItemStatus::Conflict)])];
        assert_eq!(lists.reason(&task), None);
        lists.runs[0].items[0].message = Some("conflit dans a.rs".into());
        assert_eq!(
            lists.reason(&task),
            Some(("conflit dans a.rs", Tone::Error))
        );
        lists.runs[0].items[0].status = ItemStatus::Integrated;
        assert_eq!(lists.reason(&task), None);
    }

    #[test]
    fn costs_follow_the_language() {
        assert_eq!(cost(0.424, Lang::Fr), "0,42 $");
        assert_eq!(cost(1.5, Lang::En), "$1.50");
    }
}

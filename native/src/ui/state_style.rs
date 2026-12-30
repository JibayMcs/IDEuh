//! Présentation des états : pour chacun un mot, une icône et un ton, les mêmes dans toutes les vues.
//! La couleur n'est jamais seule à dire un état.
//!
//! Les tons : neutre pour l'attente, bleu pour l'activité, violet pour les contrôles, ambre pour ce
//! qui attend l'utilisateur, rouge pour l'échec, vert pour ce qui est intégré ou réussi.

use gpui::{App, Div, Hsla, ParentElement, SharedString, Styled, div};
use gpui_component::{Icon, Sizable, Size};
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::integration::{ItemStatus, RunStatus};
use ideuh_core::orchestrator::{GraphStatus, NodeKind, NodeState};

use crate::theme::{self, Roles, color};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::motion;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Attend son tour, ou ne compte plus.
    Idle,
    /// Travaille.
    Run,
    /// Est contrôlé : vérification, relecture.
    Check,
    /// Attend l'utilisateur.
    Wait,
    Ok,
    Error,
}

impl Tone {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Run,
        Self::Check,
        Self::Wait,
        Self::Ok,
        Self::Error,
    ];

    pub fn of(self, roles: &Roles) -> &'static str {
        match self {
            Self::Idle => roles.text_dim,
            Self::Run => roles.active,
            Self::Check => roles.check,
            Self::Wait => roles.attention,
            Self::Ok => roles.success,
            Self::Error => roles.failure,
        }
    }

    pub fn color(self, cx: &App) -> Hsla {
        color(self.of(theme::roles(cx)))
    }
}

/// Un état tel qu'il est montré.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StateStyle {
    /// Clé de traduction du mot.
    pub key: &'static str,
    pub icon: IconName,
    pub tone: Tone,
}

impl StateStyle {
    const fn new(key: &'static str, icon: IconName, tone: Tone) -> Self {
        Self { key, icon, tone }
    }

    /// Le mot, avec sa capitale : un état se lit seul, sous la même forme partout.
    pub fn label(&self) -> SharedString {
        capitalized(&t(self.key))
    }

    pub fn color(&self, cx: &App) -> Hsla {
        self.tone.color(cx)
    }

    /// L'icône, dans la couleur de l'état.
    pub fn icon(&self, cx: &App) -> Icon {
        Icon::new(self.icon).text_color(self.color(cx))
    }

    /// L'icône d'un état affiché : elle bouge tant que le travail est en cours.
    pub fn mark(&self, size: impl Into<Size>, cx: &App) -> Div {
        let (icon, color) = (self.icon(cx).with_size(size), self.color(cx));
        match self.tone {
            _ if self.icon == IconName::LoaderCircle => motion::turning(icon),
            Tone::Run | Tone::Check => motion::breathing(icon, color),
            _ => div().flex_none().child(icon),
        }
    }

    /// Le même état, périmé : le mot et l'icône restent, la couleur s'efface.
    pub fn faded(self) -> Self {
        Self {
            tone: Tone::Idle,
            ..self
        }
    }
}

/// La première lettre en capitale : ces mots sont aussi employés au milieu d'une phrase.
pub fn capitalized(text: &str) -> SharedString {
    let mut letters = text.chars();
    let first = letters.next().map(char::to_uppercase);
    first
        .into_iter()
        .flatten()
        .chain(letters)
        .collect::<String>()
        .into()
}

/// État d'un nœud.
pub fn node(state: NodeState) -> StateStyle {
    let (key, icon, tone) = match state {
        NodeState::Pending => ("orchestrator.state.pending", IconName::Clock, Tone::Idle),
        NodeState::Ready => ("orchestrator.state.ready", IconName::CircleDot, Tone::Idle),
        NodeState::Running => (
            "orchestrator.state.running",
            IconName::LoaderCircle,
            Tone::Run,
        ),
        NodeState::Verifying => (
            "orchestrator.state.verifying",
            IconName::ListChecks,
            Tone::Check,
        ),
        NodeState::Repairing => ("orchestrator.state.repairing", IconName::Wrench, Tone::Run),
        NodeState::Reviewing => (
            "orchestrator.state.reviewing",
            IconName::ScanEye,
            Tone::Check,
        ),
        // Son travail est fini : il attend son tour.
        NodeState::Queued => (
            "orchestrator.state.queued",
            IconName::ListOrdered,
            Tone::Idle,
        ),
        NodeState::Integrating => (
            "orchestrator.state.integrating",
            IconName::GitMerge,
            Tone::Run,
        ),
        NodeState::Merged => ("orchestrator.state.merged", IconName::CircleCheck, Tone::Ok),
        NodeState::Failed => ("orchestrator.state.failed", IconName::CircleX, Tone::Error),
        NodeState::Blocked => (
            "orchestrator.state.blocked",
            IconName::CircleAlert,
            Tone::Wait,
        ),
        NodeState::Skipped => (
            "orchestrator.state.skipped",
            IconName::SquareSlash,
            Tone::Idle,
        ),
        NodeState::Escalated => (
            "orchestrator.state.escalated",
            IconName::ArrowUpFromDot,
            Tone::Idle,
        ),
    };
    StateStyle::new(key, icon, tone)
}

/// État d'un nœud pour son type : une validation qui attend son accord dit « À valider », les autres
/// décisions « À vous ». Le mot change, pas l'icône ni le ton.
pub fn node_of(kind: NodeKind, state: NodeState) -> StateStyle {
    let style = node(state);
    if kind == NodeKind::Approval && state == NodeState::Blocked {
        StateStyle::new("orchestrator.state.toValidate", style.icon, style.tone)
    } else {
        style
    }
}

/// Statut d'un graphe.
pub fn graph(status: GraphStatus) -> StateStyle {
    let (key, icon, tone) = match status {
        GraphStatus::Draft => ("orchestrator.status.draft", IconName::Pencil, Tone::Idle),
        GraphStatus::Running => (
            "orchestrator.status.running",
            IconName::LoaderCircle,
            Tone::Run,
        ),
        GraphStatus::Paused => ("orchestrator.status.paused", IconName::Pause, Tone::Wait),
        GraphStatus::Done => ("orchestrator.status.done", IconName::CircleCheck, Tone::Ok),
        // Un graphe supprimé n'est plus montré.
        GraphStatus::Cancelled | GraphStatus::Deleted => {
            ("orchestrator.status.cancelled", IconName::Ban, Tone::Idle)
        }
    };
    StateStyle::new(key, icon, tone)
}

/// Ce que l'onglet, la ligne et l'en-tête d'un graphe signalent ; `None` : rien (brouillon).
pub fn graph_tab(state: GraphTabState) -> Option<StateStyle> {
    let (key, icon, tone) = match state {
        GraphTabState::Decision => (
            "orchestrator.tabState.decision",
            IconName::CircleAlert,
            Tone::Wait,
        ),
        GraphTabState::Running => (
            "orchestrator.tabState.running",
            IconName::LoaderCircle,
            Tone::Run,
        ),
        GraphTabState::Paused => ("orchestrator.tabState.paused", IconName::Pause, Tone::Wait),
        GraphTabState::Cancelled => ("orchestrator.tabState.cancelled", IconName::Ban, Tone::Idle),
        GraphTabState::Done => (
            "orchestrator.tabState.done",
            IconName::CircleCheck,
            Tone::Ok,
        ),
        GraphTabState::None => return None,
    };
    Some(StateStyle::new(key, icon, tone))
}

/// Tâche dans la file d'intégration d'un run.
pub fn item(status: ItemStatus) -> StateStyle {
    let (key, icon, tone) = match status {
        ItemStatus::Queued => ("tasks.run.status.queued", IconName::ListOrdered, Tone::Idle),
        ItemStatus::Merging => ("tasks.run.status.merging", IconName::GitMerge, Tone::Run),
        ItemStatus::Verifying => (
            "tasks.run.status.verifying",
            IconName::ListChecks,
            Tone::Check,
        ),
        ItemStatus::Integrated => (
            "tasks.run.status.integrated",
            IconName::CircleCheck,
            Tone::Ok,
        ),
        ItemStatus::Conflict => (
            "tasks.run.status.conflict",
            IconName::TriangleAlert,
            Tone::Error,
        ),
        ItemStatus::Failed => ("tasks.run.status.failed", IconName::CircleX, Tone::Error),
        ItemStatus::Blocked => (
            "tasks.run.status.blocked",
            IconName::CircleAlert,
            Tone::Wait,
        ),
    };
    StateStyle::new(key, icon, tone)
}

/// Devenir d'un run.
pub fn run(status: RunStatus) -> StateStyle {
    let (key, icon, tone) = match status {
        RunStatus::Open => ("native.state.runOpen", IconName::GitBranch, Tone::Idle),
        RunStatus::Merged => ("native.state.runMerged", IconName::GitMerge, Tone::Ok),
        RunStatus::Abandoned => ("native.state.runAbandoned", IconName::Ban, Tone::Idle),
    };
    StateStyle::new(key, icon, tone)
}

/// Ce que l'on sait d'une tâche, hors de sa place dans la file d'intégration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMark {
    /// Son worktree n'existe plus.
    Gone,
    /// Réparations épuisées.
    NeedsHuman,
    /// Sa vérification attend une ressource ou son tour.
    VerifyWaiting,
    Verifying,
    Verified,
    VerifyFailed,
    Reviewing,
    Reviewed,
    /// La relecture demande des corrections.
    ToFix,
    Merged,
}

pub fn task(mark: TaskMark) -> StateStyle {
    let (key, icon, tone) = match mark {
        TaskMark::Gone => ("tasks.card.gone", IconName::Unlink, Tone::Idle),
        TaskMark::NeedsHuman => ("tasks.verify.human", IconName::CircleAlert, Tone::Wait),
        TaskMark::VerifyWaiting => ("tasks.verify.waiting", IconName::Clock, Tone::Idle),
        TaskMark::Verifying => (
            "orchestrator.state.verifying",
            IconName::ListChecks,
            Tone::Check,
        ),
        TaskMark::Verified => ("tasks.verify.ok", IconName::ShieldCheck, Tone::Ok),
        TaskMark::VerifyFailed => ("orchestrator.state.failed", IconName::CircleX, Tone::Error),
        TaskMark::Reviewing => ("tasks.review.running", IconName::ScanEye, Tone::Check),
        TaskMark::Reviewed => ("tasks.review.ok", IconName::BadgeCheck, Tone::Ok),
        TaskMark::ToFix => ("native.state.toFix", IconName::Wrench, Tone::Wait),
        TaskMark::Merged => ("tasks.card.merged", IconName::GitMerge, Tone::Ok),
    };
    StateStyle::new(key, icon, tone)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::AssetSource;
    use ideuh_core::settings::Language;

    use super::*;
    use crate::ui::i18n::set_language;
    use crate::ui::icons::Assets;

    const NODES: [NodeState; 13] = [
        NodeState::Pending,
        NodeState::Ready,
        NodeState::Running,
        NodeState::Verifying,
        NodeState::Repairing,
        NodeState::Reviewing,
        NodeState::Queued,
        NodeState::Integrating,
        NodeState::Merged,
        NodeState::Failed,
        NodeState::Blocked,
        NodeState::Skipped,
        NodeState::Escalated,
    ];

    fn all() -> Vec<StateStyle> {
        use {GraphStatus as G, GraphTabState as T, ItemStatus as I, RunStatus as R};
        let mut all: Vec<StateStyle> = NODES.map(node).to_vec();
        // La validation qui attend son accord a son propre mot.
        all.push(node_of(NodeKind::Approval, NodeState::Blocked));
        all.extend([G::Draft, G::Running, G::Paused, G::Done, G::Cancelled].map(graph));
        let tabs = [T::Decision, T::Running, T::Paused, T::Cancelled, T::Done];
        all.extend(tabs.into_iter().filter_map(graph_tab));
        all.extend(
            [
                I::Queued,
                I::Merging,
                I::Verifying,
                I::Integrated,
                I::Conflict,
                I::Failed,
                I::Blocked,
            ]
            .map(item),
        );
        all.extend([R::Open, R::Merged, R::Abandoned].map(run));
        all.extend(
            [
                TaskMark::Gone,
                TaskMark::NeedsHuman,
                TaskMark::VerifyWaiting,
                TaskMark::Verifying,
                TaskMark::Verified,
                TaskMark::VerifyFailed,
                TaskMark::Reviewing,
                TaskMark::Reviewed,
                TaskMark::ToFix,
                TaskMark::Merged,
            ]
            .map(task),
        );
        all
    }

    #[test]
    fn every_state_has_a_word_in_both_languages_and_an_embedded_icon() {
        for language in [Language::Fr, Language::En] {
            set_language(language);
            for style in all() {
                let word = style.label();
                assert!(!word.is_empty() && word != style.key, "{}", style.key);
                assert!(!word.contains('{'), "{word}");
                assert!(!word.starts_with(char::is_lowercase), "{word}");
            }
        }
        for style in all() {
            let path = style.icon.path();
            assert!(Assets.load(&path).unwrap().is_some(), "{path}");
        }
    }

    /// Sans la couleur, deux états d'un nœud se distinguent encore.
    #[test]
    fn node_states_differ_by_word_and_icon() {
        set_language(Language::Fr);
        let words: HashSet<_> = NODES.iter().map(|s| node(*s).label()).collect();
        let icons: HashSet<_> = NODES.iter().map(|s| node(*s).icon.path()).collect();
        assert_eq!((words.len(), icons.len()), (NODES.len(), NODES.len()));
    }

    #[test]
    fn tones_follow_the_meaning_of_the_state() {
        use NodeState as N;
        for (tone, states) in [
            (
                Tone::Idle,
                &[N::Pending, N::Ready, N::Queued, N::Skipped, N::Escalated][..],
            ),
            (Tone::Run, &[N::Running, N::Repairing, N::Integrating]),
            (Tone::Check, &[N::Verifying, N::Reviewing]),
            (Tone::Wait, &[N::Blocked]),
            (Tone::Ok, &[N::Merged]),
            (Tone::Error, &[N::Failed]),
        ] {
            for state in states {
                assert_eq!(node(*state).tone, tone, "{state:?}");
            }
        }
        // Le même état, vu du nœud ou de la file d'intégration.
        for (state, status) in [
            (N::Queued, ItemStatus::Queued),
            (N::Integrating, ItemStatus::Merging),
            (N::Verifying, ItemStatus::Verifying),
            (N::Merged, ItemStatus::Integrated),
            (N::Failed, ItemStatus::Failed),
            (N::Blocked, ItemStatus::Blocked),
        ] {
            let (a, b) = (node(state), item(status));
            assert_eq!((a.icon, a.tone), (b.icon, b.tone), "{state:?}");
        }
        assert_eq!(graph_tab(GraphTabState::None), None);
        assert_eq!(graph(GraphStatus::Paused).tone, Tone::Wait);
    }

    #[test]
    fn tones_have_distinct_colors_in_both_themes() {
        for roles in [&theme::roles::DARK, &theme::roles::LIGHT] {
            let colors: HashSet<_> = Tone::ALL.iter().map(|tone| tone.of(roles)).collect();
            assert_eq!(colors.len(), Tone::ALL.len());
        }
    }

    #[test]
    fn an_outdated_state_keeps_its_word_and_icon() {
        let fresh = task(TaskMark::Verified);
        let old = fresh.faded();
        assert_eq!((old.key, old.icon), (fresh.key, fresh.icon));
        assert_eq!(old.tone, Tone::Idle);
    }

    #[test]
    fn a_waiting_validation_says_to_validate_and_other_decisions_your_call() {
        let key = |kind, state| node_of(kind, state).key;
        assert_eq!(
            key(NodeKind::Approval, NodeState::Blocked),
            "orchestrator.state.toValidate"
        );
        assert_eq!(
            key(NodeKind::Human, NodeState::Blocked),
            "orchestrator.state.blocked"
        );
        assert_eq!(
            key(NodeKind::Approval, NodeState::Merged),
            "orchestrator.state.merged"
        );
    }
}

//! Depuis quand un nœud est dans son état : à la seconde pour un travail en cours, à la minute pour
//! ce qui attend l'utilisateur.

use std::time::{SystemTime, UNIX_EPOCH};

use ideuh_core::orchestrator::{GraphNode, NodeState};

/// Secondes Unix, comme [`GraphNode::since`].
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}

/// « 2:05 », « 1:02:05 ».
pub(super) fn clock(secs: i64) -> String {
    let (hours, minutes, secs) = (secs / 3600, secs / 60 % 60, secs % 60);
    match hours {
        0 => format!("{minutes}:{secs:02}"),
        _ => format!("{hours}:{minutes:02}:{secs:02}"),
    }
}

/// « 3 min », « 1 h 05 min ».
fn minutes(secs: i64) -> String {
    match (secs / 3600, secs / 60 % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes:02} min"),
    }
}

/// `None` : ni au travail, ni en attente d'une décision, ou depuis moins d'une minute.
pub fn elapsed(node: &GraphNode, now: i64) -> Option<String> {
    // L'horloge a pu reculer.
    let secs = (now - node.since?).max(0);
    if node.state.is_active() {
        Some(clock(secs))
    } else if node.state == NodeState::Blocked && secs >= 60 {
        Some(minutes(secs))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_node_counts_seconds_and_a_blocked_one_minutes() {
        let base = tempfile::tempdir().unwrap();
        let mut node = super::super::state_tests::planned(base.path())
            .graph
            .nodes
            .remove(0);
        node.since = Some(1000);
        let mut shown = |state, now| {
            node.state = state;
            elapsed(&node, now)
        };
        assert_eq!(shown(NodeState::Running, 1007).as_deref(), Some("0:07"));
        assert_eq!(shown(NodeState::Verifying, 1125).as_deref(), Some("2:05"));
        assert_eq!(shown(NodeState::Queued, 4725).as_deref(), Some("1:02:05"));
        assert_eq!(shown(NodeState::Running, 900).as_deref(), Some("0:00"));
        assert_eq!(shown(NodeState::Blocked, 1059), None);
        assert_eq!(shown(NodeState::Blocked, 1200).as_deref(), Some("3 min"));
        let long = shown(NodeState::Blocked, 4900);
        assert_eq!(long.as_deref(), Some("1 h 05 min"));
        assert_eq!(shown(NodeState::Merged, 1200), None);
        node.since = None;
        node.state = NodeState::Running;
        assert_eq!(elapsed(&node, 1200), None);
    }
}

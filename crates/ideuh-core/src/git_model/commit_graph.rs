//! Graphe des branches de l'Historique : chaque commit reçoit une colonne (« voie »), et chaque
//! ligne sait quelles voies la traversent, lesquelles convergent vers son commit et vers quelles
//! voies partent ses parents.

use std::sync::Arc;

use crate::git::CommitInfo;

/// Commit attendu dans une voie ; `None` : voie libre.
pub type Lane = Option<Arc<str>>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GraphRow {
    /// Voie du commit.
    pub col: usize,
    /// Voies au-dessus de la ligne.
    pub top: Vec<Lane>,
    /// Voies en dessous, après ce commit.
    pub bottom: Vec<Lane>,
    /// Voies du dessus qui aboutissent à ce commit (ses enfants).
    pub incoming: Vec<usize>,
    /// Voie (en dessous) de chacun des parents, dans l'ordre.
    pub parents: Vec<usize>,
}

/// Une ligne par commit. Les commits arrivent dans l'ordre topologique (enfants avant parents),
/// celui de [`crate::git::log`].
pub fn commit_graph(commits: &[CommitInfo]) -> Vec<GraphRow> {
    rows(commits.iter().map(|c| (c.id.as_str(), c.parents.as_slice())))
}

/// Nombre de voies à prévoir (largeur du dessin).
pub fn graph_width(rows: &[GraphRow]) -> usize {
    rows.iter()
        .map(|r| r.top.len().max(r.bottom.len()).max(r.col + 1))
        .max()
        .unwrap_or(0)
}

fn rows<'a>(commits: impl Iterator<Item = (&'a str, &'a [String])>) -> Vec<GraphRow> {
    let mut lanes: Vec<Lane> = Vec::new();
    let mut rows = Vec::new();
    for (id, commit_parents) in commits {
        let incoming: Vec<usize> = (0..lanes.len()).filter(|&k| lanes[k].as_deref() == Some(id)).collect();
        let col = incoming.first().copied().unwrap_or_else(|| free_lane(&lanes));
        let mut next = lanes.clone();
        if next.len() <= col {
            next.resize(col + 1, None);
        }
        for &k in &incoming {
            next[k] = None;
        }
        let parents = commit_parents
            .iter()
            .enumerate()
            .map(|(i, parent)| {
                // Parent déjà attendu par une autre voie : on la rejoint, sauf pour le premier
                // parent attendu plus à droite, qui revient sur la voie du commit (le tronc reste
                // à gauche).
                match next.iter().position(|lane| lane.as_deref() == Some(parent.as_str())) {
                    Some(k) if i == 0 && k > col => {
                        next[col] = next[k].take();
                        col
                    }
                    Some(k) => k,
                    None => {
                        let k = if i == 0 { col } else { free_lane(&next) };
                        if k == next.len() {
                            next.push(None);
                        }
                        next[k] = Some(parent.as_str().into());
                        k
                    }
                }
            })
            .collect();
        while next.last().is_some_and(Option::is_none) {
            next.pop();
        }
        rows.push(GraphRow {
            col,
            top: std::mem::replace(&mut lanes, next.clone()),
            bottom: next,
            incoming,
            parents,
        });
    }
    rows
}

/// Première voie libre, ou une nouvelle à droite.
fn free_lane(lanes: &[Lane]) -> usize {
    lanes.iter().position(Option::is_none).unwrap_or(lanes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(commits: &[(&str, &[&str])]) -> Vec<GraphRow> {
        let commits: Vec<(&str, Vec<String>)> = commits
            .iter()
            .map(|(id, parents)| (*id, parents.iter().map(|p| p.to_string()).collect()))
            .collect();
        rows(commits.iter().map(|(id, parents)| (*id, parents.as_slice())))
    }

    fn cols(rows: &[GraphRow]) -> Vec<usize> {
        rows.iter().map(|r| r.col).collect()
    }

    #[test]
    fn a_linear_history_has_one_lane() {
        let rows = graph(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(cols(&rows), [0, 0, 0]);
        let parents: Vec<_> = rows.iter().map(|r| r.parents.clone()).collect();
        assert_eq!(parents, [vec![0], vec![0], vec![]]);
        assert_eq!(graph_width(&rows), 1);
        assert_eq!(graph_width(&[]), 0);
    }

    #[test]
    fn a_merged_branch_opens_then_closes_a_lane() {
        // m fusionne f (branche : f → base) dans main (m → x → base).
        let rows = graph(&[("m", &["x", "f"]), ("f", &["base"]), ("x", &["base"]), ("base", &[])]);
        assert_eq!((rows[0].col, &rows[0].parents), (0, &vec![0, 1]));
        assert_eq!(
            (rows[1].col, &rows[1].incoming, &rows[1].parents),
            (1, &vec![1], &vec![1])
        );
        // x : voie 0 ; son parent `base`, attendu en voie 1, revient en voie 0 (tronc à gauche).
        assert_eq!((rows[2].col, &rows[2].parents), (0, &vec![0]));
        assert_eq!(rows[2].bottom, [Some("base".into())]);
        assert_eq!((rows[3].col, &rows[3].incoming), (0, &vec![0]));
        assert_eq!(graph_width(&rows), 2);
    }

    #[test]
    fn two_unrelated_branch_heads() {
        let rows = graph(&[("a2", &["a1"]), ("b1", &["root"]), ("a1", &["root"]), ("root", &[])]);
        assert_eq!(cols(&rows), [0, 1, 0, 0]);
        assert_eq!(rows[3].incoming, [0]);
    }

    /// Fusion à trois parents, puis une voie libérée au milieu et reprise par une autre tête.
    #[test]
    fn a_freed_lane_is_reused() {
        let rows = graph(&[
            ("m", &["a", "b", "c"]),
            ("b", &[]),
            ("tête", &["c"]),
            ("a", &[]),
            ("c", &[]),
        ]);
        assert_eq!(rows[0].parents, [0, 1, 2]);
        assert_eq!(rows[1].bottom, [Some("a".into()), None, Some("c".into())]);
        assert_eq!((rows[2].col, &rows[2].parents), (1, &vec![1]));
        assert_eq!(rows[4].incoming, [1]);
        assert!(rows[4].bottom.is_empty());
    }
}

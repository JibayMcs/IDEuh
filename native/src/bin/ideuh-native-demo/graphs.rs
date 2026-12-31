//! Les graphes de démonstration : leur plan et l'état de leurs nœuds, sans rien écrire.

use ideuh_core::orchestrator::{Climb, GraphStatus, NodeKind, NodeState, PlannedTask, Risk};

/// Nœud et tâche dont la vérification a échoué.
pub const FAILED_NODE: &str = "filtres";
/// Nœud dont le travail est déjà dans le run.
pub const MERGED_NODE: &str = "route";
/// Validation du graphe large, tout à droite : hors champ à la taille de lecture.
pub const APPROVAL_NODE: &str = "validation";

pub const LONG_TITLE: &str = "Réécrire l'indexation incrémentale des documents archivés pour que la \
                              recherche instantanée retrouve aussi les pièces jointes renommées";

pub struct Node {
    pub task: PlannedTask,
    pub state: NodeState,
    pub message: Option<String>,
    pub output: Option<String>,
    pub attempts: u32,
}

pub struct Graph {
    pub title: String,
    pub objective: String,
    pub status: GraphStatus,
    pub nodes: Vec<Node>,
}

fn node(id: &str, kind: NodeKind, title: &str, depends: &[&str], state: NodeState) -> Node {
    let command = (kind == NodeKind::Shell).then(|| "cargo build --offline".to_string());
    Node {
        task: PlannedTask {
            id: id.into(),
            title: title.into(),
            goal: format!("{title}. Garder les conventions du projet et ajouter les tests utiles."),
            kind,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command,
            depends: depends.iter().map(ToString::to_string).collect(),
            paths: Vec::new(),
            locks: Vec::new(),
            acceptance: Vec::new(),
            checks: Vec::new(),
            read_only_paths: Vec::new(),
            power_off: Default::default(),
            risk: Risk::Low,
        },
        state,
        message: None,
        output: None,
        attempts: u32::from(!state.is_editable()),
    }
}

fn graph(title: &str, objective: &str, status: GraphStatus, nodes: Vec<Node>) -> Graph {
    Graph {
        title: title.into(),
        objective: objective.into(),
        status,
        nodes,
    }
}

/// Les quatre graphes du lot 0 de la refonte.
pub fn all() -> Vec<Graph> {
    vec![empty(), short(), wide(), huge()]
}

fn empty() -> Graph {
    graph("Démo : graphe vide", "", GraphStatus::Draft, Vec::new())
}

/// Le brouillon des captures 01, 02 et 13.
fn short() -> Graph {
    use NodeKind::{Agent, Review};
    let node =
        |id, kind, title, depends: &[&str]| node(id, kind, title, depends, NodeState::Pending);
    graph(
        "Démo : ajout d'une API",
        "Ajouter une API",
        GraphStatus::Draft,
        vec![
            node("m", Agent, "Modèle de données", &[]),
            node("r", Agent, "Routes HTTP", &["m"]),
            node("d", Agent, "Documentation", &["m"]),
            node("t", Agent, "Tests d'intégration", &["r"]),
            node("v", Review, "Relecture", &["t", "d"]),
        ],
    )
}

/// Douze colonnes : une vérification en échec près du début, une validation à l'autre bout.
fn wide() -> Graph {
    use NodeKind::{Agent, Approval, Check, Explore, Notify, Review, Test};
    use NodeState::{Blocked, Failed, Merged, Pending, Skipped};
    let mut nodes = vec![
        node(
            "exploration",
            Explore,
            "Repérer les points d'entrée",
            &[],
            Merged,
        ),
        node(
            MERGED_NODE,
            Agent,
            "Route de recherche",
            &["exploration"],
            Merged,
        ),
        node(
            FAILED_NODE,
            Agent,
            "Filtres par date",
            &["exploration"],
            Blocked,
        ),
        node("index", Agent, LONG_TITLE, &[MERGED_NODE], Merged),
        // Consigne d'un seul caractère.
        node("cache", Agent, "Cache des résultats", &["index"], Merged),
        node("tri", Agent, "Tri par pertinence", &["index"], Merged),
        node(
            "clavier",
            Agent,
            "Accès au clavier",
            &[FAILED_NODE],
            Pending,
        ),
        node(
            "verif",
            Check,
            "Vérifier l'état intégré",
            &["cache", "tri"],
            Merged,
        ),
        node("page", Agent, "Page de résultats", &["verif"], Merged),
        node("export", Agent, "Export des résultats", &["verif"], Skipped),
        node(
            "tests",
            Test,
            "Tests de bout en bout",
            &["page", "export"],
            Merged,
        ),
        node(
            "relecture",
            Review,
            "Relecture d'ensemble",
            &["tests"],
            Merged,
        ),
        node(
            "retouches",
            Agent,
            "Retouches de la relecture",
            &["relecture"],
            Merged,
        ),
        node(
            "mesures",
            Check,
            "Mesures de performance",
            &["retouches"],
            Merged,
        ),
        node(
            APPROVAL_NODE,
            Approval,
            "Qualité des résultats",
            &["mesures"],
            Blocked,
        ),
        node(
            "notes",
            Agent,
            "Notes de version",
            &[APPROVAL_NODE, "clavier"],
            Pending,
        ),
        node(
            "refus",
            Test,
            "Tests sur l'ancienne base",
            &["relecture"],
            Failed,
        ),
        node("annonce", Notify, "Prévenir de la fin", &["notes"], Pending),
    ];
    for node in &mut nodes {
        match node.task.id.as_str() {
            "cache" => node.task.goal = "x".into(),
            // Plus haute que le panneau.
            "index" => {
                let step = "Relire les documents archivés par lots, sans bloquer la recherche, et \
                            garder la position du dernier lot traité.";
                node.task.goal = (1..=30)
                    .map(|n| format!("{n}. {step}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                node.task.acceptance = vec!["Une pièce jointe renommée est retrouvée.".into()];
            }
            FAILED_NODE => {
                node.attempts = 3;
                node.message = Some("tests en échec après 3 tentatives : à vous de décider".into());
                node.task.paths = vec!["src/search.rs".into()];
            }
            APPROVAL_NODE => {
                node.task.goal = "Comparer les dix premiers résultats de la recherche à ceux de \
                                  l'ancienne page, puis accepter ou refuser."
                    .into();
                node.message = Some("Relisez les changements intégrés, puis validez.".into());
            }
            "refus" => {
                node.message = Some("Refusé : cette base n'est plus prise en charge.".into())
            }
            "exploration" => {
                node.output =
                    Some("La recherche part de `src/search.rs`, appelé par `main`.".into());
            }
            _ => {}
        }
    }
    graph(
        "Démo : recherche instantanée",
        "Ajouter une recherche instantanée à l'application",
        GraphStatus::Paused,
        nodes,
    )
}

/// 200 nœuds : vingt colonnes de dix, la première moitié terminée.
fn huge() -> Graph {
    const COLUMNS: usize = 20;
    const ROWS: usize = 10;
    let id = |column: usize, row: usize| format!("n{:03}", column * ROWS + row + 1);
    let mut nodes = Vec::with_capacity(COLUMNS * ROWS);
    for column in 0..COLUMNS {
        for row in 0..ROWS {
            let kind = match (column % 5, row) {
                (4, 0) => NodeKind::Check,
                (4, 1) => NodeKind::Review,
                (2, 9) => NodeKind::Shell,
                _ => NodeKind::Agent,
            };
            let state = match (column, row) {
                (3, 7) => NodeState::Skipped,
                (10, 3) => NodeState::Blocked,
                (0..=9, _) => NodeState::Merged,
                (10, _) => NodeState::Ready,
                _ => NodeState::Pending,
            };
            let mut depends = Vec::new();
            if column > 0 {
                depends.push(id(column - 1, row));
                // Un lien croisé sur trois.
                if row % 3 == 0 {
                    depends.push(id(column - 1, (row + 1) % ROWS));
                }
            }
            let depends: Vec<&str> = depends.iter().map(String::as_str).collect();
            let title = format!("Module {} : étape {}", row + 1, column + 1);
            let mut node = node(&id(column, row), kind, &title, &depends, state);
            if state == NodeState::Blocked {
                node.message = Some("L'agent demande quel format garder.".into());
            }
            nodes.push(node);
        }
    }
    graph(
        "Démo : 200 nœuds",
        "Mesurer l'affichage et la fluidité",
        GraphStatus::Paused,
        nodes,
    )
}

/// Un nœud par état, pour comparer mots, icônes et couleurs. Terminé : IDEuh remet à « prête » les
/// nœuds actifs d'un graphe en cours ou en pause, jamais ceux-ci.
pub fn states() -> Graph {
    let states = [
        NodeState::Pending,
        NodeState::Ready,
        NodeState::Running,
        NodeState::Verifying,
        NodeState::Repairing,
        NodeState::Reviewing,
        NodeState::Queued,
        NodeState::Integrating,
        NodeState::Merged,
        NodeState::Blocked,
        NodeState::Failed,
        NodeState::Skipped,
        NodeState::Escalated,
    ];
    let mut nodes: Vec<Node> = states
        .iter()
        .map(|state| {
            let title = format!("État « {} »", state.as_str());
            node(state.as_str(), NodeKind::Agent, &title, &[], *state)
        })
        .collect();
    let mut relay = node(
        "relais",
        NodeKind::Agent,
        "Relais",
        &["escalated"],
        NodeState::Merged,
    );
    relay.task.climb = Some(Climb {
        rung: 1,
        from: "escalated".into(),
        reason: "vérifications en échec".into(),
    });
    nodes.push(relay);
    graph(
        "Démo : tous les états",
        "Comparer la présentation des états",
        GraphStatus::Done,
        nodes,
    )
}

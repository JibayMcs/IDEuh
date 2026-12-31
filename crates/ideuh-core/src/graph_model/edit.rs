//! Édition d'un graphe de tâches, sans effet de bord : chaque fonction rend une nouvelle liste
//! de nœuds. Un lien « A → B » signifie que B dépend de A.

use std::collections::{BTreeSet, HashMap, HashSet};

use regex::Regex;

use super::layout::{MERGE, OBJECTIVE};
use crate::assistants::AssistantId;
use crate::orchestrator::{
    GraphConfig, GraphNode, GraphStatus, Lock, LockMode, NodeKind, NodeState, PlannedTask, Risk,
};

use crate::power::PowerOff;

/// Nœud en cours d'édition : celui que l'enregistrement du graphe reçoit.
pub use crate::orchestrator::NodeEdit as EditNode;

/// Positions à enregistrer (`graph_positions`) : nœud, x, y (`None` : disposition automatique).
pub type Positions = Vec<(String, Option<f64>, Option<f64>)>;

/// Blanc au sens de `String.prototype.trim` et de `\s` en JavaScript.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// Exécuteur de l'agent d'un nœud.
pub fn agent_executor(node: &EditNode, config: &GraphConfig) -> AssistantId {
    node.executor.unwrap_or(config.executor)
}

/// Modèle de l'agent d'un nœud, selon la même règle que l'ordonnanceur : `None` = modèle par
/// défaut de l'exécuteur (un alias de Claude ne veut rien dire pour Codex ou un modèle local).
pub fn agent_model(node: &EditNode, config: &GraphConfig) -> Option<String> {
    let model = node.model.as_deref().unwrap_or(&config.agent_model);
    agent_executor(node, config).assistant().agent_model(model)
}

/// Identifiant libre le plus court : n1, n2…
pub fn new_node_id<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    let used: HashSet<&str> = ids.into_iter().collect();
    let mut k = 1usize;
    while used.contains(format!("n{k}").as_str()) {
        k += 1;
    }
    format!("n{k}")
}

/// Nœud vierge d'un type donné.
pub fn blank_node(kind: NodeKind, id: &str, title: &str, at: Option<(f64, f64)>, repo: &str) -> EditNode {
    EditNode {
        task: PlannedTask {
            id: id.into(),
            title: title.into(),
            goal: String::new(),
            kind,
            repo: repo.into(),
            climb: None,
            effort: None,
            tier: None,
            command: (kind == NodeKind::Shell).then(String::new),
            depends: vec![],
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: PowerOff {
                at: None,
                // Un départ valide ; l'heure ou un lien se choisissent ensuite.
                after_merge: kind == NodeKind::Shutdown,
            },
            risk: Risk::Low,
        },
        model: None,
        executor: None,
        x: at.map(|p| p.0),
        y: at.map(|p| p.1),
    }
}

/// `to` dépend-il déjà, directement ou non, de `from` ?
fn reaches(nodes: &[EditNode], from: &str, to: &str) -> bool {
    let deps: HashMap<&str, &[String]> = nodes
        .iter()
        .map(|n| (n.task.id.as_str(), n.task.depends.as_slice()))
        .collect();
    let mut stack = vec![to];
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if id == from {
            return true;
        }
        if !seen.insert(id) {
            continue;
        }
        stack.extend(deps.get(id).copied().unwrap_or_default().iter().map(String::as_str));
    }
    false
}

/// Pourquoi un lien est impossible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRefusal {
    /// Un nœud ne dépend pas de lui-même.
    SelfLink,
    Exists,
    Cycle,
    /// Rien ne vient après une extinction.
    AfterShutdown,
    /// Seule une extinction vient après la fusion.
    AfterMerge,
}

pub fn is_shutdown(nodes: &[EditNode], id: &str) -> bool {
    nodes
        .iter()
        .any(|n| n.task.id == id && n.task.kind == NodeKind::Shutdown)
}

/// Pourquoi le lien `from → to` est impossible, ou `None` s'il est valide. Une dépendance vers
/// un nœud absent n'est pas refusée ici : la validation du plan la signale à l'enregistrement.
pub fn link_refusal(nodes: &[EditNode], from: &str, to: &str) -> Option<LinkRefusal> {
    if from == to {
        return Some(LinkRefusal::SelfLink);
    }
    if is_shutdown(nodes, from) {
        return Some(LinkRefusal::AfterShutdown);
    }
    let target = nodes.iter().find(|n| n.task.id == to);
    if from == MERGE {
        return match target {
            Some(n) if n.task.kind == NodeKind::Shutdown => n.task.power_off.after_merge.then_some(LinkRefusal::Exists),
            _ => Some(LinkRefusal::AfterMerge),
        };
    }
    if target.is_some_and(|n| n.task.depends.iter().any(|d| d == from)) {
        return Some(LinkRefusal::Exists);
    }
    // `from` dépend déjà de `to` : le lien fermerait une boucle.
    reaches(nodes, to, from).then_some(LinkRefusal::Cycle)
}

/// Ajoute le lien `from → to` (depuis la fusion : une extinction après elle) ; liste inchangée s'il est refusé.
pub fn add_link(nodes: &[EditNode], from: &str, to: &str) -> Vec<EditNode> {
    let mut out = nodes.to_vec();
    if link_refusal(nodes, from, to).is_none() {
        for n in out.iter_mut().filter(|n| n.task.id == to) {
            if from == MERGE {
                n.task.power_off.after_merge = true;
            } else {
                n.task.depends.push(from.into());
            }
        }
    }
    out
}

pub fn remove_link(nodes: &[EditNode], from: &str, to: &str) -> Vec<EditNode> {
    let mut out = nodes.to_vec();
    for n in out.iter_mut().filter(|n| n.task.id == to) {
        if from == MERGE {
            n.task.power_off.after_merge = false;
        }
        n.task.depends.retain(|d| d != from);
    }
    out
}

/// Ce nœud n'a encore aucun lien : rien n'en dépend et il ne dépend de rien.
pub fn is_unlinked(nodes: &[EditNode], id: &str) -> bool {
    nodes
        .iter()
        .all(|n| !n.task.depends.iter().any(|d| d == id) && (n.task.id != id || n.task.depends.is_empty()))
}

/// Intercale un nœud sans lien au milieu de `from → to` : `to` dépend de lui, et lui de `from`.
/// L'objectif et la fusion ne sont pas des nœuds : leur côté du lien vient de la disposition, qui
/// les relie à ce qui n'a pas de dépendance ou pas de suite. Liste inchangée si le nœud a déjà des
/// liens ou si le lien n'existe pas.
pub fn insert_between(nodes: &[EditNode], id: &str, from: &str, to: &str) -> Vec<EditNode> {
    let mut out = nodes.to_vec();
    let known = |id: &str| nodes.iter().find(|n| n.task.id == id);
    let linked = match (from == OBJECTIVE, to == MERGE) {
        (true, true) => false,
        (true, false) => known(to).is_some_and(|n| n.task.depends.is_empty()),
        (false, true) => {
            // Une extinction ne compte pas comme une suite : la fusion garde son lien.
            let mut others = nodes.iter().filter(|n| n.task.kind != NodeKind::Shutdown);
            known(from).is_some() && !others.any(|n| n.task.depends.iter().any(|d| d == from))
        }
        (false, false) => known(to).is_some_and(|n| n.task.depends.iter().any(|d| d == from)),
    };
    if !linked || id == from || id == to || known(id).is_none() || !is_unlinked(nodes, id) || is_shutdown(nodes, id) {
        return out;
    }
    for n in &mut out {
        let depends = &mut n.task.depends;
        if n.task.id == id && from != OBJECTIVE {
            depends.push(from.into());
        } else if n.task.id == to {
            match depends.iter_mut().find(|d| *d == from) {
                Some(d) => *d = id.into(),
                None => depends.push(id.into()),
            }
        }
    }
    out
}

/// Supprime le nœud et les liens qui le concernent.
pub fn remove_node(nodes: &[EditNode], id: &str) -> Vec<EditNode> {
    let mut out: Vec<EditNode> = nodes.iter().filter(|n| n.task.id != id).cloned().collect();
    for n in &mut out {
        n.task.depends.retain(|d| d != id);
    }
    out
}

/// Copie du nœud (mêmes dépendances), placée juste en dessous.
pub fn duplicate_node(nodes: &[EditNode], id: &str, suffix: &str) -> Vec<EditNode> {
    let mut out = nodes.to_vec();
    if let Some(src) = nodes.iter().find(|n| n.task.id == id) {
        let mut copy = src.clone();
        copy.task.id = new_node_id(nodes.iter().map(|n| n.task.id.as_str()));
        copy.task.title = format!("{} {suffix}", src.task.title);
        copy.y = src.y.map(|y| y + 110.0);
        out.push(copy);
    }
    out
}

/// Verrous écrits un par ligne : « motif », ou « motif (partagé) » pour un verrou partagé.
pub fn parse_locks(text: &str, shared_word: &str) -> Vec<Lock> {
    let suffix = format!("({shared_word})");
    text.split('\n')
        .map(js_trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.strip_suffix(&suffix) {
            Some(pattern) => Lock {
                pattern: js_trim(pattern).into(),
                mode: LockMode::Shared,
            },
            None => Lock {
                pattern: l.into(),
                mode: LockMode::Exclusive,
            },
        })
        .collect()
}

pub fn format_locks(locks: &[Lock], shared_word: &str) -> String {
    let lines: Vec<String> = locks
        .iter()
        .map(|l| match l.mode {
            LockMode::Shared => format!("{} ({shared_word})", l.pattern),
            LockMode::Exclusive => l.pattern.clone(),
        })
        .collect();
    lines.join("\n")
}

/// Copie éditable des nœuds d'un graphe.
pub fn editable(nodes: &[GraphNode]) -> Vec<EditNode> {
    nodes
        .iter()
        .map(|n| EditNode {
            task: n.task.clone(),
            model: n.model.clone(),
            executor: n.executor,
            x: n.x,
            y: n.y,
        })
        .collect()
}

/// Nœuds cités par les problèmes du plan (« t2 dépend… », « … : a → b → a »).
pub fn invalid_nodes(errors: &[String], ids: &[String]) -> BTreeSet<String> {
    const SPACE: &str = r"\s\x{feff}";
    let patterns: Vec<(&String, Regex)> = ids
        .iter()
        .filter_map(|id| {
            let re = format!("(^|[{SPACE}«→(]){}($|[{SPACE}»→):])", regex::escape(id));
            // Seul un identifiant démesuré dépasserait la taille permise d'un motif.
            Regex::new(&re).ok().map(|re| (id, re))
        })
        .collect();
    let mut out = BTreeSet::new();
    for e in errors {
        for (id, re) in &patterns {
            if re.is_match(e) {
                out.insert((*id).clone());
            }
        }
    }
    out
}

/// Composantes d'un chemin absolu, « . » et « .. » résolus (sans les liens symboliques).
fn path_parts(path: &str) -> Option<Vec<String>> {
    let p = js_trim(path).replace('\\', "/");
    let bytes = p.as_bytes();
    let drive = (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':').then(|| &p[..2]);
    if drive.is_none() && !p.starts_with('/') {
        return None;
    }
    let mut parts: Vec<String> = drive.map(str::to_ascii_lowercase).into_iter().collect();
    let floor = parts.len();
    for s in p[drive.map_or(0, str::len)..].split('/') {
        match s {
            "" | "." => {}
            ".." => {
                if parts.len() > floor {
                    parts.pop();
                }
            }
            _ => parts.push(s.into()),
        }
    }
    Some(parts)
}

/// Refus d'un dossier en lecture seule visible dès l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyRefusal {
    /// Caractère de motif des règles d'écriture (* ? [ ] { }).
    Pattern,
    /// Dossier qui est, contient ou se trouve dans le projet.
    Project,
}

/// Lecture du texte seulement (projet `root` : son dépôt, les worktrees des tâches et le dossier
/// de build partagé, qui sont dedans) : `~/…` et les liens symboliques sont laissés à la
/// validation du cœur, qui revérifie le chemin résolu.
pub fn read_only_refusal(path: &str, root: Option<&str>) -> Option<ReadOnlyRefusal> {
    if path.contains(['*', '?', '[', ']', '{', '}']) {
        return Some(ReadOnlyRefusal::Pattern);
    }
    let dir = path_parts(path)?;
    let project = path_parts(root?)?;
    dir.iter()
        .zip(&project)
        .all(|(a, b)| a == b)
        .then_some(ReadOnlyRefusal::Project)
}

/// Un graphe se modifie en brouillon, ou en cours et en pause pour ses nœuds pas encore démarrés.
pub fn can_edit(status: GraphStatus) -> bool {
    status.is_editable()
}

/// Nœud encore modifiable. `launched` : l'ordonnanceur a lancé son fil (`GraphNode::launched`), il
/// a démarré même si son état est encore « prêt ». C'est la règle qu'applique l'enregistrement.
pub fn node_editable(status: GraphStatus, state: NodeState, launched: bool) -> bool {
    status == GraphStatus::Draft || (status.is_editable() && state.is_editable() && !launched)
}

/// Applique une modification aux nœuds d'un graphe, pour l'affichage immédiat : les nœuds
/// conservés gardent leur exécution, les nouveaux attendent. `since` n'est pas repris (comme
/// dans l'interface actuelle) : il revient à la relecture du graphe.
pub fn edit_nodes(current: &[GraphNode], change: impl FnOnce(Vec<EditNode>) -> Vec<EditNode>) -> Vec<GraphNode> {
    let by_id: HashMap<&str, &GraphNode> = current.iter().map(|n| (n.task.id.as_str(), n)).collect();
    change(editable(current))
        .into_iter()
        .map(|n| {
            let old = by_id.get(n.task.id.as_str());
            GraphNode {
                state: old.map_or(NodeState::Pending, |o| o.state),
                attempts: old.map_or(0, |o| o.attempts),
                message: old.and_then(|o| o.message.clone()),
                task_id: old.and_then(|o| o.task_id.clone()),
                output: old.and_then(|o| o.output.clone()),
                review: old.and_then(|o| o.review.clone()),
                instruction: old.and_then(|o| o.instruction.clone()),
                pause_after: old.is_some_and(|o| o.pause_after),
                launched: old.is_some_and(|o| o.launched),
                since: None,
                task: n.task,
                model: n.model,
                executor: n.executor,
                x: n.x,
                y: n.y,
            }
        })
        .collect()
}

/// Graphe relu alors que des modifications ne sont pas appliquées (graphe en cours) : elles restent
/// affichées, le reste (avancement, nœuds ajoutés ou supprimés ailleurs) suit le cœur. `local` :
/// les nœuds affichés ; `base` : ceux d'où partent les modifications. Rend les nœuds à afficher et
/// la nouvelle base. Même règle que `withLocalEdits` de la version Tauri.
pub fn with_local_edits(
    status: GraphStatus,
    server: &[GraphNode],
    local: &[GraphNode],
    base: &[EditNode],
) -> (Vec<GraphNode>, Vec<EditNode>) {
    let mine = editable(local);
    let find = |list: &'_ [EditNode], id: &str| list.iter().find(|n| n.task.id == id).cloned();
    // Contenu sans la position, enregistrée à part et à tout moment.
    let content = |n: &EditNode| EditNode {
        x: None,
        y: None,
        ..n.clone()
    };
    let shown = |node: &GraphNode, mine: EditNode| GraphNode {
        task: mine.task,
        model: mine.model,
        executor: mine.executor,
        x: mine.x,
        y: mine.y,
        ..node.clone()
    };
    let (mut nodes, mut fresh) = (Vec::new(), Vec::new());
    for node in server {
        let read = EditNode::of(node);
        let (before, now) = (find(base, &node.task.id), find(&mine, &node.task.id));
        match now {
            // Supprimé ici, pas encore appliqué.
            None if before.is_some() && node_editable(status, node.state, node.launched) => {
                fresh.extend(before);
            }
            Some(now) if before.as_ref().is_none_or(|b| content(b) != content(&now)) => {
                nodes.push(shown(node, now));
                fresh.extend(before);
            }
            // Pas modifié ici (ou supprimé ici mais démarré depuis) : version du cœur.
            now => {
                let mut node = node.clone();
                if let Some(now) = now {
                    (node.x, node.y) = (now.x, now.y);
                }
                nodes.push(node);
                fresh.push(read);
            }
        }
    }
    // Ajoutés ici ; un nœud supprimé dans le cœur disparaît.
    let added = |n: &&GraphNode| {
        let id = &n.task.id;
        !server.iter().any(|s| s.task.id == *id) && !base.iter().any(|b| b.task.id == *id)
    };
    nodes.extend(local.iter().filter(added).cloned());
    (nodes, fresh)
}

/// Nouvelles positions de plusieurs nœuds (déplacement groupé), à enregistrer en un seul appel.
pub fn move_nodes(nodes: &mut [GraphNode], moves: &[(String, f64, f64)]) -> Option<Positions> {
    if moves.is_empty() {
        return None;
    }
    for (node, x, y) in moves {
        if let Some(n) = nodes.iter_mut().find(|n| n.task.id == *node) {
            (n.x, n.y) = (Some(*x), Some(*y));
        }
    }
    Some(moves.iter().map(|(n, x, y)| (n.clone(), Some(*x), Some(*y))).collect())
}

/// « Réorganiser » : toutes les positions reviennent à la disposition automatique. Les positions
/// de l'objectif et de la fusion, propres à l'affichage, sont à oublier par l'appelant.
pub fn reset_layout(nodes: &mut [GraphNode]) -> Positions {
    nodes
        .iter_mut()
        .map(|n| {
            (n.x, n.y) = (None, None);
            (n.task.id.clone(), None, None)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, depends: &[&str]) -> EditNode {
        let mut n = blank_node(NodeKind::Agent, id, id, None, "");
        n.task.depends = depends.iter().map(|d| d.to_string()).collect();
        n
    }

    fn graph_node(id: &str) -> GraphNode {
        let mut edit = node(id, &[]);
        edit.task.title = format!("Nœud {id}");
        edit_nodes(&[], |_| vec![edit]).remove(0)
    }

    fn depends<'a>(nodes: &'a [EditNode], id: &str) -> &'a [String] {
        &nodes.iter().find(|n| n.task.id == id).unwrap().task.depends
    }

    #[test]
    fn a_node_is_inserted_in_the_middle_of_a_link() {
        let nodes = [node("a", &[]), node("x", &[]), node("b", &["x", "a"]), node("n", &[])];
        let out = insert_between(&nodes, "n", "a", "b");
        assert_eq!(depends(&out, "n"), ["a"]);
        assert_eq!(depends(&out, "b"), ["x", "n"], "les autres dépendances restent");
        // Entre l'objectif et une première tâche.
        let out = insert_between(&nodes, "n", OBJECTIVE, "a");
        assert!(depends(&out, "n").is_empty());
        assert_eq!(depends(&out, "a"), ["n"]);
        // Juste avant la fusion.
        let out = insert_between(&nodes, "n", "b", MERGE);
        assert_eq!(depends(&out, "n"), ["b"]);
        assert_eq!(depends(&out, "b"), ["x", "a"]);
        // Lien absent, ou nœud déjà lié : rien ne change.
        assert_eq!(insert_between(&nodes, "n", "b", "a"), nodes);
        assert_eq!(insert_between(&nodes, "n", "a", MERGE), nodes);
        assert_eq!(insert_between(&nodes, "x", "a", "b"), nodes);
    }

    #[test]
    fn adds_links_without_cycle_or_duplicate() {
        let nodes = [node("a", &[]), node("b", &["a"]), node("c", &["b"])];
        assert_eq!(link_refusal(&nodes, "a", "a"), Some(LinkRefusal::SelfLink));
        assert_eq!(link_refusal(&nodes, "a", "b"), Some(LinkRefusal::Exists));
        // c dépend déjà (indirectement) de a : a dépendant de c fermerait une boucle.
        assert_eq!(link_refusal(&nodes, "c", "a"), Some(LinkRefusal::Cycle));
        assert_eq!(link_refusal(&nodes, "a", "c"), None);
        assert_eq!(depends(&add_link(&nodes, "a", "c"), "c"), ["b", "a"]);
        assert_eq!(add_link(&nodes, "c", "a"), nodes);
        assert!(depends(&remove_link(&nodes, "a", "b"), "b").is_empty());
    }

    #[test]
    fn removes_and_duplicates_nodes() {
        let nodes = [node("a", &[]), node("b", &["a"]), node("c", &["b"])];
        let left = remove_node(&nodes, "b");
        assert_eq!(left.iter().map(|n| n.task.id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert!(depends(&left, "c").is_empty());
        let mut n1 = node("n1", &["a"]);
        n1.y = Some(10.0);
        let dup = duplicate_node(&[n1], "n1", "(copie)");
        assert_eq!(dup[1].task.id, "n2");
        assert_eq!(dup[1].task.title, "n1 (copie)");
        assert_eq!(dup[1].task.depends, ["a"]);
        assert_eq!(dup[1].y, Some(120.0));
        assert_eq!(new_node_id(["n1", "n3"]), "n2");
    }

    #[test]
    fn reads_and_writes_locks() {
        let locks = parse_locks("src/api/**\n  package.json (partagé)\n\n", "partagé");
        assert_eq!(
            locks,
            [
                Lock {
                    pattern: "src/api/**".into(),
                    mode: LockMode::Exclusive
                },
                Lock {
                    pattern: "package.json".into(),
                    mode: LockMode::Shared
                },
            ]
        );
        assert_eq!(format_locks(&locks, "partagé"), "src/api/**\npackage.json (partagé)");
    }

    #[test]
    fn finds_the_nodes_named_by_the_problems() {
        let errors = [
            "t2 dépend d'une tâche inconnue « t9 »",
            "dépendances circulaires : a → c → a",
            "t10 : titre vide",
        ]
        .map(String::from);
        let ids = ["t1", "t2", "a", "c", "t10"].map(String::from);
        let found: Vec<String> = invalid_nodes(&errors, &ids).into_iter().collect();
        assert_eq!(found, ["a", "c", "t10", "t2"]);
    }

    #[test]
    fn agent_inherits_from_the_graph_except_claude_aliases() {
        let config = GraphConfig::default();
        let id = |s: &str| AssistantId::stored(s).unwrap();
        let with = |model: Option<&str>, executor: Option<&str>| {
            let mut n = node("a", &[]);
            n.model = model.map(String::from);
            n.executor = executor.map(id);
            n
        };
        assert_eq!(agent_model(&with(None, None), &config).as_deref(), Some("sonnet"));
        assert_eq!(agent_executor(&with(None, Some("codex")), &config), id("codex"));
        assert_eq!(agent_model(&with(None, Some("codex")), &config), None);
        let codex = with(Some("gpt-5-codex"), Some("codex"));
        assert_eq!(agent_model(&codex, &config).as_deref(), Some("gpt-5-codex"));
        let local = GraphConfig {
            executor: id("local"),
            ..config
        };
        assert_eq!(agent_model(&with(Some(" "), Some("local")), &local), None);
    }

    #[test]
    fn refuses_pattern_characters_in_read_only_folders() {
        for p in ["/a/b*", "/a/b?", "/a/[b]", "/a/{b}", "~/x[1]"] {
            assert_eq!(read_only_refusal(p, Some("/p")), Some(ReadOnlyRefusal::Pattern), "{p}");
        }
        assert_eq!(read_only_refusal("/home/u/autre", Some("/p")), None);
    }

    #[test]
    fn refuses_the_project_what_contains_it_and_what_it_contains() {
        let root = Some("/home/u/projet");
        let project = Some(ReadOnlyRefusal::Project);
        for p in [
            "/home/u/projet/",
            "/home/u",
            "/home/u/projet/.ideuh/worktrees/.target",
            "/home/u/projet/.agent-worktrees/tache/src",
            "/home/u/projet/.ideuh/worktrees/tache/src",
            // « .. » résolu : le détour mène bien au projet.
            "/home/u/autre/../projet/docs",
        ] {
            assert_eq!(read_only_refusal(p, root), project, "{p}");
        }
        assert_eq!(read_only_refusal("/home/u/projet/../autre", root), None);
        assert_eq!(read_only_refusal("/home/u/projet-bis", root), None);
        // Sous Windows : lecteur sans casse, barres obliques inverses.
        let windows = read_only_refusal("C:\\Users\\u\\projet\\src", Some("c:/Users/u/projet"));
        assert_eq!(windows, project);
        // `~/…` et sans projet ouvert : laissés au cœur.
        assert_eq!(read_only_refusal("~/projet", root), None);
        assert_eq!(read_only_refusal("/home/u/projet", None), None);
    }

    #[test]
    fn editing_is_allowed_on_drafts_and_unstarted_nodes_of_live_graphs() {
        assert!(can_edit(GraphStatus::Draft));
        assert!(can_edit(GraphStatus::Paused));
        assert!(can_edit(GraphStatus::Running));
        assert!(!can_edit(GraphStatus::Done));
        assert!(node_editable(GraphStatus::Draft, NodeState::Merged, false));
        assert!(node_editable(GraphStatus::Paused, NodeState::Ready, false));
        assert!(!node_editable(GraphStatus::Paused, NodeState::Blocked, false));
        assert!(node_editable(GraphStatus::Running, NodeState::Pending, false));
        assert!(!node_editable(GraphStatus::Running, NodeState::Running, false));
        assert!(!node_editable(GraphStatus::Done, NodeState::Pending, false));
        // Prêt, mais son fil est lancé : démarré.
        assert!(!node_editable(GraphStatus::Running, NodeState::Ready, true));
        assert!(!node_editable(GraphStatus::Paused, NodeState::Ready, true));
    }

    #[test]
    fn edits_keep_the_execution_of_existing_nodes() {
        let mut t1 = graph_node("t1");
        (t1.state, t1.attempts) = (NodeState::Merged, 2);
        let nodes = edit_nodes(&[t1], |mut nodes| {
            let mut t2 = nodes[0].clone();
            t2.task.id = "t2".into();
            t2.task.title = "Nouveau".into();
            t2.task.depends = vec!["zz".into()];
            nodes.push(t2);
            nodes
        });
        let got: Vec<_> = nodes
            .iter()
            .map(|n| (n.task.id.as_str(), n.state, n.attempts))
            .collect();
        assert_eq!(got, [("t1", NodeState::Merged, 2), ("t2", NodeState::Pending, 0)]);
    }

    #[test]
    fn moves_and_resets_positions() {
        let mut nodes = [graph_node("a"), graph_node("b")];
        assert_eq!(move_nodes(&mut nodes, &[]), None);
        let moves = [("a".to_string(), 1.0, 2.0), ("absent".to_string(), 3.0, 4.0)];
        assert_eq!(move_nodes(&mut nodes, &moves).map(|p| p.len()), Some(2));
        assert_eq!((nodes[0].x, nodes[0].y), (Some(1.0), Some(2.0)));
        assert_eq!(reset_layout(&mut nodes).len(), 2);
        assert!(nodes.iter().all(|n| n.x.is_none() && n.y.is_none()));
    }

    #[test]
    fn only_a_shutdown_follows_the_merge_and_nothing_follows_it() {
        let node = |id: &str, kind| blank_node(kind, id, id, None, "");
        let nodes = vec![node("a", NodeKind::Agent), node("off", NodeKind::Shutdown)];
        assert!(nodes[1].task.power_off.after_merge);
        assert_eq!(link_refusal(&nodes, MERGE, "off"), Some(LinkRefusal::Exists));
        assert_eq!(link_refusal(&nodes, MERGE, "a"), Some(LinkRefusal::AfterMerge));
        assert_eq!(link_refusal(&nodes, "off", "a"), Some(LinkRefusal::AfterShutdown));
        let removed = remove_link(&nodes, MERGE, "off");
        assert!(!removed[1].task.power_off.after_merge);
        assert_eq!(add_link(&removed, MERGE, "off"), nodes);
        // Liée à « a », elle ne prend pas la place de la fusion.
        let linked = add_link(&removed, "a", "off");
        let mut with_b = linked.clone();
        with_b.push(node("b", NodeKind::Notify));
        let between = insert_between(&with_b, "b", "a", MERGE);
        assert_eq!(between[2].task.depends, ["a"]);
        assert_eq!(insert_between(&linked, "off", "a", MERGE), linked);
    }
}

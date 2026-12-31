//! Résultats figés (produits à l'origine par la version Tauri) : chaque `tests/fixtures/graph/*.input.json` rejoué ici doit donner
//! le contenu de son `*.expected.json`.

use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::edit::*;
use super::layout::*;
use super::selection::*;
use super::tab_status::*;
use crate::assistants::AssistantId;
use crate::orchestrator::{GraphConfig, GraphStatus, NodeKind, NodeState};

#[derive(Deserialize)]
struct InputNode {
    id: String,
    title: Option<String>,
    kind: Option<NodeKind>,
    #[serde(default)]
    depends: Vec<String>,
    model: Option<String>,
    executor: Option<AssistantId>,
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockText {
    text: String,
    shared_word: String,
}

#[derive(Deserialize)]
struct Drag {
    id: String,
    dx: f64,
    dy: f64,
}

#[derive(Deserialize)]
struct Tab {
    status: Option<String>,
    states: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    nodes: Vec<InputNode>,
    #[serde(default)]
    options: LayoutOptions,
    #[serde(default)]
    config: GraphConfig,
    #[serde(default)]
    ops: Vec<Vec<String>>,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    locks: Vec<LockText>,
    root: Option<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    rects: Vec<Rect>,
    grid: Option<f64>,
    #[serde(default)]
    drags: Vec<Drag>,
    #[serde(default)]
    toggles: Vec<String>,
    #[serde(default)]
    tabs: Vec<Tab>,
}

fn edit_node(n: &InputNode) -> EditNode {
    let title = n.title.as_deref().unwrap_or(&n.id);
    let mut out = blank_node(n.kind.unwrap_or(NodeKind::Agent), &n.id, title, None, "");
    out.task.depends = n.depends.clone();
    (out.model, out.executor, out.x, out.y) = (n.model.clone(), n.executor, n.x, n.y);
    out
}

fn refusal_name(r: LinkRefusal) -> &'static str {
    match r {
        LinkRefusal::SelfLink => "self",
        LinkRefusal::Exists => "exists",
        LinkRefusal::Cycle => "cycle",
        LinkRefusal::AfterShutdown | LinkRefusal::AfterMerge => unreachable!("absent du TypeScript"),
    }
}

fn tab_name(t: GraphTabState) -> &'static str {
    match t {
        GraphTabState::Decision => "decision",
        GraphTabState::Running => "running",
        GraphTabState::Paused => "paused",
        GraphTabState::Cancelled => "cancelled",
        GraphTabState::Done => "done",
        GraphTabState::None => "none",
    }
}

/// Sorties du Rust, sous la forme de celles du TypeScript (les nœuds édités à part).
fn outputs(c: &Case) -> (Value, Vec<(Vec<EditNode>, String)>) {
    let nodes: Vec<EditNode> = c.nodes.iter().map(edit_node).collect();
    let input: Vec<LayoutInput> = c
        .nodes
        .iter()
        .map(|n| LayoutInput {
            id: n.id.clone(),
            depends: n.depends.clone(),
            shutdown: None,
            x: n.x,
            y: n.y,
            w: n.w,
            h: n.h,
        })
        .collect();
    let layout = layout_graph(&input, &c.options);
    let dir = c.options.dir;
    let size_of = |id: &str| {
        let ends = c.options.endpoints;
        let end = match id {
            OBJECTIVE => ends.objective,
            MERGE => ends.merge,
            _ => None,
        };
        if let Some(e) = end {
            return (e.w, e.h);
        }
        let node = c.nodes.iter().find(|n| n.id == id);
        node.map_or((NODE_W, NODE_H), |n| (n.w.unwrap_or(NODE_W), n.h.unwrap_or(NODE_H)))
    };

    let paths: Vec<Value> = layout
        .edges
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let before = &layout.edges[..i];
            let count = |f: &dyn Fn(&Edge) -> bool, edges: &[Edge]| edges.iter().filter(|o| f(o)).count() as u32;
            let same_from = |o: &Edge| o.from == e.from;
            let same_to = |o: &Edge| o.to == e.to;
            let ports = EdgePorts {
                out: count(&same_from, before),
                outs: count(&same_from, &layout.edges),
                input: count(&same_to, before),
                ins: count(&same_to, &layout.edges),
            };
            let a = (layout.nodes[&e.from].x, layout.nodes[&e.from].y);
            let b = (layout.nodes[&e.to].x, layout.nodes[&e.to].y);
            let ends = edge_ends(a, size_of(&e.from), b, size_of(&e.to), ports, dir);
            let lane = (i % 5) as f64 / 4.0;
            json!({
                "ends": ends,
                "curve": edge_shape(&ends, EdgeStyle::Curve, dir, lane),
                "step": edge_shape(&ends, EdgeStyle::Step, dir, lane),
                "simple": edge_path(a, b, size_of(&e.from).0),
            })
        })
        .collect();

    let mut ids: Vec<String> = nodes.iter().map(|n| n.task.id.clone()).collect();
    ids.push("absent".into());
    let refusals: Vec<Value> = ids
        .iter()
        .flat_map(|from| ids.iter().map(move |to| (from, to)))
        .map(
            |(from, to)| json!({ "from": from, "to": to, "refusal": link_refusal(&nodes, from, to).map(refusal_name) }),
        )
        .collect();

    let mut current = nodes.clone();
    let edits = c
        .ops
        .iter()
        .map(|op| {
            let arg = |i: usize| op.get(i).map_or("", String::as_str);
            current = match arg(0) {
                "link" => add_link(&current, arg(1), arg(2)),
                "unlink" => remove_link(&current, arg(1), arg(2)),
                "remove" => remove_node(&current, arg(1)),
                "duplicate" => duplicate_node(&current, arg(1), arg(2)),
                other => panic!("opération inconnue : {other}"),
            };
            let next = new_node_id(current.iter().map(|n| n.task.id.as_str()));
            (current.clone(), next)
        })
        .collect();

    // L'ordre des cartes ne porte pas de sens : voir `sort_cards`.
    let boxes: Vec<CardBox> = layout
        .nodes
        .values()
        .map(|p| {
            let (w, h) = size_of(&p.id);
            CardBox {
                id: p.id.clone(),
                x: p.x,
                y: p.y,
                w,
                h,
            }
        })
        .collect();
    let starts: Vec<(String, f64, f64)> = boxes.iter().map(|b| (b.id.clone(), b.x, b.y)).collect();
    let mut toggled: Vec<Vec<String>> = Vec::new();
    for id in &c.toggles {
        let next = toggle_id(toggled.last().map_or(&[][..], Vec::as_slice), id);
        toggled.push(next);
    }

    let out = json!({
        "layout": layout,
        "paths": paths,
        "refusals": refusals,
        "invalid": invalid_nodes(&c.errors, &ids),
        "locks": c.locks.iter().map(|l| {
            let locks = parse_locks(&l.text, &l.shared_word);
            json!({ "locks": locks, "text": format_locks(&locks, &l.shared_word) })
        }).collect::<Vec<_>>(),
        "folders": c.folders.iter().map(|p| read_only_refusal(p, c.root.as_deref()).map(|r| match r {
            ReadOnlyRefusal::Pattern => "pattern",
            ReadOnlyRefusal::Project => "project",
        })).collect::<Vec<_>>(),
        "agents": nodes.iter().map(|n| json!({
            "executor": agent_executor(n, &c.config),
            "model": agent_model(n, &c.config),
        })).collect::<Vec<_>>(),
        "selection": c.rects.iter().map(|r| {
            let n = rect_between((r.x1, r.y1), (r.x2, r.y2));
            json!({
                "rect": { "x1": n.x1, "y1": n.y1, "x2": n.x2, "y2": n.y2 },
                "ids": nodes_in_rect(*r, &boxes),
            })
        }).collect::<Vec<_>>(),
        "drags": c.drags.iter().map(|d| {
            let anchor = &layout.nodes[&d.id];
            let (dx, dy) = snapped_offset((anchor.x, anchor.y), d.dx, d.dy, c.grid.unwrap_or(8.0));
            json!({ "offset": { "dx": dx, "dy": dy }, "moved": moved_group(&starts, (dx, dy)) })
        }).collect::<Vec<_>>(),
        "toggled": toggled,
        "tabs": c.tabs.iter().map(|t| {
            let status = t.status.as_deref().map(|s| GraphStatus::parse(s).unwrap());
            let states: Vec<NodeState> = t.states.iter().map(|s| NodeState::parse(s).unwrap()).collect();
            tab_name(graph_tab_state(status, &states))
        }).collect::<Vec<_>>(),
    });
    (out, edits)
}

/// Égalité de deux documents JSON, les nombres à un milliardième de pixel près (la lecture d'un
/// flottant par serde_json peut différer du dernier bit) ; les tracés, comparés en texte,
/// vérifient les valeurs exactes.
fn assert_same(got: &Value, want: &Value, at: &str) {
    match (got, want) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!((a - b).abs() < 1e-9, "{at} : {a} au lieu de {b}");
        }
        (Value::Array(a), Value::Array(b)) => {
            assert_eq!(a.len(), b.len(), "{at} : {got} au lieu de {want}");
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                assert_same(a, b, &format!("{at}[{i}]"));
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            assert_eq!(a.len(), b.len(), "{at} : {got} au lieu de {want}");
            for (key, b) in b {
                let a = a.get(key).unwrap_or_else(|| panic!("{at}.{key} absent"));
                assert_same(a, b, &format!("{at}.{key}"));
            }
        }
        _ => assert_eq!(got, want, "{at}"),
    }
}

/// Listes d'identifiants dont l'ordre ne porte pas de sens (cartes sélectionnées, déplacées).
fn sort_cards(doc: &mut Value) {
    let by_text = |v: &mut Value| {
        if let Some(list) = v.as_array_mut() {
            list.sort_by_key(Value::to_string);
        }
    };
    for (section, field) in [("selection", "ids"), ("drags", "moved")] {
        if let Some(entries) = doc[section].as_array_mut() {
            entries.iter_mut().for_each(|e| by_text(&mut e[field]));
        }
    }
}

#[test]
fn matches_the_typescript_outputs() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/graph");
    let mut cases = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".input.json") else {
            continue;
        };
        cases += 1;
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        let case: Case = serde_json::from_str(&read(&path)).unwrap_or_else(|e| panic!("{name} : {e}"));
        let mut want: Value = serde_json::from_str(&read(&dir.join(format!("{stem}.expected.json")))).unwrap();
        let (mut got, edits) = outputs(&case);

        // Nœuds édités : comparés comme nœuds, les champs absents et `null` se valent.
        let want_edits = want.as_object_mut().unwrap().shift_remove("edits").unwrap();
        let want_edits = want_edits.as_array().unwrap();
        assert_eq!(edits.len(), want_edits.len(), "{stem}.edits");
        for (i, ((nodes, next), want)) in edits.iter().zip(want_edits).enumerate() {
            let expected: Vec<EditNode> = serde_json::from_value(want["nodes"].clone()).unwrap();
            assert_eq!(nodes, &expected, "{stem}.edits[{i}]");
            assert_eq!(want["nextId"], json!(next), "{stem}.edits[{i}]");
        }

        sort_cards(&mut got);
        sort_cards(&mut want);
        assert_same(&got, &want, stem);
    }
    assert!(cases > 0, "aucun graphe de référence dans {}", dir.display());
}

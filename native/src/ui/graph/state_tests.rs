//! Les gestes et l'édition d'un graphe, sans affichage.

use std::path::Path;

use ideuh_core::graph_model::edit::{LinkRefusal, blank_node};
use ideuh_core::graph_model::layout::{
    LayoutInput, LayoutOptions, MERGE, NODE_H, NODE_W, OBJECTIVE, layout_graph,
};
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::media::MediaItem;
use ideuh_core::orchestrator::store::create_graph;
use ideuh_core::orchestrator::{
    GraphConfig, GraphStatus, Lock, LockMode, NodeKind, NodeState, Planned, PlannedTask, VerifyMode,
};

use super::camera::{ZOOM_MAX, ZOOM_MIN};
use super::links::Writer;
use super::state::{
    At, Board, Change, FOLD_SIDE, Gesture, Hit, NODE_H_OPEN, OVERVIEW_ZOOM, Refusal,
};
use super::view::Look;

fn task(id: &str, depends: &[&str]) -> PlannedTask {
    let mut task = blank_node(NodeKind::Agent, id, id, None, "").task;
    task.goal = format!("Faire {id}");
    task.depends = depends.iter().map(ToString::to_string).collect();
    task
}

/// Graphe enregistré par le cœur dans un dépôt temporaire : a -> b -> c, et d seul.
pub fn planned(root: &Path) -> Planned {
    let init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root)
        .status();
    assert!(init.unwrap().success());
    let nodes = [
        task("a", &[]),
        task("b", &["a"]),
        task("c", &["b"]),
        task("d", &[]),
    ];
    create_graph(root, "Essai", "Un objectif", &nodes).unwrap()
}

fn board() -> Board {
    let base = tempfile::tempdir().unwrap();
    let mut board = Board::new(planned(base.path()));
    board.resize((1600., 900.));
    // Tout à l'écran : ces tests visent des cartes de tout le graphe.
    board.fit();
    board
}

/// Toute la carte est dans le canevas.
fn whole(board: &Board, id: &str) -> bool {
    let (card, view) = (
        board.cards().iter().find(|c| c.id == id).unwrap(),
        board.view().unwrap(),
    );
    card.x >= view.x1
        && card.x + card.w <= view.x2
        && card.y >= view.y1
        && card.y + card.h <= view.y2
}

/// Milieu du canevas, dans le monde.
fn center(board: &Board) -> At {
    let view = board.view().unwrap();
    ((view.x1 + view.x2) / 2., (view.y1 + view.y2) / 2.)
}

fn near(a: At, b: At) -> bool {
    (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
}

fn media(node: &str) -> MediaItem {
    MediaItem {
        id: 1,
        node_id: node.into(),
        at: 0,
        path: "a.png".into(),
        source: String::new(),
        tool: String::new(),
        size: 0,
        read: false,
        written: true,
        received: false,
        seen: false,
        thumb: None,
    }
}

/// Milieu d'une carte, à l'écran.
fn middle(board: &Board, id: &str) -> At {
    let (x, y) = corner(board, id);
    let camera = board.camera().unwrap();
    camera.to_screen((x + NODE_W / 2., y + NODE_H / 2.))
}

fn corner(board: &Board, id: &str) -> At {
    let card = board.cards().iter().find(|c| c.id == id).unwrap();
    (card.x, card.y)
}

fn handle(board: &Board, id: &str) -> At {
    let (x, y) = corner(board, id);
    let camera = board.camera().unwrap();
    camera.to_screen((x + NODE_W, y + NODE_H / 2.))
}

fn click(board: &mut Board, at: At, toggle: bool) {
    board.press(at, toggle, false);
    board.release(at).unwrap();
}

fn drag(board: &mut Board, from: At, to: At) -> Result<Option<Change>, Refusal> {
    board.press(from, false, false);
    board.drag(to);
    board.release(to)
}

fn depends<'a>(board: &'a Board, id: &str) -> &'a [String] {
    &board.node(id).unwrap().depends
}

#[test]
fn fitting_shows_everything() {
    let board = board();
    let cards = board.cards();
    assert_eq!(cards.len(), 6, "quatre nœuds, l'objectif et la fusion");
    assert!(cards.iter().all(|card| whole(&board, &card.id)));
    let linked = |from: &str, to: &str| board.links().iter().any(|l| l.from == from && l.to == to);
    assert!(linked("a", "b") && linked(OBJECTIVE, "a") && linked("c", MERGE));
}

/// Une longue chaîne de nœuds, chacun après le précédent, du premier (`n0`) au dernier.
fn chain(count: usize, change: impl FnOnce(&mut Planned)) -> Board {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    let model = planned.graph.nodes[0].clone();
    planned.graph.nodes = (0..count)
        .map(|rank| {
            let mut node = model.clone();
            node.task.id = format!("n{rank}");
            node.task.depends = match rank {
                0 => Vec::new(),
                _ => vec![format!("n{}", rank - 1)],
            };
            node
        })
        .collect();
    change(&mut planned);
    Board::new(planned)
}

#[test]
fn a_graph_opens_on_what_matters_at_a_reading_size() {
    let opened = |change: fn(&mut Planned)| {
        let mut board = chain(60, change);
        let revision = board.view_revision();
        board.resize((900., 600.));
        assert!(board.is_reading() && board.camera().unwrap().zoom >= 12. / 13.);
        assert_eq!(
            board.view_revision(),
            revision,
            "pas un choix à enregistrer"
        );
        board
    };
    // Rien de commencé : le début.
    let board = opened(|_| {});
    assert!(whole(&board, OBJECTIVE) && !whole(&board, "n30"));
    // Le premier au travail, puis la première décision, qui passe avant.
    let board = opened(|p| {
        p.graph.nodes[20].state = NodeState::Running;
        p.graph.nodes[25].state = NodeState::Running;
    });
    assert!(whole(&board, "n20") && !whole(&board, OBJECTIVE));
    let board = opened(|p| {
        p.graph.nodes[20].state = NodeState::Running;
        p.graph.nodes[40].state = NodeState::Failed;
        p.graph.nodes[50].state = NodeState::Blocked;
    });
    assert!(whole(&board, "n40"));
    // La sélection avant tout.
    let mut board = chain(60, |p| p.graph.nodes[40].state = NodeState::Failed);
    board.select(vec!["n10".into()]);
    board.resize((900., 600.));
    assert!(whole(&board, "n10"));
    // Aucun nœud : l'objectif et la fusion.
    let mut board = chain(0, |_| {});
    board.resize((900., 600.));
    assert!(whole(&board, OBJECTIVE) && whole(&board, MERGE));
}

#[test]
fn a_narrower_canvas_keeps_its_middle_and_the_selected_card() {
    let mut board = chain(60, |_| {});
    board.resize((1200., 700.));
    board.read_node("n30");
    board.select(Vec::new());
    let middle = center(&board);
    let zoom = board.camera().unwrap().zoom;
    board.resize((760., 700.));
    assert!(near(center(&board), middle));
    board.resize((0., 0.));
    board.resize((1200., 640.));
    assert!(
        near(center(&board), middle),
        "un canevas caché ne compte pas"
    );
    assert_eq!(board.camera().unwrap().zoom, zoom);

    // Au bord droit : un volet la cacherait, elle revient juste assez.
    let card = corner(&board, "n31");
    let at = board
        .camera()
        .unwrap()
        .to_screen((card.0 + 5., card.1 + 5.));
    board.press((600., 5.), false, false);
    board.drag((600. + 900. - at.0, 5.));
    board.release((600. + 900. - at.0, 5.)).unwrap();
    board.select(vec!["n31".into()]);
    assert!(whole(&board, "n31"));
    board.resize((760., 640.));
    assert!(whole(&board, "n31"));
    assert_eq!(board.camera().unwrap().zoom, zoom);
}

#[test]
fn nothing_moves_the_view_by_itself() {
    let mut board = board();
    board.resize((1600., 900.));
    let camera = board.camera();
    board.select(vec!["c".into()]);
    board.resize((1600., 900.));
    board.fit();
    board.set_editing(true);
    board.add(NodeKind::Check, "Nouveau", "");
    assert_eq!(board.camera(), camera);
    // Une vignette décale des cartes, pas celle que l'on regarde.
    board.select(vec!["d".into()]);
    let at = board.camera().unwrap().to_screen(corner(&board, "d"));
    board.set_media(vec![media("a"), media("b")]);
    assert!(near(
        board.camera().unwrap().to_screen(corner(&board, "d")),
        at
    ));
}

#[test]
fn reading_goes_back_and_forth() {
    let mut board = chain(60, |p| p.graph.nodes[40].state = NodeState::Blocked);
    board.resize((900., 600.));
    board.fit();
    let all = board.camera();
    assert!(!board.is_reading());
    board.read();
    assert!(board.is_reading() && whole(&board, "n40"));
    board.read();
    assert_eq!(board.camera(), all);
    // Ailleurs entre-temps : elle ramène à la lecture, pas à une vue oubliée.
    board.read();
    board.zoom_step(false);
    board.read();
    assert!(board.is_reading() && whole(&board, "n40"));
}

#[test]
fn walking_through_the_nodes_moves_only_when_needed() {
    let mut board = chain(60, |_| {});
    board.resize((900., 600.));
    let camera = board.camera().unwrap();
    board.walk_to("n0");
    assert_eq!(board.camera().unwrap(), camera, "déjà visible");
    for rank in 0..60 {
        let id = format!("n{rank}");
        board.walk_to(&id);
        assert!(whole(&board, &id) && board.selected() == [id]);
    }
    assert_eq!(board.camera().unwrap().zoom, camera.zoom);
    // Choisi depuis une vue d'ensemble, un nœud redevient lisible.
    board.fit();
    board.read_node("n12");
    assert!(board.is_reading() && whole(&board, "n12"));
}

#[test]
fn the_wheel_zooms_around_the_pointer_within_bounds() {
    let mut board = board();
    let at = (300., 200.);
    let before = board.camera().unwrap().to_world(at);
    board.zoom(1.2, at);
    let after = board.camera().unwrap().to_world(at);
    assert!((before.0 - after.0).abs() < 1e-6 && (before.1 - after.1).abs() < 1e-6);
    board.zoom(100., at);
    assert_eq!(board.camera().unwrap().zoom, ZOOM_MAX);
    board.zoom(0.0001, at);
    assert_eq!(board.camera().unwrap().zoom, ZOOM_MIN);
}

#[test]
fn clicks_select_one_or_several_cards() {
    let mut board = board();
    let (a, b) = (middle(&board, "a"), middle(&board, "b"));
    click(&mut board, a, false);
    assert_eq!(board.selected(), ["a"]);
    click(&mut board, b, true);
    assert_eq!(board.selected(), ["a", "b"]);
    click(&mut board, a, true);
    assert_eq!(board.selected(), ["b"]);
    // Dans un groupe, un clic simple ne garde que la carte cliquée.
    board.select_all();
    click(&mut board, a, false);
    assert_eq!(board.selected(), ["a"]);
    // Sur le fond : plus rien ; glisser le fond garde la sélection.
    let empty = (1., 1.);
    assert_eq!(board.hit(empty), Hit::Nothing);
    drag(&mut board, empty, (40., 40.)).unwrap();
    assert_eq!(board.selected(), ["a"]);
    click(&mut board, empty, false);
    assert!(board.selected().is_empty());
}

#[test]
fn the_rubber_band_selects_the_cards_it_touches() {
    let mut board = board();
    board.press((1., 1.), false, true);
    board.drag((1599., 899.));
    assert!(matches!(board.gesture(), Some(Gesture::Band { .. })));
    board.release((1599., 899.)).unwrap();
    let mut selected = board.selected().to_vec();
    selected.sort();
    assert_eq!(
        selected,
        ["a", "b", "c", "d"],
        "sans l'objectif ni la fusion"
    );
}

#[test]
fn dragging_a_card_moves_its_group_on_the_grid() {
    let mut board = board();
    board.select(vec!["a".into(), "b".into()]);
    let (a, b) = (corner(&board, "a"), corner(&board, "b"));
    let from = middle(&board, "a");
    let change = drag(&mut board, from, (from.0 + 55., from.1 + 31.)).unwrap();
    let Some(Change::Positions(positions)) = change else {
        panic!("{change:?}");
    };
    assert_eq!(positions.len(), 2);
    let (na, nb) = (corner(&board, "a"), corner(&board, "b"));
    assert!(na.0 > a.0 && na.1 > a.1);
    assert_eq!((na.0 % 8., na.1 % 8.), (0., 0.));
    let gap = |p: At, q: At| (q.0 - p.0, q.1 - p.1);
    let (before, after) = (gap(a, b), gap(na, nb));
    assert!((before.0 - after.0).abs() < 1e-6 && (before.1 - after.1).abs() < 1e-6);
    assert_eq!(board.node("a").unwrap().x, Some(na.0));
    // Un tremblement de la main n'est pas un déplacement.
    let from = middle(&board, "d");
    assert_eq!(drag(&mut board, from, (from.0 + 2., from.1)), Ok(None));
    assert_eq!(board.node("d").unwrap().x, None);
}

#[test]
fn an_aborted_drag_changes_nothing() {
    let mut board = board();
    let (at, from) = (corner(&board, "a"), middle(&board, "a"));
    board.press(from, false, false);
    board.drag((from.0 + 100., from.1 + 100.));
    assert_ne!(corner(&board, "a"), at);
    assert!(board.abort());
    assert_eq!(corner(&board, "a"), at);
    assert_eq!(board.release(from), Ok(None));
}

#[test]
fn the_objective_card_moves_without_being_saved() {
    let mut board = board();
    let from = middle(&board, OBJECTIVE);
    let at = corner(&board, OBJECTIVE);
    assert_eq!(drag(&mut board, from, (from.0, from.1 + 80.)), Ok(None));
    assert!(corner(&board, OBJECTIVE).1 > at.1);
    assert!(matches!(board.reset_layout(), Some(Change::Positions(_))));
    assert_eq!(corner(&board, OBJECTIVE), at);
}

#[test]
fn links_are_drawn_from_the_handle_with_the_rules_of_the_core() {
    let mut board = board();
    // Hors de l'édition, la poignée n'existe pas.
    let from = handle(&board, "d");
    assert!(!matches!(board.hit(from), Hit::Handle(_)));
    board.set_editing(true);
    assert_eq!(board.hit(from), Hit::Handle("d".into()));
    let to = middle(&board, "c");
    assert_eq!(drag(&mut board, from, to), Ok(Some(Change::Structure)));
    assert_eq!(depends(&board, "c"), ["b", "d"]);
    // Boucle : refusée, et rien ne change.
    let (from, to) = (handle(&board, "c"), middle(&board, "a"));
    let refused = drag(&mut board, from, to).unwrap_err();
    assert!(matches!(
        refused,
        Refusal::Link {
            reason: LinkRefusal::Cycle,
            ..
        }
    ));
    assert!(depends(&board, "a").is_empty());
    // Dans le vide : rien.
    assert_eq!(drag(&mut board, from, (1., 1.)), Ok(None));
}

#[test]
fn a_link_is_selected_then_removed() {
    let mut board = board();
    board.set_editing(true);
    let link = board.links().iter().find(|l| l.to == "b").unwrap();
    let ends = link.ends;
    let at = ((ends.x1 + ends.x2) / 2., (ends.y1 + ends.y2) / 2.);
    let at = board.camera().unwrap().to_screen(at);
    assert_eq!(board.hit(at), Hit::Link("a".into(), "b".into()));
    click(&mut board, at, false);
    assert!(board.selected_link().is_some());
    assert_eq!(board.unlink(), Ok(Some(Change::Structure)));
    assert!(depends(&board, "b").is_empty());
    assert!(board.selected_link().is_none());
}

#[test]
fn nodes_are_added_copied_and_removed_without_moving_the_others() {
    let mut board = board();
    assert_eq!(
        board.add(NodeKind::Test, "Tests", ""),
        None,
        "pas en édition"
    );
    board.set_editing(true);
    let a = corner(&board, "a");
    assert!(board.add(NodeKind::Test, "Tests", "").is_some());
    assert_eq!(board.selected(), ["n1"]);
    assert_eq!(corner(&board, "a"), a);
    let first = corner(&board, "n1");
    board.add(NodeKind::Test, "Tests", "");
    assert_ne!(corner(&board, "n2"), first, "pas l'un sur l'autre");
    board.select(vec!["b".into()]);
    board.duplicate("(copie)");
    assert_eq!(board.selected(), ["n3"]);
    assert_eq!(board.node("n3").unwrap().title, "b (copie)");
    assert_eq!(depends(&board, "n3"), ["a"]);
    let removed = board.remove(&["a".into(), "n3".into()]);
    assert_eq!(removed, Ok(Some(Change::Structure)));
    assert!(board.node("a").is_none() && depends(&board, "b").is_empty());
}

#[test]
fn a_started_graph_is_protected() {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    planned.graph.status = GraphStatus::Paused;
    planned.graph.nodes[0].state = NodeState::Merged;
    planned.graph.nodes[1].state = NodeState::Blocked;
    let mut board = Board::new(planned);
    board.resize((1600., 900.));
    board.fit();
    board.set_editing(true);
    let progress = board.progress();
    assert_eq!(
        (progress.merged, progress.total, progress.blocked),
        (1, 4, 1)
    );
    assert_eq!(board.tab_state(), GraphTabState::Decision);
    assert_eq!(
        board.remove(&["d".into(), "a".into()]),
        Err(Refusal::Locked("a".into()))
    );
    assert!(board.node("d").is_some(), "tout ou rien");
    let (from, to) = (handle(&board, "d"), middle(&board, "a"));
    assert_eq!(drag(&mut board, from, to), Err(Refusal::Locked("a".into())));
    // Une autre instance pilote le projet : plus rien ne bouge.
    board.set_read_only(true);
    assert!(!board.editing() && !board.can_edit());
    let from = middle(&board, "d");
    assert_eq!(drag(&mut board, from, (from.0 + 90., from.1)), Ok(None));
    assert_eq!(board.reset_layout(), None);
}

/// Prêt, mais son fil est déjà lancé : le cœur refuserait la modification, elle n'est pas proposée.
#[test]
fn a_launched_node_is_not_edited() {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    planned.graph.status = GraphStatus::Paused;
    planned.graph.nodes[0].state = NodeState::Ready;
    planned.graph.nodes[3].state = NodeState::Ready;
    planned.graph.nodes[3].launched = true;
    let mut board = Board::new(planned);
    board.set_editing(true);
    assert!(board.node_editable("a") && !board.node_editable("d"));
    assert_eq!(
        board.remove(&["d".into()]),
        Err(Refusal::Locked("d".into()))
    );
    // Une modification affichée aussitôt ne fait pas oublier qu'il est lancé.
    assert!(board.remove(&["a".into()]).unwrap().is_some());
    assert!(!board.node_editable("d"));
}

/// Tel que relu du cœur.
fn copy(planned: &Planned) -> Planned {
    Planned {
        graph: planned.graph.clone(),
        errors: planned.errors.clone(),
        warnings: Vec::new(),
    }
}

/// Graphe en cours, « a » démarré, avec une copie de « d » en attente.
fn running_with_a_copy(root: &Path) -> (Board, Planned) {
    let mut running = planned(root);
    running.graph.status = GraphStatus::Running;
    running.graph.nodes[0].state = NodeState::Running;
    let mut board = Board::new(copy(&running));
    board.resize((1600., 900.));
    board.fit();
    board.set_editing(true);
    assert!(board.editing() && board.node_editable("d") && !board.node_editable("a"));
    board.select(vec!["d".into()]);
    assert!(board.duplicate("(copie)").is_some());
    assert!(board.unapplied());
    (board, running)
}

#[test]
fn edits_of_a_running_graph_wait_and_survive_a_reload() {
    let base = tempfile::tempdir().unwrap();
    let (mut board, mut server) = running_with_a_copy(base.path());
    board.remove(&["c".into()]).unwrap();
    // Le cœur avance : « b » démarre, « d » change ailleurs.
    server.graph.nodes[1].state = NodeState::Running;
    server.graph.nodes[3].task.title = "Ailleurs".into();
    board.apply(copy(&server));
    assert!(board.unapplied() && board.editing());
    assert_eq!(board.node("n1").unwrap().title, "d (copie)");
    assert!(board.node("c").is_none(), "toujours supprimé ici");
    assert_eq!(board.node("d").unwrap().title, "Ailleurs");
    assert_eq!(board.node("b").unwrap().state, NodeState::Running);
    assert!(board.saved().iter().any(|n| n.task.id == "c"));
    // Supprimé ici mais démarré depuis : il revient.
    server.graph.nodes[2].state = NodeState::Running;
    board.apply(server);
    assert!(board.node("c").is_some());
}

#[test]
fn discarding_returns_to_the_graph_of_the_core() {
    let base = tempfile::tempdir().unwrap();
    let (mut board, _) = running_with_a_copy(base.path());
    board.remove(&["c".into()]).unwrap();
    board.discard();
    assert!(!board.unapplied());
    assert!(board.node("n1").is_none() && board.node("c").is_some());
    assert_eq!(board.node("d").unwrap().x, None);
}

#[test]
fn copies_never_cover_another_card() {
    let mut board = board();
    board.set_editing(true);
    for _ in 0..3 {
        board.select(vec!["a".into(), "d".into()]);
        board.duplicate("(copie)");
    }
    assert_eq!(board.selected().len(), 2);
    let cards = board.cards();
    assert_eq!(cards.len(), 12);
    for (i, a) in cards.iter().enumerate() {
        for b in cards.iter().skip(i + 1) {
            let apart =
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(apart, "{a:?} {b:?}");
        }
    }
}

/// Un graphe placé à la main (`code` puis `rep`), et ce qu'IDEuh y ajoute, sans position : la
/// relecture de sécurité, la vérification finale, deux corrections de `rep`, une de la
/// vérification et un relais de `code`.
fn with_added_nodes(vertical: bool, positions: bool) -> Board {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    let model = planned.graph.nodes[0].clone();
    let node = |id: &str, kind: NodeKind, depends: &[&str]| {
        let mut node = model.clone();
        node.task = task(id, depends);
        node.task.kind = kind;
        (node.x, node.y) = (None, None);
        node
    };
    let mut nodes = vec![
        node("code", NodeKind::Agent, &[]),
        node(
            "rep",
            NodeKind::Review,
            &["code", "rep-correction-1", "rep-correction-2"],
        ),
        node("relecture-securite", NodeKind::Security, &["code"]),
        node(
            "verification-finale",
            NodeKind::Check,
            &[
                "rep",
                "relecture-securite",
                "verification-finale-correction-1",
            ],
        ),
        node("rep-correction-1", NodeKind::Agent, &[]),
        node("rep-correction-2", NodeKind::Agent, &[]),
        node("verification-finale-correction-1", NodeKind::Agent, &[]),
        node("code-palier-2", NodeKind::Agent, &["code"]),
    ];
    nodes.last_mut().unwrap().task.climb = Some(ideuh_core::orchestrator::Climb {
        rung: 1,
        from: "code".into(),
        reason: "vérifications".into(),
    });
    if positions {
        (nodes[0].x, nodes[0].y) = (Some(0.), Some(0.));
        let (x, y) = if vertical { (0., 160.) } else { (480., 0.) };
        (nodes[1].x, nodes[1].y) = (Some(x), Some(y));
    }
    planned.graph.nodes = nodes;
    let mut board = Board::new(copy(&planned));
    board.set_look(Look {
        vertical,
        ..Look::default()
    });
    // Le changement de sens a oublié les positions.
    board.apply(planned);
    board
}

fn assert_apart(board: &Board) {
    let cards = board.cards();
    for (i, a) in cards.iter().enumerate() {
        for b in cards.iter().skip(i + 1) {
            let apart =
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(apart, "{a:?} {b:?}");
        }
    }
}

#[test]
fn nodes_added_by_ideuh_follow_what_they_await_and_cover_nothing() {
    for vertical in [true, false] {
        let mut board = with_added_nodes(vertical, true);
        let check = |board: &Board| {
            assert_apart(board);
            let card = |id: &str| board.cards().iter().find(|c| c.id == id).unwrap();
            for card_of in board.cards() {
                let Some(node) = board.node(&card_of.id) else {
                    continue;
                };
                for dep in &node.depends {
                    let dep = card(dep);
                    let after = if vertical {
                        card_of.y >= dep.y + dep.h
                    } else {
                        card_of.x >= dep.x + dep.w
                    };
                    assert!(after, "{vertical} : {} avant {}", card_of.id, dep.id);
                }
            }
        };
        check(&board);
        // Les cartes placées par l'utilisateur ne bougent pas, les autres restent sans position.
        let rep = if vertical { (0., 160.) } else { (480., 0.) };
        assert_eq!(corner(&board, "code"), (0., 0.));
        assert_eq!(corner(&board, "rep"), rep);
        assert_eq!(board.node("relecture-securite").unwrap().x, None);

        // Cartes agrandies à la main : elles ne sont pas recouvertes non plus.
        board.resize_cards([
            ("code".to_string(), (400., 120.)),
            ("rep-correction-1".to_string(), (320., 120.)),
        ]);
        assert_apart(&board);
    }
}

#[test]
fn a_graph_without_positions_keeps_its_automatic_layout() {
    let board = with_added_nodes(false, false);
    let nodes = board.graph().nodes.iter().map(|n| LayoutInput {
        id: n.id.clone(),
        depends: n.depends.clone(),
        ..LayoutInput::default()
    });
    let auto = layout_graph(&nodes.collect::<Vec<_>>(), &LayoutOptions::default());
    // À partir de « code » : la largeur de l'objectif décale l'ensemble.
    let (from, start) = (corner(&board, "code"), &auto.nodes["code"]);
    for card in board.cards().iter().filter(|c| board.node(&c.id).is_some()) {
        let place = &auto.nodes[&card.id];
        let there = (card.x - from.0, card.y - from.1);
        assert!(
            near(there, (place.x - start.x, place.y - start.y)),
            "{}",
            card.id
        );
    }
}

#[test]
fn hidden_thumbnails_are_not_clickable() {
    let mut board = board();
    board.set_media(vec![media("a")]);
    board.zoom(1. / board.camera().unwrap().zoom, (0., 0.));
    let (x, y) = corner(&board, "a");
    let (left, top) = Board::thumb_at(board.body("a").1, 0);
    let thumb = (x + left + 10., y + top + 10.);
    let at = board.camera().unwrap().to_screen(thumb);
    assert_eq!(board.hit(at), Hit::Thumb("a".into(), 0));
    board.zoom(0.0001, (0., 0.));
    assert!(board.camera().unwrap().zoom < OVERVIEW_ZOOM);
    let at = board.camera().unwrap().to_screen(thumb);
    assert_eq!(board.hit(at), Hit::Card("a".into()));
}

#[test]
fn a_reload_keeps_the_view_and_what_still_exists() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path();
    let mut board = Board::new(planned(root));
    board.resize((1600., 900.));
    board.zoom(1.1, (10., 10.));
    let camera = board.camera();
    board.select(vec!["a".into(), "d".into()]);
    let mut fresh = planned(root);
    fresh.graph.nodes.retain(|n| n.id != "d");
    fresh.errors = vec!["t9 : titre vide".into(), "« a » : consigne vide".into()];
    board.apply(fresh);
    assert_eq!(board.selected(), ["a"]);
    assert_eq!(board.camera(), camera);
    assert!(board.is_invalid("a") && !board.is_invalid("b"));
}

#[test]
fn settings_and_names_only_change_when_different() {
    let mut board = board();
    assert!(!board.configure(|_| {}));
    let parallelism = board.graph().config.parallelism;
    assert!(board.configure(|config| config.parallelism = parallelism % 8 + 1));
    assert!(!board.rename(" Essai ", "Un objectif"));
    assert!(
        !board.rename("  ", "Un objectif"),
        "un titre vide est ignoré"
    );
    assert!(board.rename("Autre", "Un objectif"));
    assert_eq!(board.graph().title, "Autre");
}

#[test]
fn the_selected_cards_are_drawn_last_and_nodes_are_found_by_id() {
    let mut board = board();
    board.select(vec!["a".into(), "c".into()]);
    let ids: Vec<String> = board.cards().iter().map(|c| c.id.clone()).collect();
    let last = &ids[ids.len() - 2..];
    assert!(last.contains(&"a".to_string()) && last.contains(&"c".to_string()));
    assert_eq!(board.node("b").map(|n| n.id.as_str()), Some("b"));
    assert!(board.node("absent").is_none());
}

#[test]
fn a_node_is_changed_by_the_form_and_an_unsaved_one_is_not_counted() {
    let mut board = board();
    let rename = |board: &mut Board, title: &str| {
        let title = title.to_string();
        board.update_node("a", |node| node.task.title = title)
    };
    // Hors de l'édition, rien ne change.
    assert_eq!(rename(&mut board, "Autre"), Ok(None));
    board.set_editing(true);
    assert_eq!(rename(&mut board, "a"), Ok(None));
    let place = corner(&board, "a");
    assert_eq!(rename(&mut board, "Autre"), Ok(Some(Change::Structure)));
    assert_eq!(board.node("a").unwrap().title, "Autre");
    assert_eq!(corner(&board, "a"), place);

    board.add(NodeKind::Check, "Nouveau", "").unwrap();
    assert!(board.node("n1").is_some() && !board.known("n1") && board.known("a"));
    assert_eq!(board.progress().total, 4);
}

/// Un graphe dont « d » modifie des fichiers que « a » lit.
pub fn sharing(root: &Path) -> Planned {
    let mut planned = planned(root);
    let lock = |mode| Lock {
        pattern: "src/ui/**".into(),
        mode,
    };
    for node in &mut planned.graph.nodes {
        match node.id.as_str() {
            "a" => node.task.locks = vec![lock(LockMode::Shared)],
            "d" => node.task.locks = vec![lock(LockMode::Exclusive)],
            _ => {}
        }
    }
    planned
}

#[test]
fn a_card_is_unfolded_by_its_chevron_and_resized_by_its_corner() {
    let mut board = board();
    let card = |board: &Board| board.cards().iter().find(|c| c.id == "a").unwrap().clone();
    let screen = |board: &Board, at: At| board.camera().unwrap().to_screen(at);
    let seen = board.view_revision();

    let a = card(&board);
    let (x, y) = board.fold_at(&a);
    let chevron = (x + FOLD_SIDE / 2., y + FOLD_SIDE / 2.);
    let at = screen(&board, chevron);
    assert_eq!(board.hit(at), Hit::Fold("a".into()));
    click(&mut board, at, false);
    assert!(board.is_open("a"));
    assert_eq!(board.body("a").1, NODE_H_OPEN);
    assert!(board.view_revision() > seen);

    let a = card(&board);
    let corner = (a.x + a.w - 3., a.y + a.h - 3.);
    let (from, to) = (
        screen(&board, corner),
        screen(&board, (corner.0 + 80., corner.1 + 40.)),
    );
    assert_eq!(board.hit(from), Hit::Grip("a".into()));
    assert_eq!(drag(&mut board, from, to), Ok(None), "rien pour le cœur");
    let b = card(&board);
    assert_eq!((b.x, b.y), (a.x, a.y));
    assert!((b.w - a.w - 80.).abs() <= 8. && (b.h - a.h - 40.).abs() <= 8.);

    // Abandonné en route : la taille revient.
    let from = screen(&board, (b.x + b.w - 3., b.y + b.h - 3.));
    board.press(from, false, false);
    board.drag((from.0 + 90., from.1 + 90.));
    assert_ne!(card(&board), b);
    assert!(board.abort());
    assert_eq!(card(&board), b);
}

#[test]
fn the_graph_turns_from_top_to_bottom() {
    let mut board = board();
    let turned = Look {
        vertical: true,
        ..board.look()
    };
    assert!(matches!(board.set_look(turned), Some(Change::Positions(_))));
    let (a, b) = (corner(&board, "a"), corner(&board, "b"));
    assert!(b.1 > a.1 + NODE_H, "{a:?} {b:?}");
    // La poignée passe du côté d'où partent les liens.
    board.set_editing(true);
    let below = (a.0 + NODE_W / 2., a.1 + NODE_H);
    let below = board.camera().unwrap().to_screen(below);
    assert_eq!(board.hit(below), Hit::Handle("a".into()));

    // La forme des liens et l'espacement ne touchent pas au graphe.
    let wide = Look {
        wide: true,
        step: true,
        ..turned
    };
    assert_eq!(board.set_look(wide), None);
    assert!(corner(&board, "b").1 - corner(&board, "a").1 > b.1 - a.1);
    // Dans une autre instance, le sens ne change pas : il déplacerait les nœuds.
    board.set_read_only(true);
    assert_eq!(board.set_look(Look::default()), None);
    assert!(board.look().vertical);
}

#[test]
fn nodes_sharing_files_are_linked_until_hidden() {
    let base = tempfile::tempdir().unwrap();
    let mut board = Board::new(sharing(base.path()));
    board.resize((1600., 900.));
    board.fit();
    let [arc] = board.arcs() else {
        panic!("un seul lien : {:?}", board.arcs())
    };
    assert_eq!((arc.link.a.as_str(), arc.link.b.as_str()), ("a", "d"));
    assert_eq!((arc.link.writer, arc.label.as_str()), (Writer::B, "ui"));
    let label = (arc.at.0 + 2., arc.at.1 + 2.);
    let at = board.camera().unwrap().to_screen(label);
    assert!(board.arc_at(at).is_some() || board.hit(at) != Hit::Nothing);

    let hidden = Look {
        files: false,
        ..board.look()
    };
    assert_eq!(board.set_look(hidden), None);
    assert!(board.arcs().is_empty() && board.shares_files());
}

#[test]
fn a_saved_view_comes_back_only_on_its_graph() {
    let base = tempfile::tempdir().unwrap();
    let planned = planned(base.path());
    let mut board = Board::new(copy(&planned));
    board.resize((1600., 900.));
    board.set_look(Look {
        vertical: true,
        ..board.look()
    });
    board.toggle_fold("b");
    board.resize_cards([("c".to_string(), (300., 120.))]);
    board.zoom(0.8, (30., 40.));
    let saved = board.saved_view();

    let mut again = Board::new(copy(&planned));
    again.restore(saved.clone());
    again.resize((1600., 900.));
    assert_eq!(again.saved_view(), saved);
    assert_eq!(again.camera(), board.camera());
    assert!(again.is_open("b"));

    // Un autre graphe qui a repris ce numéro.
    let mut other = Board::new(copy(&planned));
    let mut stale = saved.clone();
    stale.created_at += 1;
    other.restore(stale);
    assert_eq!(other.look(), Look::default());

    // Dans un canevas d'une autre taille, son milieu reste au milieu.
    let mut narrow = Board::new(copy(&planned));
    narrow.restore(saved.clone());
    narrow.resize((1000., 900.));
    assert!(near(center(&narrow), center(&again)));

    // Une caméra qui ne montre plus rien est oubliée.
    let mut lost = saved;
    lost.camera.as_mut().unwrap().x = 1e7;
    let mut board = Board::new(planned);
    board.restore(lost);
    board.resize((1600., 900.));
    assert!(board.camera().unwrap().x < 1e4);
}

/// Glisse une carte jusqu'à ce que son milieu soit en `to`, dans le monde.
fn carry(board: &mut Board, id: &str, to: At) {
    let from = middle(board, id);
    let to = board.camera().unwrap().to_screen(to);
    board.press(from, false, false);
    assert!(board.drag(to));
}

/// Milieu d'un lien, dans le monde.
fn halfway(board: &Board, from: &str, to: &str) -> At {
    let mut links = board.links().iter();
    let ends = links.find(|l| l.from == from && l.to == to).unwrap().ends;
    ((ends.x1 + ends.x2) / 2., (ends.y1 + ends.y2) / 2.)
}

fn waits_for(board: &Board, id: &str) -> Vec<String> {
    board.node(id).unwrap().depends.clone()
}

#[test]
fn a_card_dropped_on_a_link_is_inserted_there() {
    // Hors de l'édition, la carte ne fait que se déplacer.
    let mut board = board();
    let at = halfway(&board, "a", "b");
    carry(&mut board, "d", at);
    assert_eq!(board.insertion(), None);
    board.abort();

    board.set_editing(true);
    carry(&mut board, "d", at);
    assert_eq!(board.insertion(), Some(&("a".into(), "b".into())));
    // Abandonné : rien ne change.
    assert!(board.abort());
    assert_eq!(board.insertion(), None);
    assert_eq!(waits_for(&board, "b"), ["a"]);

    carry(&mut board, "d", at);
    let screen = board.camera().unwrap().to_screen(at);
    assert_eq!(board.release(screen), Ok(Some(Change::Structure)));
    assert_eq!(waits_for(&board, "d"), ["a"]);
    assert_eq!(waits_for(&board, "b"), ["d"]);

    // Elle a maintenant des liens : la ranger sur un autre n'y change rien.
    let at = halfway(&board, "b", "c");
    carry(&mut board, "d", at);
    assert_eq!(board.insertion(), None);
}

#[test]
fn a_card_goes_just_before_the_merge() {
    let mut board = board();
    board.set_editing(true);
    let at = halfway(&board, "c", MERGE);
    carry(&mut board, "d", at);
    assert_eq!(board.insertion(), Some(&("c".into(), MERGE.into())));
    let at = board.camera().unwrap().to_screen(at);
    board.release(at).unwrap();
    assert_eq!(waits_for(&board, "d"), ["c"]);
    let last = |l: &&super::state::Link| l.to == MERGE;
    let last: Vec<&str> = board
        .links()
        .iter()
        .filter(last)
        .map(|l| &*l.from)
        .collect();
    assert_eq!(last, ["d"]);
}

#[test]
fn a_node_is_added_in_the_selected_link() {
    let mut board = board();
    board.set_editing(true);
    let at = halfway(&board, "c", MERGE);
    let at = board.camera().unwrap().to_screen(at);
    click(&mut board, at, false);
    assert_eq!(board.selected_link(), Some(&("c".into(), MERGE.into())));
    // Ce lien suit des autres : il ne se retire pas.
    assert_eq!(board.removable_link(), None);
    assert_eq!(board.unlink(), Ok(None));
    board.add(NodeKind::Notify, "Prévenir", "").unwrap();
    let id = board.selected()[0].clone();
    assert_eq!(waits_for(&board, &id), ["c"]);
}

#[test]
fn a_link_is_drawn_backwards_from_the_entry() {
    let mut board = board();
    board.set_editing(true);
    let entry = |board: &Board, id: &str| {
        let (x, y) = corner(board, id);
        board.camera().unwrap().to_screen((x, y + NODE_H / 2.))
    };
    let from = entry(&board, "d");
    assert_eq!(board.hit(from), Hit::Entry("d".into()));
    let to = middle(&board, "c");
    board.press(from, false, false);
    board.drag(to);
    assert_eq!(board.release(to), Ok(Some(Change::Structure)));
    assert_eq!(waits_for(&board, "d"), ["c"]);

    // Jusqu'à l'objectif : le nœud repart du début.
    let (from, to) = (entry(&board, "d"), board.cards());
    let goal = to.iter().find(|c| c.id == OBJECTIVE).unwrap();
    let to = (goal.x + goal.w / 2., goal.y + goal.h / 2.);
    let to = board.camera().unwrap().to_screen(to);
    board.press(from, false, false);
    board.drag(to);
    assert_eq!(board.release(to), Ok(Some(Change::Structure)));
    assert!(waits_for(&board, "d").is_empty());
}

/// a -> b -> c, d seul, et une extinction après la fusion.
fn with_shutdown() -> Board {
    let mut board = board();
    board.set_editing(true);
    board.add(NodeKind::Shutdown, "Extinction", "").unwrap();
    board.fit();
    board
}

fn after_merge(board: &Board) -> bool {
    board.node("n1").unwrap().power_off.after_merge
}

fn drawn(board: &Board, from: &str, to: &str) -> bool {
    board.links().iter().any(|l| l.from == from && l.to == to)
}

fn entry_of(board: &Board, id: &str) -> At {
    let (x, y) = corner(board, id);
    board.camera().unwrap().to_screen((x, y + NODE_H / 2.))
}

fn merge_handle(board: &Board) -> At {
    let card = board.cards().iter().find(|c| c.id == MERGE).unwrap();
    board.camera().unwrap().to_screen(board.handle_at(card))
}

#[test]
fn a_shutdown_is_added_just_after_the_merge() {
    let mut board = board();
    board.set_editing(true);
    assert!(!board.has_exit(MERGE));
    let a = corner(&board, "a");
    board.add(NodeKind::Shutdown, "Extinction", "").unwrap();
    assert_eq!(board.selected(), ["n1"]);
    assert!(after_merge(&board) && drawn(&board, MERGE, "n1"));
    assert_eq!(corner(&board, "a"), a);
    let merge = board.cards().iter().find(|c| c.id == MERGE).unwrap();
    assert!(corner(&board, "n1").0 >= merge.x + merge.w);
    assert!(board.has_exit(MERGE) && !board.has_exit("n1"));
    // La suivante se range à côté.
    board.add(NodeKind::Shutdown, "Extinction", "").unwrap();
    assert!(corner(&board, "n2").1 >= corner(&board, "n1").1 + NODE_H);

    // Graphe vertical : en dessous.
    let mut board = self::board();
    let vertical = Look {
        vertical: true,
        ..board.look()
    };
    board.set_look(vertical);
    board.set_editing(true);
    board.add(NodeKind::Shutdown, "Extinction", "").unwrap();
    let merge = board.cards().iter().find(|c| c.id == MERGE).unwrap();
    assert!(corner(&board, "n1").1 >= merge.y + merge.h);
}

#[test]
fn the_merge_link_of_a_shutdown_is_removed_then_drawn_again() {
    let mut board = with_shutdown();
    let at = halfway(&board, MERGE, "n1");
    let at = board.camera().unwrap().to_screen(at);
    click(&mut board, at, false);
    assert!(board.removable_link().is_some());
    assert_eq!(board.unlink(), Ok(Some(Change::Structure)));
    assert!(!after_merge(&board) && !drawn(&board, MERGE, "n1"));

    board.fit();
    let from = merge_handle(&board);
    assert_eq!(board.hit(from), Hit::Handle(MERGE.into()));
    let to = middle(&board, "n1");
    assert_eq!(drag(&mut board, from, to), Ok(Some(Change::Structure)));
    assert!(after_merge(&board) && drawn(&board, MERGE, "n1"));

    // Vers un nœud ordinaire : refusé.
    board.fit();
    let (from, to) = (merge_handle(&board), middle(&board, "d"));
    assert!(matches!(
        drag(&mut board, from, to),
        Err(Refusal::Link {
            reason: LinkRefusal::AfterMerge,
            ..
        })
    ));
}

#[test]
fn the_entry_of_a_shutdown_is_drawn_to_the_merge() {
    let mut board = with_shutdown();
    let (from, to) = (entry_of(&board, "n1"), middle(&board, "d"));
    assert_eq!(drag(&mut board, from, to), Ok(Some(Change::Structure)));
    assert_eq!(waits_for(&board, "n1"), ["d"]);
    board.fit();
    let card = board.cards().iter().find(|c| c.id == MERGE).unwrap();
    let to = (card.x + card.w / 2., card.y + card.h / 2.);
    let to = board.camera().unwrap().to_screen(to);
    let from = entry_of(&board, "n1");
    // Déjà après la fusion : la tirer jusqu'à elle ne laisse que ce lien.
    assert_eq!(drag(&mut board, from, to), Ok(Some(Change::Structure)));
    assert!(after_merge(&board) && waits_for(&board, "n1").is_empty());
}

#[test]
fn insertion_ignores_shutdowns_and_the_links_of_the_merge() {
    let mut board = with_shutdown();
    // Une carte seule, tenue sur le lien de la fusion.
    let at = halfway(&board, MERGE, "n1");
    carry(&mut board, "d", at);
    assert_eq!(board.insertion(), None);
    board.abort();
    // Une extinction tenue sur un lien ordinaire.
    let at = halfway(&board, "a", "b");
    carry(&mut board, "n1", at);
    assert_eq!(board.insertion(), None);
    board.abort();
    // Ajouter avec le lien de la fusion sélectionné ne s'y intercale pas.
    let at = halfway(&board, MERGE, "n1");
    let at = board.camera().unwrap().to_screen(at);
    click(&mut board, at, false);
    assert!(board.selected_link().is_some());
    board.add(NodeKind::Notify, "Prévenir", "").unwrap();
    assert!(waits_for(&board, "n2").is_empty() && after_merge(&board));
}

#[test]
fn progress_ignores_shutdowns() {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    planned.graph.nodes[3].task.kind = NodeKind::Shutdown;
    planned.graph.nodes[3].state = NodeState::Merged;
    let progress = Board::new(planned).progress();
    assert_eq!((progress.merged, progress.total), (0, 3));
}

/// Aucune carte n'en recouvre une autre.
fn apart(board: &Board) {
    let cards = board.cards();
    for (i, a) in cards.iter().enumerate() {
        for b in cards.iter().skip(i + 1) {
            let apart =
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(apart, "{a:?} {b:?}");
        }
    }
}

/// Glisse « d » sur le lien et la lâche.
fn drop_on(board: &mut Board, from: &str, to: &str) {
    let at = halfway(board, from, to);
    carry(board, "d", at);
    assert_eq!(board.insertion(), Some(&(from.into(), to.into())));
    let at = board.camera().unwrap().to_screen(at);
    assert_eq!(board.release(at), Ok(Some(Change::Structure)));
}

/// `b` suit `a` sur la même ligne, avec l'écart du graphe.
fn follows(board: &Board, a: &str, b: &str) {
    let ((ax, ay), (bx, by)) = (corner(board, a), corner(board, b));
    let w = board.body(a).0;
    assert!(near((bx, by), (ax + w + 72., ay)), "{a} {b}");
}

/// `b` vient après `a`, à l'écart du graphe, sans changer de hauteur.
fn ahead(board: &Board, a: &str, b: &str) {
    let gap = corner(board, b).0 - corner(board, a).0 - board.body(a).0;
    assert!((gap - 72.).abs() < 1e-6, "{a} {b} {gap}");
}

#[test]
fn an_inserted_card_is_given_room() {
    let mut board = board();
    board.set_editing(true);
    let a = corner(&board, "a");
    let gap = corner(&board, "c").0 - corner(&board, "b").0;
    drop_on(&mut board, "a", "b");
    assert_eq!(corner(&board, "a"), a);
    follows(&board, "a", "d");
    ahead(&board, "d", "b");
    let after = corner(&board, "c").0 - corner(&board, "b").0;
    assert!((after - gap).abs() < 1e-6, "la suite recule d'autant");
    apart(&board);
}

#[test]
fn a_card_inserted_before_the_merge_shifts_nothing() {
    let mut board = board();
    board.set_editing(true);
    let places = |board: &Board| ["a", "b", "c"].map(|id| corner(board, id));
    let before = places(&board);
    drop_on(&mut board, "c", MERGE);
    assert_eq!(places(&board), before);
    follows(&board, "c", "d");
    assert!(corner(&board, MERGE).0 > corner(&board, "d").0 + NODE_W);
    apart(&board);

    // Une fusion placée à la main que la carte dépasserait la suit de nouveau.
    let mut board = self::board();
    board.set_editing(true);
    let from = middle(&board, MERGE);
    drag(&mut board, from, (from.0 + 30., from.1)).unwrap();
    drop_on(&mut board, "c", MERGE);
    assert!(corner(&board, MERGE).0 > corner(&board, "d").0 + NODE_W);
    apart(&board);
}

#[test]
fn a_card_inserted_after_the_objective_takes_the_start() {
    let mut board = board();
    board.set_editing(true);
    let a = corner(&board, "a");
    drop_on(&mut board, OBJECTIVE, "a");
    assert_eq!(corner(&board, "d"), a);
    follows(&board, "d", "a");
    ahead(&board, "a", "b");
    apart(&board);
}

#[test]
fn room_is_made_downwards_in_a_vertical_graph() {
    let mut board = board();
    let vertical = Look {
        vertical: true,
        ..board.look()
    };
    board.set_look(vertical);
    board.set_editing(true);
    board.fit();
    drop_on(&mut board, "a", "b");
    let (a, d, b) = (
        corner(&board, "a"),
        corner(&board, "d"),
        corner(&board, "b"),
    );
    assert!(near(d, (a.0, a.1 + NODE_H + 56.)), "{a:?} {d:?}");
    assert!((b.1 - d.1 - NODE_H - 56.).abs() < 1e-6, "{d:?} {b:?}");
    apart(&board);
}

/// a -> b -> c, d seul, et « e », branche parallèle de b, à la hauteur de a.
fn forked() -> Board {
    let base = tempfile::tempdir().unwrap();
    let mut planned = planned(base.path());
    let mut e = planned.graph.nodes[1].clone();
    e.task.id = "e".into();
    planned.graph.nodes.push(e);
    let places = [(0., 0.), (308., 120.), (616., 120.), (0., 400.), (308., 0.)];
    for (node, (x, y)) in planned.graph.nodes.iter_mut().zip(places) {
        (node.x, node.y) = (Some(x), Some(y));
    }
    let mut board = Board::new(planned);
    board.resize((1600., 900.));
    board.fit();
    board.set_editing(true);
    board
}

#[test]
fn a_parallel_branch_makes_way() {
    let mut board = forked();
    drop_on(&mut board, "a", "b");
    follows(&board, "a", "d");
    assert_eq!(corner(&board, "b"), (616., 120.), "à sa hauteur");
    assert_eq!(corner(&board, "c"), (924., 120.));
    assert!(corner(&board, "e").1 >= corner(&board, "d").1 + NODE_H);
    apart(&board);
}

#[test]
fn cards_dragged_together_keep_their_places() {
    let mut board = board();
    board.set_editing(true);
    board.add(NodeKind::Test, "Tests", "").unwrap();
    board.fit();
    // « n1 » sous « d », loin des liens.
    let (x, y) = corner(&board, "d");
    carry(&mut board, "n1", (x + NODE_W / 2., y + 2.5 * NODE_H));
    let at = board.camera().unwrap().to_screen((x, y));
    board.release(at).unwrap();
    board.fit();
    let offset = |board: &Board| {
        let (d, n) = (corner(board, "d"), corner(board, "n1"));
        (n.0 - d.0, n.1 - d.1)
    };
    let before = offset(&board);
    board.select(vec!["d".into(), "n1".into()]);
    drop_on(&mut board, "a", "b");
    assert!(near(offset(&board), before));
    assert_eq!(waits_for(&board, "b"), ["d"]);
    assert!(waits_for(&board, "n1").is_empty());
    apart(&board);
}

#[test]
fn a_node_added_in_a_link_is_given_room_too() {
    let mut board = board();
    board.set_editing(true);
    let at = halfway(&board, "a", "b");
    let at = board.camera().unwrap().to_screen(at);
    click(&mut board, at, false);
    board.add(NodeKind::Test, "Tests", "").unwrap();
    follows(&board, "a", "n1");
    ahead(&board, "n1", "b");
    apart(&board);
    assert_eq!(board.undo(), Ok(Some(Change::Structure)));
    assert!(board.node("n1").is_none());
    assert_eq!(waits_for(&board, "b"), ["a"]);
}

#[test]
fn an_insertion_is_undone_in_one_step() {
    let mut board = board();
    board.set_editing(true);
    let places = |board: &Board| ["a", "b", "c", "d", MERGE].map(|id| corner(board, id));
    let before = places(&board);
    drop_on(&mut board, "a", "b");
    assert_eq!(board.undo(), Ok(Some(Change::Structure)));
    assert_eq!(places(&board), before);
    assert_eq!(waits_for(&board, "b"), ["a"]);
    assert!(waits_for(&board, "d").is_empty());
    assert_eq!(board.undo(), Ok(None), "une seule étape");

    // Autre chose a changé depuis : rien n'est repris.
    board.fit();
    drop_on(&mut board, "a", "b");
    let title = |n: &mut ideuh_core::graph_model::edit::EditNode| n.task.title = "Autre".into();
    board.update_node("a", title).unwrap();
    assert_eq!(board.undo(), Ok(None));
    assert_eq!(waits_for(&board, "b"), ["d"]);
}

/// Vérifications et relecture de sécurité : enregistrées, relues, et la sécurité décochée d'office.
#[test]
fn verification_settings_are_saved_and_read_back() {
    let base = tempfile::tempdir().unwrap();
    // Un nouveau graphe : vérifications à la fin, sécurité décochée.
    let defaults = GraphConfig::defaults();
    assert_eq!(defaults.verify, VerifyMode::Final);
    assert!(!defaults.security_review);

    let mut board = Board::new(planned(base.path()));
    assert!(board.configure(|c| {
        c.verify = VerifyMode::Each;
        c.security_review = true;
    }));
    // Ce qui part dans la base du graphe, puis ce qu'on en relit.
    let saved = serde_json::to_string(&board.graph().config).unwrap();
    let read: GraphConfig = serde_json::from_str(&saved).unwrap();
    assert_eq!(read.verify, VerifyMode::Each);
    assert!(read.security_review);
    // Un réglage déjà appliqué ne change rien.
    assert!(!board.configure(|c| c.security_review = true));
}

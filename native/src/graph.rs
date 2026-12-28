//! Volet Graphe : canevas de 200 nœuds avec défilement et zoom.
//!
//! Le canevas est un seul élément peint à la main (voir `paint`) : pas d'arbre d'éléments par
//! carte, et rien n'est envoyé au GPU pour ce qui sort du volet. Gestes : glisser le fond pour
//! défiler, molette pour zoomer autour du pointeur, clic pour sélectionner, glisser une carte
//! pour la déplacer, F pour tout cadrer.

mod bench;
mod model;
mod paint;
mod thumbs;

use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle,
    HitboxBehavior, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent,
    Styled, Window, canvas, div, point, px,
};

use crate::shell::Pane;
use model::{Graph, NODE_W};

pub const BENCH_OPTION: &str = "--bench-graph";

const ZOOM_MIN: f32 = 0.1;
const ZOOM_MAX: f32 = 2.;
/// Facteur de zoom par pixel de molette (un cran : environ 13 %).
const ZOOM_SPEED: f32 = 0.002;
/// Déplacement, en pixels, au-delà duquel un appui sur une carte la déplace.
const DRAG_THRESHOLD: f32 = 3.;

/// Vrai si le banc de mesure est demandé : la coquille ouvre alors directement ce volet.
pub fn requested() -> bool {
    std::env::args().skip(1).any(|arg| arg == BENCH_OPTION)
}

/// Position et zoom de la vue : écran = origine du volet + (x, y) + monde * zoom.
#[derive(Clone, Copy)]
pub struct Camera {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Camera {
    fn to_screen(self, x: f32, y: f32, bounds: Bounds<Pixels>) -> Point<Pixels> {
        bounds.origin + point(px(self.x + x * self.zoom), px(self.y + y * self.zoom))
    }

    /// `at` est relatif au coin haut gauche du volet.
    fn to_world(self, at: (f32, f32)) -> (f32, f32) {
        ((at.0 - self.x) / self.zoom, (at.1 - self.y) / self.zoom)
    }

    /// Zoom qui laisse immobile le point `at` du volet.
    fn zoomed(self, factor: f32, at: (f32, f32)) -> Camera {
        let zoom = (self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        let (x, y) = self.to_world(at);
        Camera {
            x: at.0 - x * zoom,
            y: at.1 - y * zoom,
            zoom,
        }
    }
}

enum Drag {
    /// Défilement : position du pointeur au dernier mouvement.
    Pan { last: (f32, f32), moved: bool },
    Card {
        id: usize,
        from: (f32, f32),
        /// Écart entre le pointeur et le coin de la carte, en unités du monde.
        grip: (f32, f32),
        moved: bool,
    },
}

/// Construit le volet. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(_window: &mut Window, cx: &mut App) -> Pane {
    let focus = cx.focus_handle();
    let view = cx.new(|_| {
        let graph = Graph::generate();
        GraphView {
            focus: focus.clone(),
            thumbs: vec![None; graph.image_count],
            order: (0..graph.nodes.len()).collect(),
            graph,
            camera: None,
            bounds: Bounds::default(),
            selected: None,
            drag: None,
            loading: Loading::NotStarted,
            show_images: true,
            bench: requested().then(bench::Bench::default),
        }
    });
    Pane {
        view: view.into(),
        focus,
    }
}

#[derive(PartialEq)]
enum Loading {
    NotStarted,
    Running,
    Done,
}

struct GraphView {
    focus: FocusHandle,
    graph: Graph,
    /// Ordre de dessin des cartes : une carte attrapée passe au-dessus.
    order: Vec<usize>,
    /// Cadrée sur tout le graphe à la première image, quand la taille du volet est connue.
    camera: Option<Camera>,
    bounds: Bounds<Pixels>,
    selected: Option<usize>,
    drag: Option<Drag>,
    /// Cache des vignettes : chaque image est décodée et réduite une seule fois.
    thumbs: Vec<Option<Arc<RenderImage>>>,
    loading: Loading,
    show_images: bool,
    bench: Option<bench::Bench>,
}

impl GraphView {
    /// Lancé au premier affichage du volet, pour ne rien coûter au démarrage de l'application.
    fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        self.loading = Loading::Running;
        let started = Instant::now();
        let directory = thumbs::directory();
        let count = self.thumbs.len();
        let next = Arc::new(AtomicUsize::new(0));
        let (sender, results) = smol::channel::unbounded();
        let workers: Vec<_> = (0..thumbs::WORKERS)
            .map(|_| {
                let (directory, next, sender) = (directory.clone(), next.clone(), sender.clone());
                cx.background_executor().spawn(async move {
                    let mut loader = thumbs::Loader::default();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        // La réception fermée signifie que la vue a disparu.
                        if index >= count
                            || sender
                                .try_send((index, loader.load(&directory, index)))
                                .is_err()
                        {
                            break;
                        }
                    }
                })
            })
            .collect();
        drop(sender);
        cx.spawn(async move |this, cx| {
            let mut refreshed = Instant::now();
            let mut failed = 0;
            while let Ok((index, result)) = results.recv().await {
                let alive = this.update(cx, |view, cx| {
                    match result {
                        Ok(thumb) => view.thumbs[index] = Some(thumb),
                        Err(error) => {
                            failed += 1;
                            eprintln!("graphe : vignette {index} : {error:#}");
                        }
                    }
                    if refreshed.elapsed() > Duration::from_millis(100) {
                        refreshed = Instant::now();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            // Les tampons des fils sont libérés avant de rendre la mémoire.
            for worker in workers {
                worker.await;
            }
            cx.background_executor()
                .spawn(async { thumbs::release_memory() })
                .await;
            // La vue peut avoir disparu : il n'y a alors plus rien à faire.
            let _ = this.update(cx, |view, cx| {
                view.loading = Loading::Done;
                if view.bench.is_some() {
                    let mut stdout = std::io::stdout();
                    let _ = writeln!(
                        stdout,
                        "bench_graph : noeuds={} aretes={} noeuds_a_images={} vignettes={} echecs={failed} chargement_ms={:.0}",
                        view.graph.nodes.len(),
                        view.graph.edges.len(),
                        view.graph.nodes.iter().filter(|n| !n.images.is_empty()).count(),
                        view.thumbs.len(),
                        started.elapsed().as_secs_f64() * 1000.,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Centre et étendue du graphe : `[cx, cy, largeur, hauteur]`.
    fn world(&self) -> [f32; 4] {
        let mut min = (f32::MAX, f32::MAX);
        let mut max = (f32::MIN, f32::MIN);
        for node in &self.graph.nodes {
            min = (min.0.min(node.x), min.1.min(node.y));
            max = (
                max.0.max(node.x + NODE_W),
                max.1.max(node.y + node.height()),
            );
        }
        [
            (min.0 + max.0) / 2.,
            (min.1 + max.1) / 2.,
            max.0 - min.0,
            max.1 - min.1,
        ]
    }

    /// Vue qui montre tout le graphe.
    fn overview(&self) -> Camera {
        let [x, y, width, height] = self.world();
        let (w, h) = (
            f32::from(self.bounds.size.width),
            f32::from(self.bounds.size.height),
        );
        let zoom = ((w - 40.) / width)
            .min((h - 40.) / height)
            .clamp(ZOOM_MIN, 1.);
        Camera {
            x: w / 2. - x * zoom,
            y: h / 2. - y * zoom,
            zoom,
        }
    }

    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let at = position - self.bounds.origin;
        (f32::from(at.x), f32::from(at.y))
    }

    /// Carte sous le pointeur, la plus haute d'abord.
    fn card_at(&self, x: f32, y: f32) -> Option<usize> {
        self.order.iter().rev().copied().find(|&id| {
            let node = &self.graph.nodes[id];
            x >= node.x && x <= node.x + NODE_W && y >= node.y && y <= node.y + node.height()
        })
    }

    fn mouse_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(camera) = self.camera else { return };
        let from = self.local(position);
        let (x, y) = camera.to_world(from);
        self.drag = Some(match self.card_at(x, y) {
            Some(id) => {
                self.selected = Some(id);
                self.order.retain(|&other| other != id);
                self.order.push(id);
                let node = &self.graph.nodes[id];
                Drag::Card {
                    id,
                    from,
                    grip: (x - node.x, y - node.y),
                    moved: false,
                }
            }
            None => Drag::Pan {
                last: from,
                moved: false,
            },
        });
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        // Bouton relâché hors de la fenêtre : le geste est fini.
        if !event.dragging() {
            if self.drag.take().is_some() {
                cx.notify();
            }
            return;
        }
        let at = self.local(event.position);
        let Some(camera) = &mut self.camera else {
            return;
        };
        match &mut self.drag {
            Some(Drag::Pan { last, moved }) => {
                *moved |= at != *last;
                camera.x += at.0 - last.0;
                camera.y += at.1 - last.1;
                *last = at;
            }
            Some(Drag::Card {
                id,
                from,
                grip,
                moved,
            }) => {
                *moved |= (at.0 - from.0).hypot(at.1 - from.1) > DRAG_THRESHOLD;
                if !*moved {
                    return;
                }
                let (x, y) = camera.to_world(at);
                let node = &mut self.graph.nodes[*id];
                node.x = x - grip.0;
                node.y = y - grip.1;
            }
            None => return,
        }
        cx.notify();
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        // Un clic sur le fond, sans glisser, désélectionne.
        if let Some(Drag::Pan { moved: false, .. }) = self.drag.take() {
            self.selected = None;
        }
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
        let at = self.local(event.position);
        if let Some(camera) = self.camera {
            self.camera = Some(camera.zoomed((delta * ZOOM_SPEED).exp(), at));
            cx.notify();
        }
    }

    /// Prépare l'image : cadrage initial et, pendant une mesure, mouvement de la caméra.
    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.camera.is_none() {
            self.camera = Some(self.overview());
        }
        if self.bench.is_none() || self.loading != Loading::Done {
            return;
        }
        let overview = self.overview();
        let size = (
            f32::from(self.bounds.size.width),
            f32::from(self.bounds.size.height),
        );
        let world = self.world();
        let Some(bench) = &mut self.bench else { return };
        match bench.step(overview, size, world) {
            bench::Step::Frame(camera, show_images) => {
                self.camera = Some(camera);
                self.show_images = show_images;
                window.request_animation_frame();
            }
            bench::Step::Done => {
                let mut stdout = std::io::stdout();
                let _ = write!(stdout, "{}", bench.report());
                let _ = stdout.flush();
                self.bench = None;
                cx.defer(|cx| cx.quit());
            }
        }
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let began = Instant::now();
        let Some(camera) = self.camera else { return };
        let drawn = paint::paint(
            &paint::Scene {
                graph: &self.graph,
                order: &self.order,
                camera,
                selected: self.selected,
                thumbs: &self.thumbs,
                show_images: self.show_images,
            },
            bounds,
            window,
            cx,
        );
        if self.loading == Loading::Done
            && let Some(bench) = &mut self.bench
        {
            bench.record(began, drawn);
        }
    }
}

/// Branche la souris. Les mouvements sont suivis même hors du volet, tant qu'un geste est en cours.
fn listen(view: &Entity<GraphView>, hitbox: gpui::Hitbox, window: &mut Window) {
    let entity = view.clone();
    let area = hitbox.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && area.is_hovered(window)
        {
            entity.update(cx, |view, cx| {
                view.focus.clone().focus(window, cx);
                view.mouse_down(event.position, cx);
            });
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && entity.read(cx).drag.is_some() {
            entity.update(cx, |view, cx| view.mouse_move(event, cx));
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && entity.read(cx).drag.is_some()
        {
            entity.update(cx, |view, cx| view.mouse_up(cx));
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
            entity.update(cx, |view, cx| view.wheel(event, cx));
        }
    });
}

impl Render for GraphView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loading == Loading::NotStarted {
            self.load_thumbs(cx);
        }
        let view = cx.entity();
        let painted = view.clone();
        div()
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "f" && this.camera.is_some() {
                    this.camera = Some(this.overview());
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        view.update(cx, |view, cx| {
                            view.bounds = bounds;
                            view.advance(window, cx);
                        });
                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                    },
                    move |bounds, hitbox, window, cx| {
                        let cursor = if painted.read(cx).drag.is_some() {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        };
                        window.set_cursor_style(cursor, &hitbox);
                        listen(&painted, hitbox, window);
                        painted.update(cx, |view, cx| view.paint(bounds, window, cx));
                    },
                )
                .size_full(),
            )
    }
}

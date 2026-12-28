//! `--bench-graph` : pilote la caméra image par image et relève les temps.
//!
//! Chaque phase dure le même temps, avec puis sans les vignettes, pour isoler leur coût.

use std::f32::consts::TAU;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use super::Camera;
use super::paint::Drawn;

const WARMUP: Duration = Duration::from_millis(1000);
const PHASE: Duration = Duration::from_millis(2500);
/// Images ignorées au début de chaque phase (changement brutal de vue).
const SKIPPED: usize = 5;

#[derive(Clone, Copy)]
enum Motion {
    Overview,
    Pan,
    Zoom,
}

const PHASES: [(&str, Motion, bool); 6] = [
    ("vue d'ensemble, avec vignettes", Motion::Overview, true),
    ("défilement à 100 %, avec vignettes", Motion::Pan, true),
    ("zoom continu, avec vignettes", Motion::Zoom, true),
    ("vue d'ensemble, sans vignettes", Motion::Overview, false),
    ("défilement à 100 %, sans vignettes", Motion::Pan, false),
    ("zoom continu, sans vignettes", Motion::Zoom, false),
];

struct Sample {
    phase: usize,
    /// Temps passé à peindre le canevas (processeur).
    paint: f64,
    /// Temps écoulé depuis l'image précédente : tout compris, cadencé par l'écran.
    interval: f64,
    drawn: Drawn,
}

#[derive(Default)]
pub struct Bench {
    started: Option<Instant>,
    previous: Option<(Instant, Option<usize>)>,
    samples: Vec<Sample>,
    in_phase: usize,
    first_paint: Option<f64>,
}

pub enum Step {
    /// Caméra et affichage des vignettes pour l'image à venir.
    Frame(Camera, bool),
    Done,
}

impl Bench {
    fn phase_at(&self, now: Instant) -> Option<usize> {
        let elapsed = now.duration_since(self.started?).checked_sub(WARMUP)?;
        Some((elapsed.as_millis() / PHASE.as_millis()) as usize)
    }

    /// `overview` cadre tout le graphe ; `size` est la taille du volet et `world` le centre et
    /// l'étendue du graphe.
    pub fn step(&mut self, overview: Camera, size: (f32, f32), world: [f32; 4]) -> Step {
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let Some(phase) = self.phase_at(now) else {
            return Step::Frame(overview, true);
        };
        let Some(&(_, motion, images)) = PHASES.get(phase) else {
            return Step::Done;
        };
        let into = now.duration_since(started) - WARMUP - PHASE * phase as u32;
        let t = into.as_secs_f32() / PHASE.as_secs_f32();
        let [cx, cy, width, height] = world;
        let centered = |x: f32, y: f32, zoom: f32| Camera {
            x: size.0 / 2. - x * zoom,
            y: size.1 / 2. - y * zoom,
            zoom,
        };
        let camera = match motion {
            // Léger va-et-vient : les 200 cartes restent visibles et l'image change.
            Motion::Overview => Camera {
                x: overview.x + 12. * (t * TAU * 2.).sin(),
                y: overview.y + 8. * (t * TAU * 2.).cos(),
                ..overview
            },
            Motion::Pan => centered(
                cx + width * 0.4 * (t * TAU).sin(),
                cy + height * 0.3 * (t * TAU * 2.).sin(),
                1.,
            ),
            // De la vue d'ensemble au zoom 2 et retour, en progression géométrique.
            Motion::Zoom => {
                let wave = (1. - (t * TAU).cos()) / 2.;
                let zoom = overview.zoom * (2. / overview.zoom).powf(wave);
                centered(cx, cy, zoom)
            }
        };
        Step::Frame(camera, images)
    }

    /// À appeler après chaque image peinte, avec l'instant du début de sa peinture.
    pub fn record(&mut self, began: Instant, drawn: Drawn) {
        let paint = began.elapsed().as_secs_f64() * 1000.;
        self.first_paint.get_or_insert(paint);
        let phase = self.phase_at(began).filter(|&p| p < PHASES.len());
        if let Some((previous, previous_phase)) = self.previous.replace((began, phase))
            && let Some(phase) = phase
        {
            if previous_phase != Some(phase) {
                self.in_phase = 0;
            }
            self.in_phase += 1;
            if self.in_phase > SKIPPED {
                self.samples.push(Sample {
                    phase,
                    paint,
                    interval: began.duration_since(previous).as_secs_f64() * 1000.,
                    drawn,
                });
            }
        }
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "bench_graph : temps en ms (médiane / p95 / max), peinture_premiere_image={:.1}",
            self.first_paint.unwrap_or(0.)
        );
        let groups = PHASES
            .iter()
            .enumerate()
            .map(|(i, &(name, ..))| (name, vec![i]))
            .chain([
                ("TOTAL avec vignettes", vec![0, 1, 2]),
                ("TOTAL sans vignettes", vec![3, 4, 5]),
            ]);
        for (name, phases) in groups {
            let samples: Vec<&Sample> = self
                .samples
                .iter()
                .filter(|s| phases.contains(&s.phase))
                .collect();
            if samples.is_empty() {
                let _ = writeln!(out, "bench_graph : {name} : aucune image");
                continue;
            }
            let mean = |pick: fn(&Drawn) -> usize| {
                samples.iter().map(|s| pick(&s.drawn)).sum::<usize>() / samples.len()
            };
            let _ = writeln!(
                out,
                "bench_graph : {name} : images={} intervalle={} peinture={} cartes={} vignettes={} aretes={}",
                samples.len(),
                summary(samples.iter().map(|s| s.interval)),
                summary(samples.iter().map(|s| s.paint)),
                mean(|d| d.cards),
                mean(|d| d.thumbs),
                mean(|d| d.edges),
            );
        }
        out
    }
}

/// Médiane, 95e centile (rang le plus proche) et maximum.
fn summary(values: impl Iterator<Item = f64>) -> String {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    let rank = |q: f64| values[((values.len() as f64 * q).ceil() as usize).max(1) - 1];
    format!("{:.2}/{:.2}/{:.2}", rank(0.5), rank(0.95), rank(1.))
}

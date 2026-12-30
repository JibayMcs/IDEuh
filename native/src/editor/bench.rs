//! `--bench-editor` : frappes et défilements simulés sur un gros fichier, mesurés puis imprimés.
//!
//! Chaque mesure part d'un rappel « image suivante » : l'action (frappe ou défilement) est
//! envoyée, l'image est construite par `Window::draw` (chronométré : « image »), puis gpui la
//! présente. Une tâche différée depuis le même rappel ne s'exécute qu'après cette présentation :
//! elle donne la « latence », de la frappe à l'image soumise à l'écran. Ne sont pas comptés : le
//! trajet clavier vers application, ni celui de l'image jusqu'à l'affichage (compositeur, écran).

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{App, AsyncWindowContext, Entity, Keystroke, Modifiers, Window};
use gpui_component::input::Position;

use super::proto::ProtoView;

const LINES: usize = 10_000;
const KEYSTROKES: usize = 200;
const SCROLLS: usize = 300;
/// Hauteur d'un cran de molette : environ trois lignes.
const SCROLL_PIXELS: f64 = 60.;
/// Laisse finir l'analyse syntaxique en arrière-plan (différée de 150 ms au-delà de 256 Kio).
const SETTLE: Duration = Duration::from_secs(2);
/// Intervalle entre deux frappes : plus long que le différé de l'analyse, qui tourne donc entre elles.
const PAUSE: Duration = Duration::from_millis(200);
/// Sans image pendant ce délai, la mesure est abandonnée (fenêtre masquée, par exemple).
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// Frappes rejouées en boucle : lettres, accents, espaces, ponctuation et retours à la ligne.
const TYPED: &str = "let numéro = été + çà;\n// à côté, où ?\n";

struct Sample {
    latency: Duration,
    frame: Duration,
}

pub fn start(view: Entity<ProtoView>, path: Option<PathBuf>, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            let code = match run(view, path, cx).await {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("mesure de l'éditeur impossible : {error:#}");
                    1
                }
            };
            if code == 0 {
                let _ = cx.update(|_, cx| cx.quit());
            } else {
                std::process::exit(code);
            }
        })
        .detach();
}

async fn run(
    view: Entity<ProtoView>,
    path: Option<PathBuf>,
    cx: &mut AsyncWindowContext,
) -> anyhow::Result<()> {
    let generated = path.is_none();
    let path = match path {
        Some(path) => path,
        None => generate()?,
    };
    // La fenêtre s'installe avant de chronométrer l'ouverture.
    sleep(SETTLE, cx).await;

    let opening = view.clone();
    let file = path.clone();
    let open = measure(cx, move |window, cx| {
        opening.update(cx, |view, cx| view.open(&file, window, cx));
    })
    .await?;
    sleep(SETTLE, cx).await;

    let state = cx.update(|_, cx| view.read(cx).state().clone())?;
    let (lines, bytes) = cx.update(|_, cx| {
        let text = state.read(cx).text();
        (text.to_string().lines().count(), text.len())
    })?;
    anyhow::ensure!(bytes > 0, "{} est vide ou illisible", path.display());

    // Frappes au milieu du fichier.
    cx.update(|window, cx| {
        state.update(cx, |state, cx| {
            state.set_cursor_position(Position::new(lines as u32 / 2, 0), window, cx);
        });
    })?;
    sleep(SETTLE, cx).await;

    let mut typing = Vec::with_capacity(KEYSTROKES);
    for character in TYPED.chars().cycle().take(KEYSTROKES) {
        // Des frappes isolées, comme au clavier : enchaînées à chaque image, elles rempliraient
        // la file de présentation et la latence mesurerait l'attente du rafraîchissement.
        sleep(PAUSE, cx).await;
        let keystroke = keystroke(character);
        typing.push(
            measure(cx, move |window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            })
            .await?,
        );
    }
    let typed_bytes = cx.update(|_, cx| state.read(cx).text().len())?;
    anyhow::ensure!(
        typed_bytes >= bytes + KEYSTROKES,
        "les frappes simulées n'ont pas atteint l'éditeur ({bytes} puis {typed_bytes} octets)"
    );
    sleep(SETTLE, cx).await;

    // Défilement depuis le haut.
    cx.update(|_, cx| {
        state.update(cx, |state, cx| state.set_scroll_y_f64(0., cx));
    })?;
    sleep(SETTLE, cx).await;
    let top = cx.update(|_, cx| state.read(cx).visible_row_range())?;
    let mut scrolling = Vec::with_capacity(SCROLLS);
    for _ in 0..SCROLLS {
        let state = state.clone();
        scrolling.push(
            measure(cx, move |_, cx| {
                state.update(cx, |state, cx| state.scroll_by_y_f64(-SCROLL_PIXELS, cx));
            })
            .await?,
        );
    }
    let bottom = cx.update(|_, cx| state.read(cx).visible_row_range())?;
    anyhow::ensure!(top != bottom, "le défilement simulé n'a rien déplacé");

    let mut out = std::io::stdout();
    writeln!(out, "editor_file={}", path.display())?;
    writeln!(out, "editor_lines={lines} editor_bytes={bytes}")?;
    writeln!(
        out,
        "open_latency_ms={:.2} open_frame_ms={:.2}",
        milliseconds(open.latency),
        milliseconds(open.frame)
    )?;
    report(&mut out, "keystroke_latency_ms", &typing, |s| s.latency)?;
    report(&mut out, "keystroke_frame_ms", &typing, |s| s.frame)?;
    report(&mut out, "scroll_latency_ms", &scrolling, |s| s.latency)?;
    report(&mut out, "scroll_frame_ms", &scrolling, |s| s.frame)?;
    out.flush()?;
    if generated {
        // Le contenu est chargé depuis longtemps : le fichier temporaire ne sert plus.
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Exécute `action` au début d'une image et chronomètre la construction puis la présentation.
async fn measure(
    cx: &mut AsyncWindowContext,
    action: impl FnOnce(&mut Window, &mut App) + 'static,
) -> anyhow::Result<Sample> {
    let (sender, receiver) = smol::channel::bounded(1);
    cx.update(|window, _| {
        window.on_next_frame(move |window, cx| {
            let started = Instant::now();
            action(window, cx);
            // Différé : les observateurs prévenus par l'action doivent avoir tourné avant de
            // construire l'image.
            window.defer(cx, move |window, cx| {
                let drawing = Instant::now();
                window.draw(cx).clear(cx);
                let frame = drawing.elapsed();
                cx.spawn(async move |_| {
                    let latency = started.elapsed();
                    let _ = sender.try_send(Sample { latency, frame });
                })
                .detach();
            });
        });
    })?;
    let timer = cx.background_executor().timer(FRAME_TIMEOUT);
    smol::future::or(async { receiver.recv().await.ok() }, async {
        timer.await;
        None
    })
    .await
    .ok_or_else(|| anyhow::anyhow!("aucune image dessinée : la fenêtre est-elle visible ?"))
}

async fn sleep(duration: Duration, cx: &mut AsyncWindowContext) {
    cx.background_executor().timer(duration).await;
}

fn keystroke(character: char) -> Keystroke {
    let (key, key_char) = match character {
        '\n' => ("enter".to_string(), None),
        ' ' => ("space".to_string(), Some(" ".to_string())),
        _ => (character.to_string(), Some(character.to_string())),
    };
    Keystroke {
        modifiers: Modifiers::default(),
        key,
        key_char,
    }
}

/// Écrit dans le dossier temporaire un fichier Rust de 10 000 lignes tiré de `crates/ideuh-core/src`.
/// La mesure ne l'enregistre jamais.
fn generate() -> anyhow::Result<PathBuf> {
    let sources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates/ideuh-core/src");
    anyhow::ensure!(
        sources.is_dir(),
        "banc de frappe : le dossier {} est absent (le banc lit les sources du cœur, \
         relancer depuis un dépôt complet)",
        sources.display()
    );
    let mut lines = Vec::with_capacity(LINES);
    for path in super::file::list(&sources) {
        if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(path)?;
            // Les attributs de crate seraient des erreurs de syntaxe au milieu du fichier.
            lines.extend(
                text.lines()
                    .filter(|line| !line.starts_with("#!["))
                    .map(str::to_owned),
            );
        }
        if lines.len() >= LINES {
            break;
        }
    }
    // Exécutable copié loin du dépôt : un contenu fabriqué fait l'affaire.
    for index in lines.len()..LINES {
        lines.push(format!(
            "fn ligne_{index}() -> usize {{ {index} }} // générée"
        ));
    }
    lines.truncate(LINES);
    let path = std::env::temp_dir().join(format!("ideuh-bench-{}.rs", std::process::id()));
    std::fs::write(&path, lines.join("\n") + "\n")?;
    Ok(path)
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

/// Centile au rang le plus proche, sur des valeurs triées.
fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted
        .get(rank.saturating_sub(1))
        .copied()
        .unwrap_or_default()
}

fn report(
    out: &mut impl Write,
    name: &str,
    samples: &[Sample],
    value: impl Fn(&Sample) -> Duration,
) -> std::io::Result<()> {
    let mut values: Vec<f64> = samples.iter().map(|s| milliseconds(value(s))).collect();
    values.sort_by(f64::total_cmp);
    writeln!(
        out,
        "{name} median={:.2} p95={:.2} max={:.2} n={}",
        percentile(&values, 50),
        percentile(&values, 95),
        percentile(&values, 100),
        values.len()
    )
}

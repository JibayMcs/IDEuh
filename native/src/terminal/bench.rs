//! `--bench-terminal` : le prototype se relance lui-même dans le terminal pour émettre un gros
//! flux (portable, sans `seq` ni fichier à fournir), puis imprime le débit et le temps par image.
//! Les phases sont bornées par des titres de fenêtre, analysés dans l'ordre du flux.

use std::io::Write;
use std::time::{Duration, Instant};

pub const EMIT_OPTION: &str = "--bench-terminal-emit";
const PREFIX: &str = "ideuh-bench:";
const PHASES: [&str; 3] = ["seq", "couleurs", "redessin"];
const END: &str = "fin";

/// Écrit le flux de mesure sur la sortie standard (côté programme lancé dans le terminal).
pub fn emit() -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, stdout.lock());
    let mark = |out: &mut dyn Write, name: &str| write!(out, "\x1b]0;{PREFIX}{name}\x07");
    // Laisse la fenêtre finir de s'installer.
    std::thread::sleep(Duration::from_millis(500));

    mark(&mut out, PHASES[0])?;
    for i in 1..=200_000 {
        writeln!(out, "{i}")?;
    }

    // Équivalent d'un gros fichier coloré : vraies couleurs, 256 couleurs, gras, italique.
    mark(&mut out, PHASES[1])?;
    for i in 0..60_000u32 {
        writeln!(
            out,
            "\x1b[38;5;{}m{i:6}\x1b[0m \x1b[1;38;2;{};{};200mfn\x1b[0m \x1b[3;32mmesure\x1b[0m(\
             \x1b[4;33métat\x1b[0m: &\x1b[36mÉtat\x1b[0m) \x1b[48;5;{}m bloc \x1b[0m // accents : \
             àéîõü 漢字",
            16 + i % 216,
            i % 256,
            (i * 7) % 256,
            17 + i % 36,
        )?;
    }
    out.flush()?;

    // Interface plein écran qui change à chaque image, comme un programme interactif.
    mark(&mut out, PHASES[2])?;
    write!(out, "\x1b[?1049h\x1b[?25l")?;
    for frame in 0..180u32 {
        write!(out, "\x1b[?2026h\x1b[H")?;
        for line in 0..45u32 {
            write!(out, "\x1b[{};1H", line + 1)?;
            for block in 0..12u32 {
                write!(
                    out,
                    "\x1b[38;2;{};{};{}mimage {:03} ",
                    (frame + line * 5) % 256,
                    (block * 20) % 256,
                    200,
                    (frame + line + block) % 1000,
                )?;
            }
        }
        write!(out, "\x1b[?2026l")?;
        out.flush()?;
        std::thread::sleep(Duration::from_millis(16));
    }
    write!(out, "\x1b[?25h\x1b[?1049l")?;
    mark(&mut out, END)?;
    out.flush()?;
    // Reste en vie le temps que le terminal lise et dessine la fin.
    std::thread::sleep(Duration::from_secs(2));
    Ok(())
}

struct Frame {
    start: Instant,
    cost: Duration,
}

/// Mesures recueillies côté interface.
#[derive(Default)]
pub struct Bench {
    frames: Vec<Frame>,
    /// Début de chaque phase : nom, instant, octets déjà lus.
    marks: Vec<(String, Instant, u64)>,
    pub grid: (u16, u16),
}

impl Bench {
    pub fn frame(&mut self, start: Instant) {
        self.frames.push(Frame {
            start,
            cost: start.elapsed(),
        });
    }

    /// Prend en compte un titre ; `true` quand la mesure est terminée. `bytes_read` compte les
    /// octets lus quand le titre a été analysé, à une lecture près.
    pub fn title(&mut self, title: &str, at: Instant, bytes_read: u64) -> bool {
        // ConPTY peut préfixer le titre : on cherche le marqueur plutôt que le début.
        let Some((_, name)) = title.split_once(PREFIX) else {
            return false;
        };
        self.marks.push((name.to_owned(), at, bytes_read));
        name == END
    }

    pub fn report(&self) -> String {
        let mut out = format!(
            "bench_terminal grille={}x{} profil={}\n",
            self.grid.0,
            self.grid.1,
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        );
        for pair in self.marks.windows(2) {
            let (name, start, before) = &pair[0];
            let (_, end, after) = &pair[1];
            let elapsed = end.duration_since(*start).as_secs_f64();
            let mib = after.saturating_sub(*before) as f64 / (1024. * 1024.);
            let frames: Vec<&Frame> = self
                .frames
                .iter()
                .filter(|f| f.start >= *start && f.start < *end)
                .collect();
            let costs = stats(frames.iter().map(|f| f.cost).collect());
            let intervals = stats(
                frames
                    .windows(2)
                    .map(|w| w[1].start.duration_since(w[0].start))
                    .collect(),
            );
            // La phase de redessin est cadencée par le programme : son débit n'est pas un maximum.
            out += &format!(
                "phase={name} mio={mib:.2} duree_ms={:.0} debit_mio_s={:.1} images={} \
                 image_ms_moy={:.2} image_ms_p95={:.2} image_ms_max={:.2} \
                 intervalle_ms_moy={:.2} intervalle_ms_p95={:.2} intervalle_ms_max={:.2}\n",
                elapsed * 1000.,
                mib / elapsed.max(1e-9),
                frames.len(),
                costs.0,
                costs.1,
                costs.2,
                intervals.0,
                intervals.1,
                intervals.2,
            );
        }
        out
    }
}

/// Moyenne, 95e centile et maximum, en millisecondes.
fn stats(mut values: Vec<Duration>) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0., 0., 0.);
    }
    values.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    let mean = values.iter().map(|&d| ms(d)).sum::<f64>() / values.len() as f64;
    let p95 = values[(values.len() * 95).div_ceil(100) - 1];
    (mean, ms(p95), ms(values[values.len() - 1]))
}

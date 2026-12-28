//! Écoute de l'entrée audio à travers une piste.
//!
//! L'entrée et la sortie ont leur propre thread, parfois leur propre taux et leur
//! propre horloge. Une file sans verrou les relie ; sa lecture s'accélère ou
//! ralentit imperceptiblement pour garder un retard court et constant.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

/// Réserve visée au plus bas de la file.
const MARGIN_SECONDS: f64 = 0.002;
const MAX_MARGIN_SECONDS: f64 = 0.1;
/// Retard au-delà duquel on saute à l'instant présent.
const MAX_EXCESS_SECONDS: f64 = 0.1;
const CAPACITY_SECONDS: f64 = 0.5;
/// Correction de vitesse maximale : 5 centièmes de demi-ton.
const MAX_CORRECTION: f64 = 0.003;
/// Durée d'observation de la file entre deux corrections.
const WINDOW_SECONDS: f64 = 0.25;
/// Temps pris pour rattraper un écart.
const CATCH_UP_SECONDS: f64 = 2.0;
const FADE_SECONDS: f32 = 0.005;

/// Bout à donner au callback d'entrée. Ne bloque et n'alloue jamais.
pub struct MonitorInput {
    frames: Producer<[f32; 2]>,
    largest: Arc<AtomicUsize>,
}

impl MonitorInput {
    /// Transmet un tampon entier. Sans place, il est perdu : personne ne lit.
    pub fn push(&mut self, frames: impl ExactSizeIterator<Item = [f32; 2]>) {
        self.largest.fetch_max(frames.len(), Ordering::Relaxed);
        if let Ok(chunk) = self.frames.write_chunk_uninit(frames.len()) {
            chunk.fill_from_iter(frames);
        }
    }
}

/// Bout à installer dans le moteur, avec `Command::SetMonitor`.
#[derive(Debug)]
pub struct MonitorSource {
    frames: Consumer<[f32; 2]>,
    /// Plus grand tampon livré par l'entrée.
    largest: Arc<AtomicUsize>,
    input_rate: f64,
    output_rate: f64,
    margin: f64,
    correction: f64,
    /// Quatre derniers échantillons lus, et position entre les deux du milieu.
    history: [[f32; 2]; 4],
    phase: f64,
    gain: f32,
    running: bool,
    /// S'éteint : la file s'est vidée, ou a pris trop de retard.
    failing: bool,
    /// Creux de la file depuis le début de la fenêtre.
    lowest: usize,
    window: usize,
}

/// Relie une entrée à un moteur, chacun à son taux.
pub fn monitor(input_rate: u32, output_rate: u32) -> (MonitorInput, Box<MonitorSource>) {
    let (input_rate, output_rate) = (f64::from(input_rate.max(1)), f64::from(output_rate.max(1)));
    let (producer, consumer) = RingBuffer::new((input_rate * CAPACITY_SECONDS) as usize);
    let largest = Arc::new(AtomicUsize::new(0));
    let input = MonitorInput {
        frames: producer,
        largest: Arc::clone(&largest),
    };
    let source = MonitorSource {
        frames: consumer,
        largest,
        input_rate,
        output_rate,
        margin: MARGIN_SECONDS * input_rate,
        correction: 0.0,
        history: [[0.0; 2]; 4],
        phase: 0.0,
        gain: 0.0,
        running: false,
        failing: false,
        lowest: usize::MAX,
        window: 0,
    };
    (input, Box::new(source))
}

impl MonitorSource {
    pub(crate) fn is_running(&self) -> bool {
        self.running
    }

    /// Écrit la suite de l'entrée, et renvoie faux sans rien écrire s'il n'y a rien
    /// à entendre. `wanted` faux : s'éteint en fondu. Temps réel.
    pub(crate) fn render(&mut self, wanted: bool, left: &mut [f32], right: &mut [f32]) -> bool {
        if !self.running && !self.try_start(wanted) {
            return false;
        }
        let step = self.input_rate / self.output_rate * (1.0 + self.correction);
        let fade = 1.0 / (FADE_SECONDS * self.output_rate as f32);
        for (left, right) in left.iter_mut().zip(right.iter_mut()) {
            if !self.running {
                (*left, *right) = (0.0, 0.0);
                continue;
            }
            self.phase += step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.advance();
            }
            if wanted && !self.failing {
                self.gain = (self.gain + fade).min(1.0);
            } else {
                self.gain -= fade;
                if self.gain <= 0.0 {
                    self.gain = 0.0;
                    self.running = false;
                }
            }
            let [a, b, c, d] = self.history;
            let phase = self.phase as f32;
            *left = cubic([a[0], b[0], c[0], d[0]], phase) * self.gain;
            *right = cubic([a[1], b[1], c[1], d[1]], phase) * self.gain;
        }
        self.regulate(left.len());
        true
    }

    /// Attend assez d'avance pour ne pas manquer aussitôt, puis part du plus récent.
    fn try_start(&mut self, wanted: bool) -> bool {
        let waiting = self.frames.slots();
        let packet = self.largest.load(Ordering::Relaxed);
        let needed = 2 * packet + self.margin as usize;
        let ready = wanted && packet > 0 && waiting >= needed;
        let kept = if wanted { needed } else { 0 };
        if let Ok(old) = self.frames.read_chunk(waiting.saturating_sub(kept)) {
            old.commit_all();
        }
        if ready {
            self.history = [[0.0; 2]; 4];
            self.phase = 0.0;
            self.gain = 0.0;
            self.correction = 0.0;
            self.failing = false;
            self.running = true;
            self.open_window();
        }
        ready
    }

    fn open_window(&mut self) {
        self.lowest = usize::MAX;
        self.window = (WINDOW_SECONDS * self.output_rate) as usize;
    }

    fn advance(&mut self) {
        let next = self.frames.pop().unwrap_or_else(|_| {
            if !self.failing {
                self.failing = true;
                // Les tampons sont plus irréguliers que prévu.
                self.margin = (self.margin * 2.0).min(MAX_MARGIN_SECONDS * self.input_rate);
            }
            // Tient la dernière valeur pendant le fondu.
            self.history[3]
        });
        self.history.rotate_left(1);
        self.history[3] = next;
    }

    /// Ramène le creux de la file à la réserve visée.
    fn regulate(&mut self, frames: usize) {
        self.lowest = self.lowest.min(self.frames.slots());
        self.window = self.window.saturating_sub(frames);
        if self.window > 0 {
            return;
        }
        let excess = self.lowest as f64 - self.margin;
        if excess > MAX_EXCESS_SECONDS * self.input_rate {
            self.failing = true;
        }
        self.correction =
            (excess / (CATCH_UP_SECONDS * self.input_rate)).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.open_window();
    }
}

/// Interpolation cubique entre `b` et `c`.
fn cubic([a, b, c, d]: [f32; 4], x: f32) -> f32 {
    let slope = 0.5 * (c - a);
    let square = a - 2.5 * b + 2.0 * c - 0.5 * d;
    let cube = 0.5 * (d - a) + 1.5 * (b - c);
    ((cube * x + square) * x + slope) * x + b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entrée et sortie simulées, chacune à son rythme.
    struct Bench {
        input: MonitorInput,
        source: Box<MonitorSource>,
        input_rate: f64,
        output_rate: f64,
        packet: usize,
        block: usize,
        sent: usize,
        output: Vec<f32>,
    }

    impl Bench {
        /// `drift` : écart de vitesse réel de l'horloge d'entrée.
        fn new(rates: (u32, u32), drift: f64, packet: usize, block: usize) -> Self {
            let (input, source) = monitor(rates.0, rates.1);
            Self {
                input,
                source,
                input_rate: f64::from(rates.0) * (1.0 + drift),
                output_rate: f64::from(rates.1),
                packet,
                block,
                sent: 0,
                output: Vec::new(),
            }
        }

        fn run(&mut self, seconds: f64, wanted: bool, feeding: bool) {
            let end = self.output.len() + (seconds * self.output_rate) as usize;
            while self.output.len() < end {
                let now = self.output.len() as f64 / self.output_rate;
                while (self.sent + self.packet) as f64 / self.input_rate <= now {
                    let first = self.sent;
                    let rate = self.input_rate;
                    if feeding {
                        self.input.push((first..first + self.packet).map(|index| {
                            let phase = index as f64 / rate * 440.0;
                            let value = (phase.fract() * std::f64::consts::TAU).sin() as f32;
                            [value, -value]
                        }));
                    }
                    self.sent += self.packet;
                }
                for _ in 0..self.block / 64 {
                    let (mut left, mut right) = ([0.0; 64], [0.0; 64]);
                    if self.source.render(wanted, &mut left, &mut right) {
                        assert!(left.iter().zip(&right).all(|(l, r)| (l + r).abs() < 1.0e-6));
                    }
                    self.output.extend(left);
                }
            }
        }
    }

    fn largest_step(samples: &[f32]) -> f32 {
        let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    }

    fn peak(samples: &[f32]) -> f32 {
        samples
            .iter()
            .fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn clocks_and_rates_that_differ_never_click() {
        // Un 440 Hz varie d'au plus 0,063 par échantillon à 44,1 kHz.
        for (rates, drift, packet, block) in [
            ((48_000, 48_000), 0.0, 480, 512),
            ((48_000, 48_000), 0.000_3, 480, 448),
            ((44_100, 48_000), -0.000_3, 441, 512),
            ((96_000, 44_100), 0.0, 960, 256),
        ] {
            let mut bench = Bench::new(rates, drift, packet, block);
            bench.run(40.0, true, true);
            let settled = &bench.output[bench.output.len() / 4..];
            assert!(largest_step(settled) < 0.07, "{rates:?} {drift}");
            // Aucun trou : chaque demi-période atteint la crête.
            assert!(settled.chunks(200).all(|part| peak(part) > 0.98));
            let delay = bench.source.frames.slots() as f64 / f64::from(rates.0);
            assert!(delay < 0.04, "{rates:?} : {delay}");
        }
    }

    #[test]
    fn large_output_buffers_settle_after_a_few_tries() {
        let mut bench = Bench::new((48_000, 48_000), 0.0, 480, 2_048);
        bench.run(20.0, true, true);
        let settled = &bench.output[bench.output.len() / 2..];
        assert!(settled.chunks(200).all(|part| peak(part) > 0.98));
        // Même les essais manqués s'éteignent en fondu.
        assert!(largest_step(&bench.output) < 0.07);
    }

    #[test]
    fn starting_stopping_and_unplugging_fade() {
        let mut bench = Bench::new((48_000, 48_000), 0.0, 480, 512);
        bench.run(0.5, false, true);
        assert_eq!(peak(&bench.output), 0.0);
        bench.run(1.0, true, true);
        assert!(peak(&bench.output) > 0.9);
        bench.run(0.5, false, true);
        assert!(!bench.source.is_running());
        bench.run(1.0, true, true);
        // Débranché en pleine écoute.
        bench.run(1.0, true, false);
        assert!(!bench.source.is_running());
        assert_eq!(peak(&bench.output[bench.output.len() - 24_000..]), 0.0);
        assert!(largest_step(&bench.output) < 0.07);
        // Et rebranché.
        bench.run(1.0, true, true);
        assert!(bench.source.is_running());
    }
}

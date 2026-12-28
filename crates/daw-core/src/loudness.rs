//! Niveau perçu d'un programme, en LUFS, selon la norme ITU-R BS.1770-4.
//!
//! La pondération ([`Weighting`]) est temps réel et donne une énergie tous les dixièmes
//! de seconde. Leur historique, lui, grandit avec la durée : jamais sur le thread
//! audio.

use std::f64::consts::PI;

/// Un bloc mesuré dure quatre pas, et commence à chaque pas.
const STEPS_PER_BLOCK: usize = 4;
const STEPS_PER_SECOND: u32 = 10;
/// Niveau « à court terme » : trois secondes.
const SHORT_TERM_STEPS: usize = 30;
/// Un bloc plus faible est du silence.
const SILENCE_LUFS: f64 = -70.0;
/// Un bloc plus faible que la moyenne d'autant ne compte pas.
const GATE_LU: f64 = 10.0;

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    state: [f64; 2],
}

impl Biquad {
    fn next(&mut self, input: f64) -> f64 {
        let output = self.b[0] * input + self.state[0];
        self.state[0] = self.b[1] * input - self.a[0] * output + self.state[1];
        self.state[1] = self.b[2] * input - self.a[1] * output;
        output
    }

    /// Relève les aigus, comme la tête d'un auditeur.
    fn head(rate: f64) -> Self {
        let k = (PI * 1_681.974_450_955_533 / rate).tan();
        let q = 0.707_175_236_955_419_6;
        let high = 10_f64.powf(3.999_843_853_973_347 / 20.0);
        let band = high.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Self {
            b: [
                (high + band * k / q + k * k) / a0,
                2.0 * (k * k - high) / a0,
                (high - band * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            state: [0.0; 2],
        }
    }

    /// Écarte les graves, que l'oreille entend peu.
    fn low_cut(rate: f64) -> Self {
        let k = (PI * 38.135_470_876_024_44 / rate).tan();
        let q = 0.500_327_037_323_877_3;
        let a0 = 1.0 + k / q + k * k;
        Self {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            state: [0.0; 2],
        }
    }
}

/// Filtre un programme comme l'oreille et en mesure l'énergie, pas par pas.
pub(crate) struct Weighting {
    /// Les deux filtres de chaque canal.
    filters: [[Biquad; 2]; 2],
    step_frames: u32,
    /// Énergie du pas en cours, et sa durée.
    open: (f64, u32),
}

impl Weighting {
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate);
        Self {
            filters: [[Biquad::head(rate), Biquad::low_cut(rate)]; 2],
            step_frames: (sample_rate / STEPS_PER_SECOND).max(1),
            open: (0.0, 0),
        }
    }

    /// Donne à `step` l'énergie moyenne de chaque pas terminé. Temps réel.
    pub fn push(&mut self, left: &[f32], right: &[f32], mut step: impl FnMut(f64)) {
        for (left, right) in left.iter().zip(right) {
            for (filters, sample) in self.filters.iter_mut().zip([left, right]) {
                let [head, low_cut] = filters;
                let heard = low_cut.next(head.next(f64::from(*sample)));
                self.open.0 += heard * heard;
            }
            self.open.1 += 1;
            if self.open.1 == self.step_frames {
                step(self.open.0 / f64::from(self.step_frames));
                self.open = (0.0, 0);
            }
        }
    }
}

/// Mesure d'un programme entier.
pub struct Loudness {
    weighting: Weighting,
    history: LoudnessHistory,
}

impl Loudness {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            weighting: Weighting::new(sample_rate),
            history: LoudnessHistory::default(),
        }
    }

    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        self.weighting
            .push(left, right, |energy| self.history.push(energy));
    }

    /// Voir [`LoudnessHistory::integrated`].
    pub fn integrated(&self) -> Option<f64> {
        self.history.integrated()
    }
}

/// Énergies successives d'un programme, un dixième de seconde chacune.
#[derive(Debug, Default, Clone)]
pub struct LoudnessHistory {
    steps: Vec<f64>,
}

impl LoudnessHistory {
    pub fn push(&mut self, energy: f64) {
        self.steps.push(energy);
    }

    pub fn clear(&mut self) {
        self.steps.clear();
    }

    /// Ne garde que de quoi lire les niveaux récents.
    pub fn forget_old(&mut self) {
        let old = self.steps.len().saturating_sub(SHORT_TERM_STEPS);
        self.steps.drain(..old);
    }

    /// Niveau des 0,4 dernières secondes. `None` : trop tôt, ou du silence.
    pub fn momentary(&self) -> Option<f64> {
        self.recent(STEPS_PER_BLOCK)
    }

    /// De même sur trois secondes.
    pub fn short_term(&self) -> Option<f64> {
        self.recent(SHORT_TERM_STEPS)
    }

    fn recent(&self, steps: usize) -> Option<f64> {
        let first = self.steps.len().checked_sub(steps)?;
        let energy = self.steps[first..].iter().sum::<f64>() / steps as f64;
        (energy > to_energy(SILENCE_LUFS)).then(|| to_lufs(energy))
    }

    /// Niveau de tout ce qui a été reçu. `None` pour du silence, ou moins de 0,4 s.
    pub fn integrated(&self) -> Option<f64> {
        let blocks = || {
            let windows = self.steps.windows(STEPS_PER_BLOCK);
            windows.map(|steps| steps.iter().sum::<f64>() / STEPS_PER_BLOCK as f64)
        };
        let mean_above = |floor: f64| {
            let floor = to_energy(floor);
            let kept = blocks().filter(|energy| *energy > floor);
            let (sum, count) =
                kept.fold((0.0, 0), |(sum, count), energy| (sum + energy, count + 1));
            (count > 0).then(|| to_lufs(sum / f64::from(count)))
        };
        let rough = mean_above(SILENCE_LUFS)?;
        mean_above((rough - GATE_LU).max(SILENCE_LUFS))
    }
}

fn to_lufs(energy: f64) -> f64 {
    -0.691 + 10.0 * energy.max(1.0e-30).log10()
}

fn to_energy(lufs: f64) -> f64 {
    10_f64.powf((lufs + 0.691) / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, seconds: f32, db: f32) -> Vec<f32> {
        let level = 10_f32.powf(db / 20.0);
        let step = 997.0 * std::f64::consts::TAU / f64::from(rate);
        (0..(rate as f32 * seconds) as usize)
            .map(|frame| (step * frame as f64).sin() as f32 * level)
            .collect()
    }

    fn close(found: Option<f64>, expected: f64) {
        assert!((found.unwrap() - expected).abs() < 0.1, "{found:?}");
    }

    /// Signaux de référence de la norme, et de l'EBU (Tech 3341).
    #[test]
    fn reference_signals_read_as_published() {
        for rate in [44_100, 48_000, 96_000] {
            let mut meter = Loudness::new(rate);
            let full = tone(rate, 3.0, 0.0);
            meter.push(&full, &vec![0.0; full.len()]);
            close(meter.integrated(), -3.01);

            let mut meter = Loudness::new(rate);
            let quiet = tone(rate, 5.0, -36.0);
            let loud = tone(rate, 20.0, -23.0);
            for part in [&quiet, &loud, &quiet] {
                meter.push(part, part);
            }
            // Les passages faibles ne tirent pas le résultat vers le bas.
            close(meter.integrated(), -23.0);
        }
    }

    /// Signaux 1 et 2 du document de l'EBU, et leur changement de niveau.
    #[test]
    fn the_live_readings_follow_the_last_moments() {
        let mut meter = Loudness::new(48_000);
        let (quiet, loud) = (tone(48_000, 10.0, -33.0), tone(48_000, 1.0, -23.0));
        meter.push(&quiet, &quiet);
        close(meter.history.momentary(), -33.0);
        close(meter.history.short_term(), -33.0);
        meter.push(&loud, &loud);
        close(meter.history.momentary(), -23.0);
        // Une seconde sur trois dix fois plus forte : quatre fois l'énergie.
        close(meter.history.short_term(), -33.0 + 10.0 * 4_f64.log10());
        meter.push(&[0.0; 48_000], &[0.0; 48_000]);
        assert_eq!(meter.history.momentary(), None);
        meter.history.clear();
        assert_eq!(meter.history.short_term(), None);
    }

    #[test]
    fn silence_has_no_loudness() {
        let mut meter = Loudness::new(48_000);
        assert_eq!(meter.integrated(), None);
        meter.push(&[0.0; 48_000], &[0.0; 48_000]);
        assert_eq!(meter.integrated(), None);
    }
}

//! Hauteur d'un son à une seule note à la fois : voix, basse, corde seule. Sert à
//! l'accordeur et au découpage d'une voix en notes. Jamais dans le callback audio.

use std::ops::Range;

/// Hauteurs d'une voix chantée, en hertz.
pub const VOICE_RANGE: Range<f64> = 60.0..1_100.0;
/// Taux auquel la ressemblance du son avec lui-même est mesurée.
const LOW_RATE: f64 = 16_000.0;
/// Sous ce niveau efficace, rien n'est mesuré : -60 dB.
const SILENCE: f64 = 1.0e-3;
/// Part du meilleur accord qui suffit à une période plus courte.
const FIRST_ENOUGH: f64 = 0.97;
/// Ressemblance minimale d'une note avec elle-même, une période plus loin.
const CLEAR: f64 = 0.75;
/// Écart entre deux mesures d'une voix.
const STEP_SECONDS: f64 = 0.01;

/// Hauteur en demi-tons, 69 pour le la à 440 Hz.
pub fn semitones_of(frequency: f64) -> f64 {
    69.0 + 12.0 * (frequency / 440.0).log2()
}

/// Fréquence d'une hauteur en demi-tons.
pub fn frequency_of(semitones: f64) -> f64 {
    440.0 * ((semitones - 69.0) / 12.0).exp2()
}

/// Mesure la période au milieu d'un passage.
pub struct PitchFinder {
    sample_rate: f64,
    /// Échantillons réunis en un.
    factor: usize,
    shortest: usize,
    longest: usize,
    low: Vec<f64>,
    /// Somme des carrés jusqu'à chaque point.
    energy: Vec<f64>,
    likeness: Vec<f64>,
}

impl PitchFinder {
    pub fn new(sample_rate: u32, range: Range<f64>) -> Self {
        let sample_rate = f64::from(sample_rate);
        let factor = ((sample_rate / LOW_RATE) as usize).max(1);
        let rate = sample_rate / factor as f64;
        let longest = (rate / range.start).ceil() as usize + 2;
        Self {
            sample_rate,
            factor,
            shortest: ((rate / range.end) as usize).max(2),
            longest,
            low: vec![0.0; 2 * longest],
            energy: vec![0.0; 2 * longest + 1],
            likeness: vec![0.0; longest + 1],
        }
    }

    /// Échantillons nécessaires à une mesure.
    pub fn span(&self) -> usize {
        (2 * self.longest + 1) * self.factor
    }

    /// Hauteur, en demi-tons, au milieu de `window`, long de [`Self::span`].
    pub fn pitch(&mut self, window: &[f32]) -> Option<f64> {
        let period = self.period(window)?;
        Some(semitones_of(self.sample_rate / period))
    }

    /// Période au milieu de `window`, en échantillons. Rien pour un bruit ou un silence.
    pub fn period(&mut self, window: &[f32]) -> Option<f64> {
        self.reduce(window);
        let size = self.low.len() as f64;
        if (self.energy[self.low.len()] / size).sqrt() < SILENCE {
            return None;
        }
        for lag in 0..=self.longest {
            self.likeness[lag] = self.compare(lag);
        }
        // Tant que le son ressemble à lui-même à peine décalé, ce n'est pas une période.
        let first = self.likeness.iter().position(|value| *value < 0.0)?;
        let from = first.max(self.shortest);
        let likeness = &self.likeness;
        let is_peak = |lag: &usize| {
            let value = likeness[*lag];
            value > 0.0 && value >= likeness[lag - 1] && value > likeness[lag + 1]
        };
        let peaks = || (from..self.longest).filter(is_peak);
        let best = peaks().map(|lag| likeness[lag]).fold(0.0, f64::max);
        if best < CLEAR {
            return None;
        }
        let lag = peaks().find(|lag| likeness[*lag] >= FIRST_ENOUGH * best)?;
        let mut period = self.peak_near(lag as f64)?;
        // Plusieurs périodes d'écart donnent une mesure plus fine, pas trop : la voix bouge.
        for count in 2..=self.longest / (2 * lag) {
            let found = self.peak_near(period * count as f64);
            let found = found.filter(|at| likeness[at.round() as usize] >= 0.9 * likeness[lag]);
            let Some(found) = found else {
                break;
            };
            period = found / count as f64;
        }
        Some(period * self.factor as f64)
    }

    /// Réunit les échantillons, sans composante continue.
    fn reduce(&mut self, window: &[f32]) {
        let (factor, length) = (self.factor, self.low.len());
        for (index, low) in self.low.iter_mut().enumerate() {
            // Moyenne en triangle : l'aigu ne se replie presque pas.
            let part = &window[index * factor..(index + 2) * factor - 1];
            let weighted = part.iter().enumerate().map(|(at, sample)| {
                let weight = (at + 1).min(2 * factor - 1 - at);
                f64::from(*sample) * weight as f64
            });
            *low = weighted.sum::<f64>() / (factor * factor) as f64;
        }
        let mean = self.low.iter().sum::<f64>() / length as f64;
        let mut sum = 0.0;
        for (low, energy) in self.low.iter_mut().zip(&mut self.energy[1..]) {
            *low -= mean;
            sum += *low * *low;
            *energy = sum;
        }
    }

    /// Ressemblance, de -1 à 1, de deux passages écartés de `lag` autour du milieu.
    fn compare(&self, lag: usize) -> f64 {
        let size = self.longest;
        let from = (size - lag) / 2;
        let (near, far) = (&self.low[from..from + size], &self.low[from + lag..]);
        let product: f64 = near.iter().zip(far).map(|(a, b)| a * b).sum();
        let energy = |from: usize| self.energy[from + size] - self.energy[from];
        let energy = energy(from) + energy(from + lag);
        if energy > 0.0 {
            2.0 * product / energy
        } else {
            0.0
        }
    }

    /// Sommet le plus proche, entre les points mesurés.
    fn peak_near(&self, lag: f64) -> Option<f64> {
        let around = lag.round() as usize;
        let range = around.saturating_sub(2).max(1)..(around + 3).min(self.longest);
        let peak = range.max_by(|a, b| self.likeness[*a].total_cmp(&self.likeness[*b]))?;
        let [before, top, after] = [peak - 1, peak, peak + 1].map(|lag| self.likeness[lag]);
        let bend = before - 2.0 * top + after;
        let shift = if bend < 0.0 {
            (0.5 * (before - after) / bend).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        Some(peak as f64 + shift)
    }
}

/// Hauteur d'un son au fil du temps, en demi-tons. Rien hors des notes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PitchTrack {
    /// Secondes entre deux mesures, la première à zéro.
    pub step: f64,
    pub values: Vec<Option<f32>>,
}

/// Mesure toute une voix, bloc par bloc.
pub struct PitchReader {
    finder: PitchFinder,
    sample_rate: f64,
    /// Son en attente : le premier échantillon est `base`, négatif au début.
    pending: Vec<f32>,
    base: i64,
    received: usize,
    values: Vec<Option<f32>>,
}

impl PitchReader {
    pub fn new(sample_rate: u32) -> Self {
        let finder = PitchFinder::new(sample_rate, VOICE_RANGE);
        let before = finder.span() / 2;
        Self {
            pending: vec![0.0; before],
            base: -(before as i64),
            finder,
            sample_rate: f64::from(sample_rate),
            received: 0,
            values: Vec::new(),
        }
    }

    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        let mono = left
            .iter()
            .zip(right)
            .map(|(left, right)| 0.5 * (left + right));
        self.pending.extend(mono);
        self.received += left.len().min(right.len());
        self.read();
    }

    fn read(&mut self) {
        let span = self.finder.span();
        loop {
            let center = (self.values.len() as f64 * STEP_SECONDS * self.sample_rate) as i64;
            let from = (center - span as i64 / 2 - self.base) as usize;
            let Some(window) = self.pending.get(from..from + span) else {
                self.base += from.min(self.pending.len()) as i64;
                self.pending.drain(..from.min(self.pending.len()));
                return;
            };
            let pitch = self.finder.pitch(window);
            self.values.push(pitch.map(|pitch| pitch as f32));
        }
    }

    pub fn finish(mut self) -> PitchTrack {
        let wanted = (self.received as f64 / self.sample_rate / STEP_SECONDS) as usize;
        let length = self.pending.len() + 2 * self.finder.span();
        self.pending.resize(length, 0.0);
        self.read();
        self.values.truncate(wanted);
        PitchTrack {
            step: STEP_SECONDS,
            values: without_leaps(&self.values),
        }
    }
}

/// Retire les mesures isolées : une octave de trop sur une ou deux mesures.
fn without_leaps(values: &[Option<f32>]) -> Vec<Option<f32>> {
    let middle = |index: usize| {
        let value = values[index]?;
        let around = &values[index.saturating_sub(2)..(index + 3).min(values.len())];
        let mut around: Vec<f32> = around.iter().flatten().copied().collect();
        around.sort_by(f32::total_cmp);
        let median = around[around.len() / 2];
        // Une mesure seule au milieu du bruit n'est pas une note.
        (around.len() >= 3).then_some(if (value - median).abs() > 1.5 {
            median
        } else {
            value
        })
    };
    (0..values.len()).map(middle).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const RATE: u32 = 48_000;

    /// Voyelle chantée : les harmoniques de `pitch` (en demi-tons, selon le temps), plus
    /// fortes autour de 700 et 1 200 Hz.
    pub fn sing(seconds: f64, pitch: impl Fn(f64) -> f64) -> Vec<f32> {
        let rate = f64::from(RATE);
        let mut phase = 0.0;
        (0..(seconds * rate) as usize)
            .map(|index| {
                let frequency = frequency_of(pitch(index as f64 / rate));
                phase += frequency / rate;
                let partials = (1..=(6_000.0 / frequency) as usize).map(|rank| {
                    let at = frequency * rank as f64;
                    let near = |formant: f64, width: f64| (-((at - formant) / width).powi(2)).exp();
                    let level =
                        0.15 / rank as f64 + near(700.0, 130.0) + 0.5 * near(1_200.0, 150.0);
                    level * (std::f64::consts::TAU * phase * rank as f64).sin()
                });
                (0.15 * partials.sum::<f64>()) as f32
            })
            .collect()
    }

    pub fn read(sound: &[f32]) -> PitchTrack {
        let mut reader = PitchReader::new(RATE);
        for block in sound.chunks(1_000) {
            reader.push(block, block);
        }
        reader.finish()
    }

    #[test]
    fn a_note_is_measured_to_a_cent() {
        for (range, pitches) in [(25.0..1_500.0, 23..88), (VOICE_RANGE, 36..84)] {
            let mut finder = PitchFinder::new(RATE, range);
            for pitch in pitches.step_by(5) {
                for cents in [0.0, 0.33] {
                    let wanted = f64::from(pitch) + cents;
                    let sound = sing(0.2, |_| wanted);
                    let found = finder.pitch(&sound[..finder.span()]).unwrap();
                    assert!((found - wanted).abs() < 0.02, "{wanted} lu {found}");
                }
            }
        }
    }

    #[test]
    fn noise_and_silence_have_no_pitch() {
        let mut seed = 7_u32;
        let noise: Vec<f32> = (0..RATE)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                seed as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        for sound in [noise, vec![0.0; RATE as usize], vec![0.3; RATE as usize]] {
            let track = read(&sound);
            assert_eq!(track.values.len(), 100);
            assert!(track.values.iter().all(Option::is_none));
        }
    }

    #[test]
    fn a_voice_is_followed_over_time() {
        let pitch = |time: f64| 57.0 + 4.0 * time + 0.4 * (time * 35.0).sin();
        let track = read(&sing(2.0, pitch));
        assert_eq!((track.step, track.values.len()), (0.01, 200));
        for (index, value) in track.values.iter().enumerate().skip(3).take(194) {
            let wanted = pitch(index as f64 * 0.01) as f32;
            let found = value.unwrap();
            assert!(
                (found - wanted).abs() < 0.1,
                "{index} : {found} pour {wanted}"
            );
        }
    }
}

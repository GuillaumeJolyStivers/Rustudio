//! Limiteur du mixage général : aucun échantillon ne dépasse le plafond. Il regarde
//! un peu en avant pour baisser le volume avant une crête, sans la déformer.

use serde::{Deserialize, Serialize};

use crate::dsp::{db_to_gain, gain_to_db};
use crate::true_peak::TruePeak;

const LOOKAHEAD_SECONDS: f32 = 0.0015;
const RELEASE_SECONDS: f32 = 0.1;
/// Le gain qui bouge déplace un peu les crêtes entre les échantillons.
const TRUE_PEAK_MARGIN_DB: f32 = 0.05;

pub const CEILING_RANGE: std::ops::RangeInclusive<f32> = -12.0..=0.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimiterSettings {
    pub enabled: bool,
    pub ceiling_db: f32,
    /// Tient compte des crêtes entre les échantillons. Absent des anciens projets, qui
    /// gardent leur son.
    #[serde(default)]
    pub true_peak: bool,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -1.0,
            true_peak: true,
        }
    }
}

impl LimiterSettings {
    pub fn sanitized(self) -> Self {
        // `max` puis `min` écartent aussi NaN.
        let ceiling_db = self.ceiling_db.max(*CEILING_RANGE.start());
        Self {
            ceiling_db: ceiling_db.min(*CEILING_RANGE.end()),
            ..self
        }
    }
}

/// Le gain voulu par chaque échantillon vaut pour toute la fenêtre qui l'entoure, puis
/// est lissé sur une fenêtre de même longueur : à l'instant de la crête, la moyenne ne
/// contient que des gains assez bas pour elle.
pub struct Limiter {
    settings: LimiterSettings,
    ceiling: f32,
    release: f32,
    detector: TruePeak,
    /// Son retardé, et gain demandé par chaque échantillon.
    delay: Box<[[f32; 2]]>,
    wanted: Box<[f32]>,
    /// Gains à moyenner, et leur somme.
    held: Box<[f32]>,
    sum: f64,
    envelope: f32,
    position: usize,
    /// Rien n'est passé depuis la remise à zéro.
    fresh: bool,
}

impl Limiter {
    pub fn new(rate: f32) -> Self {
        let window = ((LOOKAHEAD_SECONDS * rate) as usize).max(2);
        Self {
            settings: LimiterSettings::default(),
            ceiling: 1.0,
            release: 1.0 - (-1.0 / (RELEASE_SECONDS * rate)).exp(),
            detector: TruePeak::new(),
            delay: vec![[0.0; 2]; window].into_boxed_slice(),
            wanted: vec![1.0; window].into_boxed_slice(),
            held: vec![1.0; window].into_boxed_slice(),
            sum: window as f64,
            envelope: 1.0,
            position: 0,
            fresh: true,
        }
    }

    pub fn configure(&mut self, settings: LimiterSettings) {
        let settings = settings.sanitized();
        let state = |settings: &LimiterSettings| (settings.enabled, settings.true_peak);
        if state(&settings) != state(&self.settings) {
            self.fresh = false;
            self.reset();
        }
        self.settings = settings;
        let margin = if settings.true_peak {
            TRUE_PEAK_MARGIN_DB
        } else {
            0.0
        };
        self.ceiling = db_to_gain(settings.ceiling_db - margin);
    }

    pub fn settings(&self) -> &LimiterSettings {
        &self.settings
    }

    pub fn latency(&self) -> usize {
        Self::latency_with(&self.settings, self.delay.len())
    }

    /// Retard qu'auraient ces réglages.
    pub(crate) fn latency_of(&self, settings: &LimiterSettings) -> usize {
        Self::latency_with(settings, self.delay.len())
    }

    fn latency_with(settings: &LimiterSettings, window: usize) -> usize {
        match (settings.enabled, settings.true_peak) {
            (false, _) => 0,
            (true, false) => window - 1,
            (true, true) => window - 1 + TruePeak::LATENCY,
        }
    }

    pub fn reset(&mut self) {
        if std::mem::replace(&mut self.fresh, true) {
            return;
        }
        self.detector.reset();
        self.delay.fill([0.0; 2]);
        self.wanted.fill(1.0);
        self.held.fill(1.0);
        self.sum = self.held.len() as f64;
        self.envelope = 1.0;
        self.position = 0;
    }

    /// Renvoie la plus forte réduction, en dB, positive.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> f32 {
        if !self.settings.enabled {
            return 0.0;
        }
        self.fresh = false;
        let window = self.delay.len();
        let mut lowest = 1.0_f32;
        for (left, right) in left.iter_mut().zip(right) {
            let (frame, peak) = if self.settings.true_peak {
                let found = self.detector.next([*left, *right]);
                (found.frame, found.peak)
            } else {
                ([*left, *right], left.abs().max(right.abs()))
            };
            let wanted = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };
            self.wanted[self.position] = wanted;
            // Le cas courant, sans rien à limiter, évite de relire la fenêtre.
            let minimum = if self.envelope == 1.0 && wanted == 1.0 {
                1.0
            } else {
                self.wanted.iter().copied().fold(1.0, f32::min)
            };
            self.envelope = if minimum < self.envelope {
                minimum
            } else {
                let next = self.envelope + (minimum - self.envelope) * self.release;
                if next > 0.999_99 { 1.0 } else { next }
            };
            let old = std::mem::replace(&mut self.held[self.position], self.envelope);
            self.sum += f64::from(self.envelope) - f64::from(old);

            self.delay[self.position] = frame;
            self.position += 1;
            if self.position == window {
                self.position = 0;
                // Les arrondis ne s'accumulent pas plus d'une fenêtre.
                self.sum = self.held.iter().copied().map(f64::from).sum();
            }
            let gain = ((self.sum / window as f64) as f32).min(1.0);
            lowest = lowest.min(gain);
            let delayed = self.delay[self.position];
            // Le dernier arrondi du produit peut dépasser d'un rien.
            let limit = |sample: f32| (sample * gain).clamp(-self.ceiling, self.ceiling);
            [*left, *right] = delayed.map(limit);
        }
        -gain_to_db(lowest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::true_peak::TruePeakMeter;

    const RATE: f32 = 48_000.0;

    fn limiter(ceiling_db: f32) -> Limiter {
        let mut limiter = Limiter::new(RATE);
        limiter.configure(LimiterSettings {
            enabled: true,
            ceiling_db,
            true_peak: false,
        });
        limiter
    }

    fn harsh() -> Vec<f32> {
        // Des sinus aigus et forts, un choc, et des carrés : tout ce qui dépasse entre
        // deux échantillons.
        (0..48_000)
            .map(|i| {
                let t = i as f32;
                let square = if i % 109 < 54 { 1.2 } else { -1.2 };
                let swell = 1.5 + (t * 0.000_9).sin();
                swell * ((t * 1.571 + 0.7).sin() + (t * 2.2).sin()) + square
            })
            .collect()
    }

    #[test]
    fn true_peaks_stay_under_the_ceiling() {
        let true_peak = |samples: &[f32]| {
            let mut meter = TruePeakMeter::default();
            meter.push(samples, samples);
            gain_to_db(meter.finish())
        };
        for enabled in [false, true] {
            let mut limiter = Limiter::new(RATE);
            limiter.configure(LimiterSettings {
                enabled: true,
                ceiling_db: -1.0,
                true_peak: enabled,
            });
            let (mut left, mut right) = (harsh(), harsh());
            limiter.process(&mut left, &mut right);
            // Le début du son, brusque, compte aussi ; pas la coupure de la fin.
            left.truncate(47_000);
            let found = true_peak(&left);
            assert_eq!(found <= -1.0, enabled, "{found} dB");
            assert!(found > -1.6, "{found} dB");
        }
    }

    #[test]
    fn the_announced_delay_is_the_real_one() {
        for true_peak in [false, true] {
            let mut limiter = Limiter::new(RATE);
            limiter.configure(LimiterSettings {
                enabled: true,
                ceiling_db: -1.0,
                true_peak,
            });
            let mut left = vec![0.0; 500];
            left[10] = 0.5;
            let mut right = left.clone();
            limiter.process(&mut left, &mut right);
            assert_eq!(left[10 + limiter.latency()], 0.5);
        }
    }

    #[test]
    fn an_old_project_keeps_its_limiter() {
        let old: LimiterSettings =
            serde_json::from_str(r#"{"enabled":true,"ceiling_db":-1.0}"#).unwrap();
        assert!(!old.true_peak && LimiterSettings::default().true_peak);
    }

    #[test]
    fn nothing_goes_over_the_ceiling_and_quiet_sound_is_untouched() {
        let mut limiter = limiter(-1.0);
        let latency = limiter.latency();
        let quiet: Vec<f32> = (0..4_800).map(|i| 0.5 * (i as f32 * 0.03).sin()).collect();
        let (mut left, mut right) = (quiet.clone(), quiet.clone());
        assert_eq!(limiter.process(&mut left, &mut right), 0.0);
        assert_eq!(left[latency..], quiet[..4_800 - latency]);

        // Un mélange de crêtes brusques et d'un son bien trop fort.
        let input: Vec<f32> = (0..48_000)
            .map(|i| {
                let burst = if i % 5_000 < 40 { 6.0 } else { 1.0 };
                burst * (i as f32 * 0.09).sin() * (1.0 + (i as f32 * 0.0007).sin())
            })
            .collect();
        let (mut left, mut right) = (input.clone(), vec![0.0; 48_000]);
        let mut strongest = 0.0_f32;
        for (left, right) in left.chunks_mut(97).zip(right.chunks_mut(97)) {
            strongest = strongest.max(limiter.process(left, right));
        }
        let ceiling = db_to_gain(-1.0);
        assert!(left.iter().all(|sample| sample.abs() <= ceiling));
        assert!((15.0..25.0).contains(&strongest), "{strongest} dB");
        // Sans être écrasé : le gain ne tombe pas à cause de l'arrondi des sommes.
        let peak = left[24_000..].iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        assert!(peak > 0.8 * ceiling);
        // La forme suit celle de l'entrée : le gain ne change jamais de plus que ce
        // qu'une fenêtre permet.
        let gains: Vec<f32> = (0..47_000)
            .filter(|i| input[*i].abs() > 0.3)
            .map(|i| left[i + latency] / input[i])
            .collect();
        assert!(gains.iter().all(|gain| *gain > 0.05 && *gain <= 1.000_1));
    }
}

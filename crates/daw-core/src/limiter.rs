//! Limiteur du mixage général : aucun échantillon ne dépasse le plafond. Il regarde
//! un peu en avant pour baisser le volume avant une crête, sans la déformer.

use serde::{Deserialize, Serialize};

use crate::dsp::{db_to_gain, gain_to_db};

const LOOKAHEAD_SECONDS: f32 = 0.0015;
const RELEASE_SECONDS: f32 = 0.1;

pub const CEILING_RANGE: std::ops::RangeInclusive<f32> = -12.0..=0.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimiterSettings {
    pub enabled: bool,
    pub ceiling_db: f32,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -1.0,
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
pub(crate) struct Limiter {
    settings: LimiterSettings,
    ceiling: f32,
    release: f32,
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
        if settings.enabled != self.settings.enabled {
            self.fresh = false;
            self.reset();
        }
        self.settings = settings;
        self.ceiling = db_to_gain(settings.ceiling_db);
    }

    pub fn settings(&self) -> &LimiterSettings {
        &self.settings
    }

    pub fn latency(&self) -> usize {
        if self.settings.enabled {
            self.delay.len() - 1
        } else {
            0
        }
    }

    pub fn reset(&mut self) {
        if std::mem::replace(&mut self.fresh, true) {
            return;
        }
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
            let peak = left.abs().max(right.abs());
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

            self.delay[self.position] = [*left, *right];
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

    const RATE: f32 = 48_000.0;

    fn limiter(ceiling_db: f32) -> Limiter {
        let mut limiter = Limiter::new(RATE);
        limiter.configure(LimiterSettings {
            enabled: true,
            ceiling_db,
        });
        limiter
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

//! Crête vraie : la plus haute valeur que le son atteint entre les échantillons, une fois
//! rendu à l'oreille. La norme ITU-R BS.1770 l'estime sur le son suréchantillonné quatre
//! fois ; ici, huit fois, pour ne presque rien manquer dans l'aigu.

use std::f64::consts::PI;

/// Points estimés par intervalle, l'échantillon compris.
const PHASES: usize = 8;
/// Échantillons lus autour de chaque intervalle, autant avant qu'après.
const TAPS: usize = 32;
/// Atténuation des bords de la fenêtre de Kaiser.
const BETA: f64 = 7.0;

/// Un échantillon ressorti, et la plus haute crête des intervalles qui le touchent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Peaked {
    pub frame: [f32; 2],
    pub peak: f32,
}

/// Interpole le son au fil de l'eau. Temps réel.
pub(crate) struct TruePeak {
    /// Poids de chaque échantillon lu, pour toutes les phases à la fois.
    kernels: Box<[[f32; PHASES]; TAPS]>,
    /// Chaque échantillon est écrit deux fois : la fenêtre se lit toujours d'un trait.
    history: Box<[[f32; 2]; 2 * TAPS]>,
    at: usize,
    /// Crête de l'intervalle précédent.
    before: f32,
    fresh: bool,
}

impl TruePeak {
    /// Retard du son ressorti.
    pub const LATENCY: usize = TAPS / 2;

    pub fn new() -> Self {
        let mut kernels = Box::new([[0.0; PHASES]; TAPS]);
        for phase in 0..PHASES {
            let middle = (TAPS / 2 - 1) as f64 + phase as f64 / PHASES as f64;
            let weight = |tap: usize| {
                let away = tap as f64 - middle;
                let edge = away / (TAPS as f64 / 2.0);
                let window = bessel(BETA * (1.0 - edge * edge).max(0.0).sqrt()) / bessel(BETA);
                sinc(away) * window
            };
            let sum: f64 = (0..TAPS).map(weight).sum();
            for (tap, kernel) in kernels.iter_mut().enumerate() {
                kernel[phase] = (weight(tap) / sum) as f32;
            }
        }
        Self {
            kernels,
            history: Box::new([[0.0; 2]; 2 * TAPS]),
            at: 0,
            before: 0.0,
            fresh: true,
        }
    }

    pub fn reset(&mut self) {
        if !std::mem::replace(&mut self.fresh, true) {
            self.history.fill([0.0; 2]);
            self.at = 0;
            self.before = 0.0;
        }
    }

    pub fn next(&mut self, frame: [f32; 2]) -> Peaked {
        self.fresh = false;
        self.history[self.at] = frame;
        self.history[self.at + TAPS] = frame;
        self.at = (self.at + 1) % TAPS;
        let window = &self.history[self.at..self.at + TAPS];
        let mut points = [[0.0_f32; PHASES]; 2];
        for (kernel, [left, right]) in self.kernels.iter().zip(window) {
            for (point, weight) in points[0].iter_mut().zip(kernel) {
                *point += left * weight;
            }
            for (point, weight) in points[1].iter_mut().zip(kernel) {
                *point += right * weight;
            }
        }
        let after = points
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, point| peak.max(point.abs()));
        let frame = window[TAPS / 2 - 1];
        let own = frame[0].abs().max(frame[1].abs());
        let peak = own.max(after).max(self.before);
        self.before = after;
        Peaked { frame, peak }
    }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1.0e-9 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

/// Fonction de Bessel modifiée d'ordre zéro.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

/// Crête vraie d'un programme entier.
pub struct TruePeakMeter {
    detector: TruePeak,
    peak: f32,
}

impl Default for TruePeakMeter {
    fn default() -> Self {
        Self {
            detector: TruePeak::new(),
            peak: 0.0,
        }
    }
}

impl TruePeakMeter {
    /// Temps réel.
    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        for (left, right) in left.iter().zip(right) {
            let found = self.detector.next([*left, *right]);
            // `max` écarte NaN.
            self.peak = self.peak.max(found.peak);
        }
    }

    /// La plus haute valeur depuis le dernier appel, sans la toute fin encore en route.
    pub(crate) fn take(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// Valeur linéaire, fin du son comprise.
    pub fn finish(mut self) -> f32 {
        self.push(&[0.0; TAPS], &[0.0; TAPS]);
        self.peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(signal: impl Iterator<Item = f32>) -> f32 {
        let samples: Vec<f32> = signal.collect();
        let mut meter = TruePeakMeter::default();
        meter.push(&samples, &vec![0.0; samples.len()]);
        meter.finish()
    }

    fn tone(cycles: f64, phase: f64) -> impl Iterator<Item = f32> {
        (0..9_600).map(move |i| {
            let fade = (f64::from(i.min(9_599 - i)) / 960.0).min(1.0);
            (fade * ((f64::from(i) * cycles + phase) * std::f64::consts::TAU).sin()) as f32
        })
    }

    #[test]
    fn peaks_between_the_samples_are_found() {
        // Un quart de la fréquence d'échantillonnage : chaque échantillon tombe à 0,707.
        let samples = tone(0.25, 0.125).fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!((samples - 0.707).abs() < 0.001);
        assert!((measure(tone(0.25, 0.125)) - 1.0).abs() < 0.005);
        // Jusqu'à 20 kHz à 48 kHz, à toute phase, moins de 0,2 dB d'écart.
        for cycles in [0.01, 0.1, 0.2, 0.3, 0.37, 20.0 / 48.0] {
            for phase in [0.0, 0.05, 0.11, 0.2] {
                let peak = measure(tone(cycles, phase));
                assert!((0.98..1.01).contains(&peak), "{cycles} {phase} : {peak}");
            }
        }
    }

    #[test]
    fn the_sound_comes_out_late_and_untouched() {
        let mut detector = TruePeak::new();
        for i in 0..200 {
            let out = detector.next([i as f32, -(i as f32)]);
            let expected = (i as f32 - TruePeak::LATENCY as f32).max(0.0);
            assert_eq!(out.frame, [expected, -expected]);
            assert!(out.peak >= expected);
        }
        detector.reset();
        assert_eq!(detector.next([0.0; 2]).peak, 0.0);
    }
}

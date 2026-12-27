use std::f64::consts::TAU;

use crate::transport::BEATS_PER_BAR;

const BEAT_HZ: f64 = 1_000.0;
const BAR_HZ: f64 = 1_500.0;
const LEVEL: f32 = 0.25;
const DECAY_SECONDS: f64 = 0.008;
/// Au-delà, le clic est inaudible (environ -80 dB sous son attaque).
const CLICK_SECONDS: f64 = 0.075;

/// Clics synthétisés sur chaque temps, plus aigus en début de mesure.
pub(crate) struct Metronome {
    sample_rate: f64,
    decay: f32,
    /// Prochain temps, en échantillons depuis le début du projet.
    next_beat: u64,
    next_is_bar: bool,
    remaining: usize,
    phase: f64,
    phase_step: f64,
    envelope: f32,
}

impl Metronome {
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = f64::from(sample_rate);
        Self {
            sample_rate,
            decay: (-1.0 / (DECAY_SECONDS * sample_rate)).exp() as f32,
            next_beat: 0,
            next_is_bar: true,
            remaining: 0,
            phase: 0.0,
            phase_step: 0.0,
            envelope: 0.0,
        }
    }

    /// Coupe le clic en cours.
    pub fn silence(&mut self) {
        self.remaining = 0;
    }

    /// Cherche le premier temps à partir de `position`. Chaque temps est calculé
    /// depuis le début du projet : l'erreur d'arrondi ne s'accumule jamais.
    pub fn locate(&mut self, position: u64, tempo: f32) {
        let beat_length = 60.0 * self.sample_rate / f64::from(tempo);
        let frame = |beat: u64| (beat as f64 * beat_length).round() as u64;
        let mut beat = (position as f64 / beat_length) as u64;
        // Un pas suffit ; deux couvrent les arrondis.
        for _ in 0..2 {
            if frame(beat) < position {
                beat += 1;
            }
        }
        self.next_beat = frame(beat);
        self.next_is_bar = beat.is_multiple_of(BEATS_PER_BAR);
    }

    /// Échantillon à `position`. Un clic commencé va jusqu'au bout même si
    /// `enabled` devient faux.
    #[inline]
    pub fn next_sample(&mut self, position: u64, enabled: bool) -> f32 {
        if enabled && position == self.next_beat {
            let pitch = if self.next_is_bar { BAR_HZ } else { BEAT_HZ };
            self.remaining = (CLICK_SECONDS * self.sample_rate) as usize;
            self.phase = 0.0;
            self.phase_step = pitch / self.sample_rate;
            self.envelope = LEVEL;
        }
        if self.remaining == 0 {
            return 0.0;
        }
        self.remaining -= 1;
        let sample = (self.phase * TAU).sin() as f32 * self.envelope;
        self.phase = (self.phase + self.phase_step).fract();
        self.envelope *= self.decay;
        sample
    }
}

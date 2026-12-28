//! Porte de bruit : coupe ce qui passe sous un seuil.

use crate::dsp::{db_to_gain, gain_to_db};
use crate::effects::{GATE_RANGE_RANGE, GateSettings};

/// L'ouverture est un court fondu : sans lui, elle ferait un clic.
const ATTACK_SECONDS: f32 = 0.001;
/// La porte se referme plus bas qu'elle ne s'ouvre : un son qui hésite autour du
/// seuil ne la fait pas battre.
const HYSTERESIS_DB: f32 = 4.0;
/// Écart sous lequel le gain est arrivé.
const SNAP: f32 = 1.0e-5;

pub(crate) struct Gate {
    rate: f32,
    settings: GateSettings,
    /// Niveaux d'ouverture et de fermeture.
    opens_at: f32,
    closes_at: f32,
    /// Gain une fois fermée.
    floor: f32,
    hold_frames: u32,
    attack: f32,
    release: f32,
    /// Échantillons pendant lesquels elle reste encore ouverte.
    held: u32,
    open: bool,
    gain: f32,
}

impl Gate {
    pub fn new(rate: f32) -> Self {
        let mut gate = Self {
            rate,
            settings: GateSettings::default(),
            opens_at: 0.0,
            closes_at: 0.0,
            floor: 0.0,
            hold_frames: 0,
            attack: 1.0 - (-1.0 / (ATTACK_SECONDS * rate)).exp(),
            release: 0.0,
            held: 0,
            open: false,
            gain: 1.0,
        };
        gate.configure(&GateSettings::default());
        gate
    }

    pub fn configure(&mut self, settings: &GateSettings) {
        self.settings = *settings;
        self.opens_at = db_to_gain(settings.threshold_db);
        self.closes_at = db_to_gain(settings.threshold_db - HYSTERESIS_DB);
        self.floor = if settings.range_db <= *GATE_RANGE_RANGE.start() {
            0.0
        } else {
            db_to_gain(settings.range_db)
        };
        self.hold_frames = (settings.hold_ms * self.rate / 1_000.0) as u32;
        self.release = 1.0 - (-1_000.0 / (settings.release_ms * self.rate)).exp();
    }

    pub fn is_idle(&self) -> bool {
        !self.settings.enabled && self.gain == 1.0
    }

    pub fn reset(&mut self) {
        self.open = false;
        self.held = 0;
        self.gain = if self.settings.enabled {
            self.floor
        } else {
            1.0
        };
    }

    /// Les deux canaux partagent le même gain : l'image stéréo ne bouge pas. Renvoie
    /// la plus forte réduction, en dB. Temps réel.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> f32 {
        if self.is_idle() {
            return 0.0;
        }
        let mut lowest = 1.0_f32;
        for (left, right) in left.iter_mut().zip(right) {
            let level = left.abs().max(right.abs());
            if level >= self.opens_at || (self.open && level >= self.closes_at) {
                self.open = true;
                self.held = self.hold_frames;
            } else if self.held > 0 {
                self.held -= 1;
            } else {
                self.open = false;
            }
            let (target, speed) = if self.open || !self.settings.enabled {
                (1.0, self.attack)
            } else {
                (self.floor, self.release)
            };
            self.gain += (target - self.gain) * speed;
            if (target - self.gain).abs() < SNAP {
                self.gain = target;
            }
            *left *= self.gain;
            *right *= self.gain;
            lowest = lowest.min(self.gain);
        }
        -gain_to_db(lowest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    fn gate(settings: GateSettings) -> Gate {
        let mut gate = Gate::new(RATE);
        gate.configure(&settings);
        gate.reset();
        gate
    }

    fn run(gate: &mut Gate, level: f32, frames: usize) -> Vec<f32> {
        let mut left: Vec<f32> = (0..frames)
            .map(|i| (std::f32::consts::TAU * 100.0 * i as f32 / RATE).sin() * level)
            .collect();
        let mut right = left.clone();
        for (left, right) in left.chunks_mut(77).zip(right.chunks_mut(77)) {
            gate.process(left, right);
        }
        assert_eq!(left, right);
        left
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
    }

    #[test]
    fn it_keeps_the_sound_and_removes_the_noise() {
        let settings = GateSettings {
            enabled: true,
            threshold_db: -30.0,
            hold_ms: 20.0,
            release_ms: 20.0,
            ..Default::default()
        };
        let mut open = gate(settings);
        // -40 dB, puis -6 dB, puis de nouveau -40 dB.
        assert_eq!(peak(&run(&mut open, 0.01, 9_600)), 0.0);
        let loud = run(&mut open, 0.5, 9_600);
        assert!((peak(&loud[4_800..]) - 0.5).abs() < 1.0e-4);
        let quiet = run(&mut open, 0.01, 48_000);
        // Encore ouverte pendant le maintien.
        assert!(peak(&quiet[..800]) > 0.009);
        assert_eq!(peak(&quiet[24_000..]), 0.0);

        let mut partial = gate(GateSettings {
            range_db: -12.0,
            ..settings
        });
        let quiet = run(&mut partial, 0.01, 9_600);
        assert!((gain_to_db(peak(&quiet)) + 52.0).abs() < 0.1);
    }

    #[test]
    fn a_level_between_the_two_thresholds_does_not_flutter() {
        let mut gate = gate(GateSettings {
            enabled: true,
            threshold_db: -20.0,
            hold_ms: 20.0,
            ..Default::default()
        });
        assert_eq!(peak(&run(&mut gate, 0.08, 9_600)), 0.0);
        run(&mut gate, 0.2, 4_800);
        let held = run(&mut gate, 0.08, 48_000);
        assert!((peak(&held[43_200..]) - 0.08).abs() < 1.0e-4);
    }

    #[test]
    fn switching_it_off_opens_it_then_costs_nothing() {
        let mut gate = gate(GateSettings {
            enabled: true,
            ..Default::default()
        });
        run(&mut gate, 0.0, 480);
        gate.configure(&GateSettings::default());
        let input = run(&mut gate, 0.001, 4_800);
        assert!((peak(&input[2_400..]) - 0.001).abs() < 1.0e-6);
        assert!(gate.is_idle());
    }
}

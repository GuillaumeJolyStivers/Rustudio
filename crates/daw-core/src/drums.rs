//! Batterie intégrée : des sons calculés, toujours les mêmes, sans aucun fichier.

use std::f32::consts::TAU;

use serde::{Deserialize, Serialize};

use crate::clip::AudioClip;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Drum {
    Kick,
    Snare,
    Rim,
    Clap,
    ClosedHat,
    OpenHat,
    Tom,
    Crash,
    Ride,
    Cowbell,
}

impl Drum {
    pub const ALL: [Self; 10] = [
        Self::Kick,
        Self::Snare,
        Self::Rim,
        Self::Clap,
        Self::ClosedHat,
        Self::OpenHat,
        Self::Tom,
        Self::Crash,
        Self::Ride,
        Self::Cowbell,
    ];

    fn seconds(self) -> f32 {
        match self {
            Self::Rim | Self::ClosedHat => 0.12,
            Self::Snare | Self::Clap | Self::Cowbell => 0.35,
            Self::Kick | Self::OpenHat => 0.5,
            Self::Tom => 0.6,
            Self::Ride => 1.6,
            Self::Crash => 2.2,
        }
    }

    /// Calcule le son. Hors du thread audio.
    pub fn render(self, sample_rate: u32) -> AudioClip {
        let rate = sample_rate as f32;
        let frames = (self.seconds() * rate) as usize;
        let mut noise = Noise(0x9e37_79b9 ^ (self as u32 + 1).wrapping_mul(0x85eb_ca51));
        let mut bright = HighPass::default();
        let mut phase = 0.0_f32;
        let mut samples: Vec<f32> = (0..frames)
            .map(|index| {
                let time = index as f32 / rate;
                let fall = |seconds: f32| (-time / seconds).exp();
                // Son dont la hauteur descend de `from` à `to`.
                let mut sweep = |from: f32, to: f32, seconds: f32| {
                    phase = (phase + (to + (from - to) * fall(seconds)) / rate).fract();
                    (phase * TAU).sin()
                };
                let mut hiss = |cutoff: f32| bright.process(noise.next(), cutoff, rate);
                // Partiels sans rapport simple entre eux : un timbre de métal.
                let metal = |base: f32| {
                    let partials = [1.0, 1.342, 1.503, 1.811, 2.147, 2.671];
                    let square = |ratio: f32| {
                        let phase = (time * base * ratio).fract();
                        if phase < 0.5 { 1.0 } else { -1.0 }
                    };
                    partials.into_iter().map(square).sum::<f32>() / 6.0
                };
                match self {
                    Self::Kick => {
                        sweep(190.0, 48.0, 0.035) * fall(0.13) + hiss(2_000.0) * fall(0.004) * 0.3
                    }
                    Self::Snare => {
                        sweep(260.0, 185.0, 0.02) * fall(0.06) * 0.6
                            + hiss(1_500.0) * fall(0.075) * 0.7
                    }
                    Self::Rim => {
                        (sweep(1_700.0, 1_650.0, 0.01) + hiss(3_000.0) * 0.4) * fall(0.012)
                    }
                    Self::Clap => {
                        // Trois mains presque ensemble, puis la salle.
                        let bursts = [0.0, 0.011, 0.023].into_iter();
                        let mut bursts = bursts.filter(|start| time >= *start);
                        let last = bursts.next_back().unwrap_or(0.0);
                        let burst = (-(time - last) / 0.006).exp();
                        hiss(1_100.0) * (burst * 0.8 + fall(0.08) * 0.35)
                    }
                    Self::ClosedHat => (hiss(7_500.0) + metal(540.0) * 0.25) * fall(0.022) * 0.7,
                    Self::OpenHat => (hiss(7_000.0) + metal(540.0) * 0.25) * fall(0.13) * 0.6,
                    Self::Tom => sweep(190.0, 110.0, 0.06) * fall(0.17),
                    Self::Crash => {
                        (hiss(4_500.0) + metal(430.0) * 0.3) * (fall(0.55) * 0.5 + fall(0.05) * 0.3)
                    }
                    Self::Ride => {
                        hiss(8_000.0) * fall(0.4) * 0.2 + metal(620.0) * fall(0.35) * 0.35
                    }
                    Self::Cowbell => {
                        let square = |hertz: f32| {
                            if (time * hertz).fract() < 0.5 {
                                0.5
                            } else {
                                -0.5
                            }
                        };
                        (square(562.0) + square(845.0)) * (fall(0.09) * 0.5 + fall(0.01) * 0.3)
                    }
                }
            })
            .collect();
        // Une fin nette, sans clic.
        let tail = (0.01 * rate) as usize;
        for (index, sample) in samples.iter_mut().rev().take(tail).enumerate() {
            *sample *= index as f32 / tail as f32;
        }
        let peak = samples
            .iter()
            .fold(1.0e-6_f32, |peak, sample| peak.max(sample.abs()));
        for sample in &mut samples {
            *sample *= 0.7 / peak;
        }
        AudioClip::mono(samples)
    }
}

/// Bruit toujours identique (xorshift).
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Passe-haut à deux étages du premier ordre.
#[derive(Default)]
struct HighPass([f32; 2]);

impl HighPass {
    fn process(&mut self, mut input: f32, cutoff: f32, rate: f32) -> f32 {
        let amount = 1.0 - (-TAU * cutoff / rate).exp();
        for state in &mut self.0 {
            *state += (input - *state) * amount;
            input -= *state;
        }
        input
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drum_is_clean_and_repeatable() {
        for drum in Drum::ALL {
            let clip = drum.render(44_100);
            let (samples, _) = clip.samples().unwrap();
            let peak = samples.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
            assert!((peak - 0.7).abs() < 1.0e-4, "{drum:?} : {peak}");
            assert!(samples[samples.len() - 1].abs() < 1.0e-3, "{drum:?}");
            let mean = samples.iter().sum::<f32>() / samples.len() as f32;
            assert!(mean.abs() < 0.02, "{drum:?} : {mean}");
            assert_eq!(samples, drum.render(44_100).samples().unwrap().0);
        }
    }
}

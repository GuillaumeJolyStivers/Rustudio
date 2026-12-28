//! Effets qui bougent : chorus, phaser et trémolo, menés par une oscillation lente.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::dsp::Smoother;
use crate::effects::{ChorusSettings, PhaserSettings, Sweep, TremoloSettings};
use crate::space::Line;

const GLIDE_SECONDS: f32 = 0.02;
/// Une oscillation calée sur le tempo rejoint sa place en douceur après un saut.
const CATCH_UP_SECONDS: f64 = 0.05;
/// Retard moyen des voix du chorus, et son plus grand écart.
const CHORUS_SECONDS: f32 = 0.012;
const CHORUS_SPREAD_SECONDS: f32 = 0.008;
/// Deux voix opposées par côté ; la droite est décalée d'un quart de tour.
const CHORUS_VOICES: [[f32; 2]; 2] = [[0.0, 0.5], [0.25, 0.75]];
const CHORUS_LEVEL: f32 = 0.7;
const PHASER_STAGES: usize = 6;
const PHASER_CENTER_HZ: f32 = 800.0;
/// Plus grand écart autour du centre, en octaves.
const PHASER_OCTAVES: f32 = 2.2;

/// Instant du morceau entendu à l'endroit de l'effet.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    pub tempo: f32,
    /// Position en noires et en secondes ; `None` à l'arrêt.
    pub position: Option<(f64, f64)>,
}

/// Oscillation, en tours.
struct Lfo {
    rate: f64,
    sweep: Sweep,
    hz: Smoother,
    phase: f64,
    /// Rien n'a encore joué : la phase vient de la position dans le morceau.
    fresh: bool,
    /// Tours par échantillon ; `None` : selon `hz`.
    speed: Option<f64>,
    /// Écart à la place voulue.
    gap: f64,
}

impl Lfo {
    fn new(rate: f32) -> Self {
        let sweep = Sweep::default();
        Self {
            rate: f64::from(rate),
            hz: Smoother::new(sweep.rate_hz, GLIDE_SECONDS, rate),
            sweep,
            phase: 0.0,
            fresh: true,
            speed: None,
            gap: 0.0,
        }
    }

    fn configure(&mut self, sweep: &Sweep) {
        self.sweep = *sweep;
        self.hz.set_target(sweep.rate_hz);
    }

    fn reset(&mut self) {
        self.hz.snap();
        self.fresh = true;
        self.gap = 0.0;
    }

    /// À appeler au début de chaque bloc.
    fn begin(&mut self, moment: &Moment) {
        let quarters = f64::from(self.sweep.time.beats());
        self.speed = self
            .sweep
            .synced
            .then(|| f64::from(moment.tempo) / 60.0 / quarters / self.rate);
        let wanted = moment.position.map(|(beats, seconds)| {
            if self.sweep.synced {
                beats / quarters
            } else {
                seconds * f64::from(self.sweep.rate_hz)
            }
        });
        if self.fresh {
            self.phase = wanted.unwrap_or(0.0).rem_euclid(1.0);
            self.fresh = false;
        }
        self.gap = match wanted {
            Some(wanted) if self.sweep.synced => {
                let gap = wanted - self.phase;
                gap - gap.round()
            }
            // Libre, elle continue sur sa lancée.
            _ => 0.0,
        };
    }

    fn advance(&mut self) -> f32 {
        let phase = self.phase as f32;
        let hz = f64::from(self.hz.next_value());
        let caught = self.gap / (CATCH_UP_SECONDS * self.rate);
        self.gap -= caught;
        self.phase += self.speed.unwrap_or(hz / self.rate) + caught;
        self.phase -= self.phase.floor();
        phase
    }
}

fn sine(phase: f32) -> f32 {
    (phase * TAU).sin()
}

pub(crate) struct Chorus {
    rate: f32,
    lfo: Lfo,
    lines: [Line; 2],
    enabled: bool,
    depth: Smoother,
    mix: Smoother,
}

impl Chorus {
    pub fn new(rate: f32) -> Self {
        let longest = (CHORUS_SECONDS + CHORUS_SPREAD_SECONDS) * rate;
        let length = longest as usize + 4;
        Self {
            rate,
            lfo: Lfo::new(rate),
            lines: [Line::new(length), Line::new(length)],
            enabled: false,
            depth: Smoother::new(ChorusSettings::default().depth, GLIDE_SECONDS, rate),
            mix: Smoother::new(0.0, GLIDE_SECONDS, rate),
        }
    }

    pub fn configure(&mut self, settings: &ChorusSettings) {
        self.enabled = settings.enabled;
        self.lfo.configure(&settings.sweep);
        self.depth.set_target(settings.depth);
        self.mix
            .set_target(if settings.enabled { settings.mix } else { 0.0 });
    }

    pub fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    pub fn reset(&mut self) {
        self.lfo.reset();
        self.lines.iter_mut().for_each(Line::clear);
        self.depth.snap();
        self.mix.snap();
    }

    pub fn process(&mut self, moment: &Moment, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            self.reset();
            return;
        }
        self.lfo.begin(moment);
        for (left, right) in left.iter_mut().zip(right) {
            let phase = self.lfo.advance();
            let (depth, mix) = (self.depth.next_value(), self.mix.next_value());
            for ((sample, line), voices) in [left, right]
                .into_iter()
                .zip(&mut self.lines)
                .zip(CHORUS_VOICES)
            {
                line.write(*sample);
                let mut wet = 0.0;
                for voice in voices {
                    let spread = CHORUS_SPREAD_SECONDS * depth * sine(phase + voice);
                    wet += line.read_between((CHORUS_SECONDS + spread) * self.rate);
                }
                *sample += (wet * CHORUS_LEVEL - *sample) * mix;
            }
        }
    }
}

/// Un côté du phaser.
#[derive(Default)]
struct Cascade {
    states: [f32; PHASER_STAGES],
    last: f32,
}

pub(crate) struct Phaser {
    rate: f32,
    lfo: Lfo,
    sides: [Cascade; 2],
    enabled: bool,
    depth: Smoother,
    feedback: Smoother,
    mix: Smoother,
}

impl Phaser {
    pub fn new(rate: f32) -> Self {
        let settings = PhaserSettings::default();
        let smoother = |value| Smoother::new(value, GLIDE_SECONDS, rate);
        Self {
            rate,
            lfo: Lfo::new(rate),
            sides: Default::default(),
            enabled: false,
            depth: smoother(settings.depth),
            feedback: smoother(settings.feedback),
            mix: smoother(0.0),
        }
    }

    pub fn configure(&mut self, settings: &PhaserSettings) {
        self.enabled = settings.enabled;
        self.lfo.configure(&settings.sweep);
        self.depth.set_target(settings.depth);
        self.feedback.set_target(settings.feedback);
        self.mix
            .set_target(if settings.enabled { settings.mix } else { 0.0 });
    }

    pub fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    pub fn reset(&mut self) {
        self.lfo.reset();
        self.sides = Default::default();
        self.depth.snap();
        self.feedback.snap();
        self.mix.snap();
    }

    pub fn process(&mut self, moment: &Moment, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            self.reset();
            return;
        }
        self.lfo.begin(moment);
        for (left, right) in left.iter_mut().zip(right) {
            let phase = self.lfo.advance();
            let depth = self.depth.next_value();
            let feedback = self.feedback.next_value();
            let mix = self.mix.next_value();
            for ((sample, side), shift) in [left, right]
                .into_iter()
                .zip(&mut self.sides)
                .zip([0.0, 0.25])
            {
                let octaves = PHASER_OCTAVES * depth * sine(phase + shift);
                let hz = PHASER_CENTER_HZ * octaves.exp2();
                let angle = (PI * hz / self.rate).min(FRAC_PI_2 * 0.9).tan();
                let turn = (angle - 1.0) / (angle + 1.0);
                // Le retour renforce les creux ; l'entrée baisse pour garder le niveau.
                let mut wet = *sample * (1.0 - feedback * 0.5) + side.last * feedback;
                for state in &mut side.states {
                    let output = turn * wet + *state;
                    *state = wet - turn * output;
                    wet = output;
                }
                side.last = wet;
                *sample += (wet - *sample) * mix;
            }
        }
    }
}

pub(crate) struct Tremolo {
    lfo: Lfo,
    enabled: bool,
    depth: Smoother,
    /// 1 : les deux côtés s'opposent.
    spread: Smoother,
}

impl Tremolo {
    pub fn new(rate: f32) -> Self {
        Self {
            lfo: Lfo::new(rate),
            enabled: false,
            depth: Smoother::new(0.0, GLIDE_SECONDS, rate),
            spread: Smoother::new(0.0, GLIDE_SECONDS, rate),
        }
    }

    pub fn configure(&mut self, settings: &TremoloSettings) {
        self.enabled = settings.enabled;
        self.lfo.configure(&settings.sweep);
        self.depth.set_target(if settings.enabled {
            settings.depth
        } else {
            0.0
        });
        self.spread
            .set_target(if settings.alternate { 1.0 } else { 0.0 });
    }

    pub fn is_idle(&self) -> bool {
        !self.enabled && self.depth.is_at(0.0)
    }

    pub fn reset(&mut self) {
        self.lfo.reset();
        self.depth.snap();
        self.spread.snap();
    }

    pub fn process(&mut self, moment: &Moment, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            self.reset();
            return;
        }
        self.lfo.begin(moment);
        for (left, right) in left.iter_mut().zip(right) {
            // Au plus fort sur le temps.
            let wave = (self.lfo.advance() * TAU).cos();
            let (depth, spread) = (self.depth.next_value(), self.spread.next_value());
            let gain = |wave: f32| 1.0 - depth * (0.5 - 0.5 * wave);
            *left *= gain(wave);
            *right *= gain(wave * (1.0 - 2.0 * spread));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::SweepTime;

    const RATE: f32 = 48_000.0;

    fn at(frame: usize) -> Moment {
        let seconds = frame as f64 / f64::from(RATE);
        Moment {
            tempo: 120.0,
            position: Some((seconds * 2.0, seconds)),
        }
    }

    fn run(
        input: &[f32],
        block: usize,
        mut process: impl FnMut(&Moment, &mut [f32], &mut [f32]),
    ) -> [Vec<f32>; 2] {
        let mut sides = [input.to_vec(), input.to_vec()];
        let [left, right] = &mut sides;
        let blocks = left.chunks_mut(block).zip(right.chunks_mut(block));
        for (index, (left, right)) in blocks.enumerate() {
            process(&at(index * block), left, right);
        }
        sides
    }

    fn tremolo(alternate: bool) -> Tremolo {
        let mut tremolo = Tremolo::new(RATE);
        tremolo.configure(&TremoloSettings {
            enabled: true,
            depth: 1.0,
            alternate,
            sweep: Sweep {
                synced: true,
                time: SweepTime::Quarter,
                ..Default::default()
            },
        });
        tremolo.reset();
        tremolo
    }

    #[test]
    fn a_synced_tremolo_beats_with_the_tempo_whatever_the_blocks() {
        let input = vec![1.0; 48_000];
        let mut effect = tremolo(true);
        let [left, right] = run(&input, 128, |m, l, r| effect.process(m, l, r));
        // Une noire à 120 : 24 000 échantillons.
        assert!(left[0] > 0.999 && left[12_000] < 0.001 && left[24_000] > 0.999);
        assert!(right[0] < 0.001 && right[12_000] > 0.999);
        let mut other = tremolo(true);
        let [again, _] = run(&input, 77, |m, l, r| other.process(m, l, r));
        for (a, b) in left.iter().zip(&again) {
            assert!((a - b).abs() < 1.0e-4);
        }
    }

    #[test]
    fn a_jump_in_the_song_is_caught_up_without_a_click() {
        let mut effect = tremolo(false);
        let mut output = Vec::new();
        for (index, start) in [(0, 0), (1, 0), (2, 12_000)] {
            for block in 0..60 {
                let (mut left, mut right) = ([1.0; 128], [1.0; 128]);
                let frame = start + (index % 2 * 60 + block) * 128;
                effect.process(&at(frame), &mut left, &mut right);
                output.extend(left);
            }
        }
        let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(steps.fold(0.0, f32::max) < 1.0e-3);
        // Revenu à sa place : la phase suit de nouveau la position.
        let wanted = 0.5 + 0.5 * ((12_000 + 60 * 128 - 1) as f32 / 24_000.0 * TAU).cos();
        assert!((output.last().unwrap() - wanted).abs() < 0.03);
    }

    #[test]
    fn chorus_and_phaser_stay_bounded_and_vanish_when_switched_off() {
        let input: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut chorus = Chorus::new(RATE);
        let mut phaser = Phaser::new(RATE);
        let (mut a, mut b) = (ChorusSettings::default(), PhaserSettings::default());
        (a.enabled, b.enabled) = (true, true);
        (a.depth, b.depth, b.feedback) = (1.0, 1.0, 0.9);
        chorus.configure(&a);
        phaser.configure(&b);
        let mut block = 0;
        let [left, right] = run(&input, 128, |m, l, r| {
            if block == 500 {
                chorus.configure(&ChorusSettings::default());
                phaser.configure(&PhaserSettings::default());
            }
            block += 1;
            chorus.process(m, l, r);
            phaser.process(m, l, r);
        });
        let peak = left.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!(peak < 2.5 && left.iter().all(|s| s.is_finite()), "{peak}");
        assert!(left != right);
        let steps = left.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(steps.fold(0.0, f32::max) < 0.2);
        assert_eq!(left[80_000..], input[80_000..]);
        assert!(chorus.is_idle() && phaser.is_idle());
    }
}

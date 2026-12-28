//! Notes et synthétiseur d'une piste. Polyphonie fixe, allouée à la création.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::control::{BEND_SEMITONES, ControlEvent, Controller};
use crate::dsp::Smoother;
use crate::engine::INTERNAL_BLOCK;

const VOICES: usize = 16;
/// Niveau d'une note à pleine vélocité : quelques accords tiennent sans saturer.
const VOICE_LEVEL: f32 = 0.25;
/// Niveau où une note qui s'éteint est considérée comme finie (-80 dB).
const SILENCE: f32 = 1.0e-4;
const GLIDE_SECONDS: f32 = 0.02;
/// Lissage des molettes, qui avancent par marches.
const CONTROL_SECONDS: f32 = 0.003;
const VIBRATO_HZ: f32 = 5.5;
/// Vibrato de la molette de modulation au maximum, de chaque côté.
const VIBRATO_SEMITONES: f32 = 0.5;

pub const MAX_PITCH: u8 = 127;
pub const ENVELOPE_RANGE: RangeInclusive<f32> = 1.0..=5_000.0;
pub const CUTOFF_RANGE: RangeInclusive<f32> = 40.0..=20_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Wave {
    Sine,
    Triangle,
    #[default]
    Saw,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthSettings {
    pub wave: Wave,
    pub attack_ms: f32,
    pub decay_ms: f32,
    /// Niveau tenu, de 0 à 1.
    pub sustain: f32,
    pub release_ms: f32,
    pub cutoff_hz: f32,
    /// De 0 à 1.
    pub resonance: f32,
}

impl Default for SynthSettings {
    fn default() -> Self {
        Self {
            wave: Wave::default(),
            attack_ms: 5.0,
            decay_ms: 250.0,
            sustain: 0.6,
            release_ms: 200.0,
            cutoff_hz: 4_000.0,
            resonance: 0.1,
        }
    }
}

impl SynthSettings {
    /// Ramène chaque valeur dans sa plage.
    pub fn sanitized(mut self) -> Self {
        for (value, range) in [
            (&mut self.attack_ms, ENVELOPE_RANGE),
            (&mut self.decay_ms, ENVELOPE_RANGE),
            (&mut self.sustain, 0.0..=1.0),
            (&mut self.release_ms, ENVELOPE_RANGE),
            (&mut self.cutoff_hz, CUTOFF_RANGE),
            (&mut self.resonance, 0.0..=1.0),
        ] {
            // `max` puis `min` écartent aussi NaN.
            *value = value.max(*range.start()).min(*range.end());
        }
        self
    }
}

/// Note placée sur la timeline, en échantillons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    pub start: u64,
    pub length: u64,
    /// Numéro MIDI : 69 est le la à 440 Hz.
    pub pitch: u8,
    /// De 0 à 1.
    pub velocity: f32,
}

impl Note {
    pub(crate) fn end(&self) -> u64 {
        self.start.saturating_add(self.length)
    }
}

/// Départ de note, `wait` échantillons après le début du bloc.
#[derive(Clone, Copy)]
struct Start {
    wait: usize,
    pitch: u8,
    velocity: f32,
    /// Durée avant le relâchement.
    held: u64,
    live: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Idle,
    Attack,
    Decay,
    Release,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    stage: Stage,
    /// Jouée par l'utilisateur, hors de la timeline.
    live: bool,
    pitch: u8,
    held: u64,
    /// Rang de départ, pour retrouver la plus ancienne.
    order: u64,
    gain: f32,
    envelope: f32,
    phase: f32,
    step: f32,
    filter: [f32; 2],
    pending: Option<Start>,
}

/// Réglages traduits en coefficients par échantillon.
#[derive(Clone, Copy)]
struct Coefficients {
    wave: Wave,
    attack: f32,
    decay: f32,
    sustain: f32,
    release: f32,
    filter: [f32; 3],
}

impl Voice {
    /// Sonne, ou va sonner dans ce bloc.
    fn is_busy(&self) -> bool {
        self.stage != Stage::Idle || self.pending.is_some()
    }

    fn begin(&mut self, start: Start, sample_rate: f32) {
        let gain = VOICE_LEVEL * start.velocity.clamp(0.01, 1.0);
        if self.stage == Stage::Idle {
            *self = Self {
                order: self.order,
                ..Self::default()
            };
        } else {
            // Voix reprise à une autre note : elle repart du niveau atteint, avec
            // la même phase et le même filtre, donc sans clic.
            self.envelope *= self.gain / gain;
        }
        let frequency = 440.0 * ((f32::from(start.pitch) - 69.0) / 12.0).exp2();
        self.stage = Stage::Attack;
        self.live = start.live;
        self.pitch = start.pitch;
        self.held = start.held;
        self.gain = gain;
        self.step = (frequency / sample_rate).min(0.5);
    }

    fn release(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    /// Ajoute la voix à `output`.
    fn render(
        &mut self,
        settings: &Coefficients,
        expression: &Expression,
        sample_rate: f32,
        output: &mut [f32],
    ) {
        for (index, output) in output.iter_mut().enumerate() {
            if let Some(start) = self.pending
                && start.wait == index
            {
                self.pending = None;
                self.begin(start, sample_rate);
            }
            match self.stage {
                Stage::Idle => continue,
                Stage::Attack => {
                    self.envelope += settings.attack;
                    if self.envelope >= 1.0 {
                        self.stage = Stage::Decay;
                    }
                }
                Stage::Decay => {
                    self.envelope += (settings.sustain - self.envelope) * settings.decay;
                }
                Stage::Release => {
                    self.envelope *= settings.release;
                    if self.envelope < SILENCE {
                        self.stage = Stage::Idle;
                        continue;
                    }
                }
            }
            if self.stage != Stage::Release {
                self.held -= 1;
                if self.held == 0 {
                    self.stage = Stage::Release;
                }
            }
            let step = (self.step * expression.pitch[index]).min(0.5);
            let input = oscillator(settings.wave, self.phase, step);
            self.phase = (self.phase + step).fract();
            // Filtre passe-bas à variables d'état, stable quand on le règle.
            let [a1, a2, a3] = settings.filter;
            let [first, second] = &mut self.filter;
            let v3 = input - *second;
            let v1 = a1 * *first + a2 * v3;
            let v2 = *second + a2 * *first + a3 * v3;
            *first = 2.0 * v1 - *first;
            *second = 2.0 * v2 - *second;
            *output += v2 * self.envelope * self.gain * expression.level[index];
        }
    }
}

/// Forme d'onde, sauts adoucis pour limiter le repliement (PolyBLEP).
fn oscillator(wave: Wave, phase: f32, step: f32) -> f32 {
    let smooth = |phase: f32| {
        if phase < step {
            let x = phase / step;
            2.0 * x - x * x - 1.0
        } else if phase > 1.0 - step {
            let x = (phase - 1.0) / step;
            x * x + 2.0 * x + 1.0
        } else {
            0.0
        }
    };
    match wave {
        Wave::Sine => (phase * std::f32::consts::TAU).sin(),
        Wave::Triangle => 1.0 - 4.0 * (phase - 0.5).abs(),
        Wave::Saw => 2.0 * phase - 1.0 - smooth(phase),
        Wave::Square => {
            let level = if phase < 0.5 { 1.0 } else { -1.0 };
            level + smooth(phase) - smooth((phase + 0.5).fract())
        }
    }
}

/// Effet des molettes sur chaque échantillon d'un bloc, commun à toutes les voix.
pub(crate) struct Expression {
    /// Facteur appliqué à la fréquence.
    pub pitch: [f32; INTERNAL_BLOCK],
    pub level: [f32; INTERNAL_BLOCK],
}

/// Position lissée des molettes.
pub(crate) struct Wheels {
    /// En demi-tons.
    bend: Smoother,
    modulation: Smoother,
    volume: f32,
    expression: f32,
    level: Smoother,
    /// Avancement du vibrato, de 0 à 1.
    vibrato: f32,
    vibrato_step: f32,
}

impl Wheels {
    pub fn new(sample_rate: f32) -> Self {
        let smoother = |value| Smoother::new(value, CONTROL_SECONDS, sample_rate);
        Self {
            bend: smoother(0.0),
            modulation: smoother(0.0),
            volume: 1.0,
            expression: 1.0,
            level: smoother(1.0),
            vibrato: 0.0,
            vibrato_step: VIBRATO_HZ / sample_rate,
        }
    }

    pub fn receive(&mut self, controller: Controller, value: f32) {
        // Courbe habituelle des contrôleurs de volume, sans effet au repos.
        let gain = |value: f32| (value / controller.rest()).powi(2);
        match controller {
            Controller::PITCH_BEND => self.bend.set_target(value * BEND_SEMITONES),
            Controller::MODULATION => self.modulation.set_target(value),
            Controller::VOLUME => self.volume = gain(value),
            Controller::EXPRESSION => self.expression = gain(value),
            _ => return,
        }
        self.level.set_target(self.volume * self.expression);
    }

    pub fn snap(&mut self) {
        self.bend.snap();
        self.modulation.snap();
        self.level.snap();
    }

    pub fn advance(&mut self, events: &[ControlEvent], frames: usize) -> Expression {
        let mut output = Expression {
            pitch: [1.0; INTERNAL_BLOCK],
            level: [1.0; INTERNAL_BLOCK],
        };
        let mut events = events.iter().peekable();
        for index in 0..frames {
            while let Some(event) = events.next_if(|event| event.time as usize <= index) {
                self.receive(event.controller, event.value);
            }
            let modulation = self.modulation.next_value();
            let mut semitones = self.bend.next_value();
            if modulation > 0.0 {
                let wave = (self.vibrato * std::f32::consts::TAU).sin();
                semitones += wave * modulation * VIBRATO_SEMITONES;
                self.vibrato = (self.vibrato + self.vibrato_step).fract();
            } else {
                // Le vibrato repart toujours du même point : un export est répétable.
                self.vibrato = 0.0;
            }
            if semitones != 0.0 {
                output.pitch[index] = (semitones / 12.0).exp2();
            }
            output.level[index] = self.level.next_value();
        }
        output
    }
}

pub(crate) struct Synth {
    sample_rate: f32,
    settings: SynthSettings,
    /// Fréquence de coupure lissée, en logarithme.
    cutoff: f32,
    wheels: Wheels,
    voices: [Voice; VOICES],
    started: u64,
    /// Position attendue si la lecture continue sans saut.
    expected: Option<u64>,
}

impl Synth {
    pub fn new(sample_rate: f32) -> Self {
        let settings = SynthSettings::default();
        Self {
            sample_rate,
            settings,
            cutoff: settings.cutoff_hz.ln(),
            wheels: Wheels::new(sample_rate),
            voices: [Voice::default(); VOICES],
            started: 0,
            expected: None,
        }
    }

    pub fn configure(&mut self, settings: SynthSettings) {
        self.settings = settings.sanitized();
    }

    /// Durée maximale d'une note après son relâchement, en échantillons.
    pub fn tail(&self) -> u64 {
        (self.settings.release_ms / 1_000.0 * self.sample_rate) as u64 + 2
    }

    /// Coupe tout, sans fondu.
    pub fn silence(&mut self) {
        self.voices = [Voice::default(); VOICES];
        self.expected = None;
    }

    /// Remet les molettes au repos.
    pub fn rest(&mut self) {
        self.wheels = Wheels::new(self.sample_rate);
    }

    pub fn is_active(&self) -> bool {
        self.voices.iter().any(Voice::is_busy)
    }

    /// Note tenue jusqu'à `stop`, indépendante de la lecture.
    pub fn play(&mut self, pitch: u8, velocity: f32) {
        self.stop(pitch);
        self.start(Start {
            wait: 0,
            pitch: pitch.min(MAX_PITCH),
            velocity,
            held: u64::MAX,
            live: true,
        });
    }

    pub fn stop(&mut self, pitch: u8) {
        for voice in &mut self.voices {
            if voice.live && voice.pitch == pitch {
                voice.release();
            }
            voice.pending = voice
                .pending
                .filter(|start| !start.live || start.pitch != pitch);
        }
    }

    /// Confie la note à une voix : libre, sinon la plus faible de celles qui
    /// s'éteignent, sinon la plus ancienne.
    fn start(&mut self, start: Start) {
        let rank = |voice: &Voice| match voice.stage {
            Stage::Idle => (0, 0.0, 0),
            Stage::Release => (1, voice.envelope * voice.gain, 0),
            Stage::Attack | Stage::Decay => (2, 0.0, voice.order),
        };
        let free = self.voices.iter_mut().filter(|v| v.pending.is_none());
        let chosen = free.min_by(|a, b| {
            let (a, b) = (rank(a), rank(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2))
        });
        if let Some(voice) = chosen {
            self.started += 1;
            voice.order = self.started;
            voice.pending = Some(start);
        }
    }

    /// Lance les notes de `notes` (triées par départ) jouées par le bloc.
    fn schedule(&mut self, notes: &[Note], position: u64, frames: usize) {
        let first = notes.partition_point(|note| note.start < position);
        if self.expected != Some(position) {
            // Départ, saut ou retour de boucle : ce qui sonnait s'éteint, et les
            // notes déjà commencées à cet endroit reprennent.
            for voice in &mut self.voices {
                if !voice.live {
                    voice.release();
                }
            }
            for note in notes[..first].iter().filter(|note| note.end() > position) {
                self.start_note(note, 0, note.end() - position);
            }
        }
        let end = position + frames as u64;
        for note in notes[first..].iter().take_while(|note| note.start < end) {
            self.start_note(note, (note.start - position) as usize, note.length);
        }
        self.expected = Some(end);
    }

    fn start_note(&mut self, note: &Note, wait: usize, held: u64) {
        self.start(Start {
            wait,
            pitch: note.pitch,
            velocity: note.velocity,
            held,
            live: false,
        });
    }

    fn coefficients(&mut self, frames: usize) -> Coefficients {
        let settings = &self.settings;
        let rate = self.sample_rate;
        let target = settings.cutoff_hz.ln();
        if self.voices.iter().all(|voice| voice.stage == Stage::Idle) {
            self.cutoff = target;
        }
        self.cutoff +=
            (target - self.cutoff) * (1.0 - (-(frames as f32) / (GLIDE_SECONDS * rate)).exp());
        let g = (std::f32::consts::PI * self.cutoff.exp().min(rate * 0.45) / rate).tan();
        // Amortissement : sans bosse à 0, forte résonance mais stable à 1.
        let k = std::f32::consts::SQRT_2 * (1.0 - 0.9 * settings.resonance);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let per_sample = |ms: f32, constants: f32| (-1_000.0 * constants / (ms * rate)).exp();
        Coefficients {
            wave: settings.wave,
            attack: 1_000.0 / (settings.attack_ms * rate),
            decay: 1.0 - per_sample(settings.decay_ms, 4.0),
            sustain: settings.sustain,
            // Atteint `SILENCE` à la fin de la durée choisie.
            release: per_sample(settings.release_ms, -SILENCE.ln()),
            filter: [a1, g * a1, g * g * a1],
        }
    }

    /// Remplit `output` (au plus `INTERNAL_BLOCK`). `timeline` : notes, position et
    /// fondu du transport ; `None` si la lecture est muette. `controls` : molettes
    /// bougées dans ce bloc. Renvoie faux si rien ne sonne, sans toucher `output`.
    pub fn render(
        &mut self,
        timeline: Option<(&[Note], u64, &[f32])>,
        controls: &[ControlEvent],
        output: &mut [f32],
    ) -> bool {
        let frames = output.len();
        // Avant de lancer des notes : dans le silence, une molette n'a pas à glisser.
        let resting = !self.is_active();
        if resting {
            for event in controls.iter().take_while(|event| event.time == 0) {
                self.wheels.receive(event.controller, event.value);
            }
            self.wheels.snap();
        }
        if let Some((notes, position, _)) = timeline {
            self.schedule(notes, position, frames);
        } else {
            // Le fondu du transport a déjà ramené ces voix au silence.
            self.expected = None;
            for voice in self.voices.iter_mut().filter(|voice| !voice.live) {
                voice.stage = Stage::Idle;
            }
        }
        if !self.is_active() {
            for event in controls {
                self.wheels.receive(event.controller, event.value);
            }
            self.wheels.snap();
            return false;
        }
        let expression = self.wheels.advance(controls, frames);

        let settings = self.coefficients(frames);
        let (mut placed, mut live) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        for voice in self.voices.iter_mut().filter(|voice| voice.is_busy()) {
            // Une voix qui change de camp dans ce bloc compte pour le nouveau.
            let is_live = voice.pending.map_or(voice.live, |start| start.live);
            let target = if is_live { &mut live } else { &mut placed };
            voice.render(
                &settings,
                &expression,
                self.sample_rate,
                &mut target[..frames],
            );
        }
        output.copy_from_slice(&live[..frames]);
        if let Some((_, _, fades)) = timeline {
            for ((output, placed), fade) in output.iter_mut().zip(placed).zip(fades) {
                *output += placed * fade;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;
    const OPEN: [f32; INTERNAL_BLOCK] = [1.0; INTERNAL_BLOCK];

    fn note(start: u64, length: u64, pitch: u8) -> Note {
        Note {
            start,
            length,
            pitch,
            velocity: 1.0,
        }
    }

    /// Joue `notes` de `from` à `to`, par blocs de `block`.
    fn play(synth: &mut Synth, notes: &[Note], from: u64, to: u64, block: usize) -> Vec<f32> {
        let mut output = vec![0.0; (to - from) as usize];
        let mut position = from;
        for block in output.chunks_mut(block) {
            synth.render(Some((notes, position, &OPEN[..block.len()])), &[], block);
            position += block.len() as u64;
        }
        output
    }

    fn synth(settings: SynthSettings) -> Synth {
        let mut synth = Synth::new(RATE);
        synth.configure(settings);
        synth
    }

    fn sine() -> SynthSettings {
        SynthSettings {
            wave: Wave::Sine,
            sustain: 1.0,
            cutoff_hz: 20_000.0,
            resonance: 0.0,
            ..Default::default()
        }
    }

    /// Passages par zéro vers le haut : la fréquence moyenne.
    fn cycles(samples: &[f32]) -> usize {
        let pairs = samples.windows(2);
        pairs.filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count()
    }

    #[test]
    fn wheels_change_pitch_and_level_without_clicks() {
        let notes = [note(0, 96_000, 69)];
        let mut synth = synth(sine());
        let mut second = |controller, value, from: u64| {
            let mut output = vec![0.0; 24_000];
            for (index, block) in output.chunks_mut(100).enumerate() {
                let event = ControlEvent {
                    time: 50,
                    controller,
                    value,
                };
                let events = if index == 0 { &[event][..] } else { &[] };
                let position = from + 100 * index as u64;
                synth.render(Some((&notes, position, &OPEN[..100])), events, block);
            }
            output
        };
        let still = second(Controller::PAN, 1.0, 0);
        let up = second(Controller::PITCH_BEND, 1.0, 24_000);
        let quiet = second(Controller::EXPRESSION, 0.5, 48_000);
        // Une demi-seconde à 440 Hz, puis un ton plus haut.
        assert!(cycles(&still).abs_diff(220) <= 1);
        assert!(cycles(&up).abs_diff(247) <= 1);
        assert!(largest_step(&up) < 1.2 * largest_step(&still));
        assert!((peak(&quiet[1_000..]) / peak(&up[1_000..]) - 0.25).abs() < 0.01);
    }

    #[test]
    fn modulation_sways_around_the_note() {
        let mut synth = synth(sine());
        let event = ControlEvent {
            time: 0,
            controller: Controller::MODULATION,
            value: 1.0,
        };
        let mut output = vec![0.0; 48_000];
        for (index, block) in output.chunks_mut(100).enumerate() {
            let events = if index == 0 { &[event][..] } else { &[] };
            let position = 100 * index as u64;
            synth.render(
                Some((&[note(0, 48_000, 105)], position, &OPEN[..100])),
                events,
                block,
            );
        }
        // Un quart de tour de vibrato autour de chaque crête.
        let period = RATE / VIBRATO_HZ;
        let at = |turn: f32| {
            let middle = (period * turn) as usize;
            cycles(&output[middle - 1_100..middle + 1_100])
        };
        assert!(at(1.25) > at(1.75), "{} {}", at(1.25), at(1.75));
        assert!(cycles(&output).abs_diff(3_520) <= 20);
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_note_starts_on_its_sample_and_ends_within_its_release() {
        let mut synth = synth(sine());
        let output = play(&mut synth, &[note(1_000, 9_600, 69)], 0, 24_000, 128);
        assert_eq!(peak(&output[..1_000]), 0.0);
        assert!(peak(&output[1_000..1_010]) > 0.0);
        assert!((peak(&output[5_000..10_000]) - VOICE_LEVEL).abs() < 0.01);
        assert!(
            peak(&output[10_700..11_000]) > 0.1,
            "relâchement progressif"
        );
        let end = 10_600 + synth.tail() as usize;
        assert_eq!(peak(&output[end..]), 0.0);
        assert!(!synth.is_active());
        // 440 Hz : 88 passages par zéro montants en 0,2 s.
        let rising = |pair: &&[f32]| pair[0] <= 0.0 && pair[1] > 0.0;
        let count = output[1_000..10_600].windows(2).filter(rising).count();
        assert!((87..=89).contains(&count), "{count}");
    }

    #[test]
    fn the_result_does_not_depend_on_the_block_size() {
        // Filtre immobile : seul son lissage dépend des blocs.
        let notes = [
            note(100, 3_000, 60),
            note(1_500, 3_000, 64),
            note(1_500, 10, 67),
        ];
        let settings = SynthSettings::default();
        let whole = play(&mut synth(settings), &notes, 0, 12_000, 128);
        let small = play(&mut synth(settings), &notes, 0, 12_000, 37);
        for (index, (a, b)) in whole.iter().zip(&small).enumerate() {
            assert!((a - b).abs() < 1.0e-5, "{index} : {a} et {b}");
        }
    }

    #[test]
    fn jumping_releases_and_resumes_held_notes() {
        let notes = [note(0, 48_000, 69), note(60_000, 48_000, 57)];
        let mut synth = synth(sine());
        play(&mut synth, &notes, 0, 9_600, 128);
        // Au milieu de la deuxième note, qui doit s'entendre.
        let output = play(&mut synth, &notes, 72_000, 96_000, 128);
        assert!(peak(&output[12_000..]) > 0.2);
        assert_eq!(
            synth
                .voices
                .iter()
                .filter(|v| v.stage != Stage::Idle)
                .count(),
            1
        );
        assert!(largest_step(&output) < 0.03);
    }

    #[test]
    fn stealing_voices_does_not_click() {
        let mut settings = sine();
        settings.release_ms = 1.0;
        // Bien plus de notes graves tenues que de voix.
        let notes: Vec<_> = (0..40)
            .map(|i| Note {
                velocity: if i % 2 == 0 { 1.0 } else { 0.3 },
                ..note(i * 1_000, 100_000, 24 + (i % 12) as u8)
            })
            .collect();
        let output = play(&mut synth(settings), &notes, 0, 60_000, 128);
        // 16 voix à 62 Hz au plus : pente maximale 16 x 0,25 x 0,0081 = 0,033.
        let step = largest_step(&output);
        assert!(step < 0.04, "saut de {step}");
    }

    #[test]
    fn live_notes_ignore_the_transport() {
        let mut synth = synth(sine());
        synth.play(69, 1.0);
        let mut output = vec![0.0; 128];
        for _ in 0..100 {
            assert!(synth.render(None, &[], &mut output));
        }
        assert!(peak(&output) > 0.2);
        // Un fondu fermé ne l'atteint pas, contrairement aux notes de la timeline.
        let closed = [0.0; 128];
        synth.render(Some((&[note(0, 9_000, 40)], 0, &closed)), &[], &mut output);
        assert!(peak(&output) > 0.2 && peak(&output) < 0.26);
        synth.stop(69);
        for _ in 0..100 {
            synth.render(None, &[], &mut output);
        }
        assert!(!synth.render(None, &[], &mut output));
    }

    #[test]
    fn every_wave_stays_bounded_at_any_setting() {
        for wave in [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square] {
            for (cutoff_hz, resonance) in [(40.0, 1.0), (1_000.0, 1.0), (20_000.0, 0.0)] {
                for pitch in [0, 60, MAX_PITCH] {
                    let settings = SynthSettings {
                        wave,
                        cutoff_hz,
                        resonance,
                        ..sine()
                    };
                    let output = play(
                        &mut synth(settings),
                        &[note(0, 9_600, pitch)],
                        0,
                        24_000,
                        128,
                    );
                    let peak = peak(&output);
                    assert!(peak < 3.0, "{wave:?} {cutoff_hz} {pitch} : {peak}");
                }
            }
        }
        let broken = SynthSettings {
            cutoff_hz: f32::NAN,
            release_ms: -1.0,
            ..Default::default()
        };
        assert_eq!(broken.sanitized().release_ms, 1.0);
        assert!(broken.sanitized().cutoff_hz.is_finite());
    }
}

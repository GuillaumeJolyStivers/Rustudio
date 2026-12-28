//! Joue les notes d'une piste avec un son. Polyphonie fixe, allouée à la création.

use std::sync::Arc;

use crate::automation::TICK_FRAMES;
use crate::control::{ControlEvent, Controller};
use crate::dsp::Smoother;
use crate::engine::INTERNAL_BLOCK;
use crate::plugin::PlayState;
use crate::synth::{Expression, MAX_PITCH, Note, Wheels};

use super::settings::{Motion, Param, Play, SOURCES};
use super::source::cord_length;
use super::voice::{Scene, Start, Voice, follow};
use super::{Sound, specs};

const POLYPHONY: usize = 16;
/// Quelques voix de plus laissent s'éteindre celles qu'une note remplace.
const VOICES: usize = POLYPHONY + 8;
/// Notes tenues à la fois dans le jeu à une voix.
const HELD: usize = 16;
/// Fondu autour d'un changement de son.
const DUCK_SECONDS: f32 = 0.004;
const GLIDE_SECONDS: f32 = 0.02;
const CONTROL_SECONDS: f32 = 0.003;

/// Molettes que le son peut relier lui-même.
const HANDS: [(Controller, Motion); 3] = [
    (Controller::MODULATION, Motion::Wheel),
    (Controller::PITCH_BEND, Motion::Bend),
    (Controller::PRESSURE, Motion::Touch),
];

/// Note tenue du jeu à une voix.
#[derive(Clone, Copy)]
struct Held {
    pitch: u8,
    velocity: f32,
    /// Fin, à l'horloge du lecteur.
    until: u64,
    live: bool,
}

/// Mémoire des voix d'une piste. La créer alloue : jamais sur le thread audio.
pub struct SoundPlayer {
    rate: f32,
    sound: Option<Arc<Sound>>,
    /// Son à installer une fois l'ancien éteint ; `Some(None)` : plus aucun.
    next: Option<Option<Arc<Sound>>>,
    /// Ancien son, à rendre.
    unused: Option<Arc<Sound>>,
    /// De 1 à 0 avant un changement, puis de 0 à 1.
    duck: f32,
    courses: [f32; Param::COUNT],
    base: [f32; Param::COUNT],
    /// Course que l'automation impose ; `NAN` : aucune.
    driven: [f32; Param::COUNT],
    moving: bool,
    /// Échantillons pendant lesquels les réglages ne bougent pas : avec des courbes, ils ne
    /// changent qu'à des instants fixes, quelle que soit la taille des blocs.
    held: usize,
    voices: Vec<Voice>,
    /// Une corde par source et par voix.
    cords: Vec<f32>,
    wheels: Wheels,
    hands: [Smoother; HANDS.len()],
    stack: [Option<Held>; HELD],
    /// Dernière hauteur jouée, d'où part un glissé.
    last: Option<f32>,
    started: u64,
    clock: u64,
    /// Position attendue si la lecture continue sans saut.
    expected: Option<u64>,
}

impl std::fmt::Debug for SoundPlayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter
            .debug_struct("SoundPlayer")
            .finish_non_exhaustive()
    }
}

/// Ce que la timeline fait jouer dans un bloc.
#[derive(Clone, Copy)]
pub(crate) struct Score<'a> {
    pub notes: &'a [Note],
    pub position: u64,
    /// Fondu du transport.
    pub fades: &'a [f32],
}

impl SoundPlayer {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate as f32;
        let defaults = std::array::from_fn(|index| specs()[index].default);
        Self {
            rate,
            sound: None,
            next: None,
            unused: None,
            duck: 1.0,
            courses: std::array::from_fn(|index| specs()[index].course(defaults[index])),
            base: defaults,
            driven: [f32::NAN; Param::COUNT],
            moving: false,
            held: 0,
            voices: vec![Voice::new(); VOICES],
            cords: vec![0.0; VOICES * SOURCES * cord_length(rate)],
            wheels: Wheels::new(rate),
            hands: HANDS.map(|_| Smoother::new(0.0, CONTROL_SECONDS, rate)),
            stack: [None; HELD],
            last: None,
            started: 0,
            clock: 0,
            expected: None,
        }
    }

    /// Vrai si un son est l'instrument de la piste.
    pub(crate) fn is_on(&self) -> bool {
        match &self.next {
            Some(next) => next.is_some(),
            None => self.sound.is_some(),
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.voices.iter().any(Voice::is_busy)
    }

    /// Durée d'une note après son relâchement, en échantillons.
    /// `highest` : plus grande valeur qu'une courbe donne à un réglage.
    pub(crate) fn tail(&self, highest: impl Fn(Param) -> Option<f64>) -> u64 {
        let next = self.next.as_ref().and_then(Option::as_ref);
        let sound = next.or(self.sound.as_ref());
        sound.map_or(0, |sound| (sound.tail(highest) * self.rate) as u64 + 64)
    }

    /// Faux tant que l'ancien son n'a pas été repris.
    pub(crate) fn has_room(&self) -> bool {
        self.unused.is_none()
    }

    /// Rend l'ancien son, à ne pas détruire sur le thread audio.
    pub(crate) fn take_unused(&mut self) -> Option<Arc<Sound>> {
        self.unused.take()
    }

    /// Valeurs que l'automation impose en ce moment, toutes à la fois. Temps réel.
    pub(crate) fn drive(&mut self, values: impl Iterator<Item = (Param, f32)>) {
        let mut driven = [f32::NAN; Param::COUNT];
        for (param, value) in values {
            let index = param.index();
            driven[index] = specs()[index].course(value);
        }
        // Bit à bit : `NAN` n'est pas égal à lui-même.
        if driven.map(f32::to_bits) != self.driven.map(f32::to_bits) {
            self.driven = driven;
            self.moving = true;
        }
    }

    /// Instant fixe où les courbes viennent d'être lues. Temps réel.
    pub(crate) fn tick(&mut self) {
        self.held = 0;
        self.glide(TICK_FRAMES as usize);
        self.held = TICK_FRAMES as usize;
    }

    /// Avance de `frames` échantillons vers les réglages voulus.
    fn glide(&mut self, frames: usize) {
        if self.held > 0 {
            self.held = self.held.saturating_sub(frames);
        } else if self.moving
            && let Some(sound) = &self.sound
        {
            let part = if self.voices.iter().any(Voice::is_busy) {
                1.0 - (-(frames as f32) / (GLIDE_SECONDS * self.rate)).exp()
            } else {
                1.0
            };
            let current = [&mut self.courses, &mut self.base];
            self.moving = follow(sound, &self.driven, current, part);
        }
    }

    /// Change de son. La place doit être libre (`has_room`). Des réglages différents
    /// glissent ; une source ou un filtre différents attendent un court fondu.
    pub(crate) fn set_sound(&mut self, sound: Option<Arc<Sound>>) {
        if let Some(waiting) = self.next.take() {
            // Jamais entendu : il cède sa place.
            self.unused = waiting;
            self.next = Some(sound);
        } else if self.is_active()
            && !matches!((&self.sound, &sound), (Some(old), Some(new)) if old.is_like(new))
        {
            self.next = Some(sound);
        } else {
            self.install(sound);
        }
    }

    fn install(&mut self, sound: Option<Arc<Sound>>) {
        if sound.is_none() {
            self.silence();
        }
        self.moving = true;
        self.unused = std::mem::replace(&mut self.sound, sound);
    }

    /// Tait tout immédiatement.
    pub(crate) fn silence(&mut self) {
        self.voices.iter_mut().for_each(Voice::silence);
        self.stack = [None; HELD];
        self.expected = None;
    }

    /// Remet les molettes au repos.
    pub(crate) fn rest(&mut self) {
        self.wheels = Wheels::new(self.rate);
        for hand in &mut self.hands {
            hand.set_target(0.0);
            hand.snap();
        }
    }

    /// Note tenue jusqu'à `stop`, indépendante de la lecture.
    pub(crate) fn play(&mut self, pitch: u8, velocity: f32) {
        self.stop(pitch);
        let clock = self.clock;
        self.start(
            Held {
                pitch: pitch.min(MAX_PITCH),
                velocity,
                until: u64::MAX,
                live: true,
            },
            clock,
            (0.0, clock as f64 / f64::from(self.rate)),
        );
    }

    pub(crate) fn stop(&mut self, pitch: u8) {
        let leaves = |held: &Held| held.live && held.pitch == pitch;
        if self.is_single() {
            self.drop_held(leaves);
            return;
        }
        for voice in &mut self.voices {
            if voice.is_busy() && voice.live && voice.pitch == pitch {
                voice.release();
            }
        }
    }

    fn is_single(&self) -> bool {
        let play = self.sound.as_ref().map(|sound| sound.settings.play);
        matches!(play, Some(Play::Mono | Play::Legato))
    }

    /// Oublie les notes tenues que `leaves` désigne. Celle d'avant reprend, sinon la voix
    /// s'éteint.
    fn drop_held(&mut self, leaves: impl Fn(&Held) -> bool) {
        let top = |stack: &[Option<Held>; HELD]| stack.iter().rev().flatten().next().copied();
        let before = top(&self.stack);
        let mut kept = 0;
        for index in 0..HELD {
            if let Some(held) = self.stack[index].take()
                && !leaves(&held)
            {
                self.stack[kept] = Some(held);
                kept += 1;
            }
        }
        let after = top(&self.stack);
        let Some(sound) = &self.sound else { return };
        let same = |a: &Held, b: &Held| (a.pitch, a.until) == (b.pitch, b.until);
        match (before, after) {
            (Some(_), None) => self.voices.iter_mut().for_each(Voice::release),
            (Some(before), Some(after)) if !same(&before, &after) => {
                let scene = Scene {
                    sound,
                    courses: &self.courses,
                    base: &self.base,
                    rate: self.rate,
                    tempo: 0.0,
                    bend: &[],
                    hands: &[],
                };
                for voice in self
                    .voices
                    .iter_mut()
                    .filter(|v| v.is_busy() && !v.is_cut())
                {
                    voice.aim(&scene, after.pitch, after.velocity);
                    voice.live = after.live;
                }
                self.last = Some(f32::from(after.pitch));
            }
            _ => {}
        }
    }

    /// Fait partir une note. `seed` et `moment` : ce qui décide de son hasard et de ses
    /// oscillations libres.
    fn start(&mut self, note: Held, seed: u64, moment: (f64, f64)) {
        let Some(sound) = &self.sound else { return };
        self.started += 1;
        let scene = Scene {
            sound,
            courses: &self.courses,
            base: &self.base,
            rate: self.rate,
            tempo: 0.0,
            bend: &[],
            hands: &[],
        };
        let mut start = Start {
            pitch: note.pitch,
            velocity: note.velocity,
            held: note.until.saturating_sub(self.clock),
            live: note.live,
            seed: seed.wrapping_mul(131) ^ u64::from(note.pitch),
            moment,
            order: self.started,
            from: None,
        };
        let play = sound.settings.play;
        if play != Play::Chords {
            let tied = self.stack.iter().any(Option::is_some);
            let place = self.stack.iter().position(Option::is_none);
            if place.is_none() {
                // Trop de touches : la plus ancienne est oubliée.
                self.stack.rotate_left(1);
            }
            self.stack[place.unwrap_or(HELD - 1)] = Some(note);
            // La pile décide seule de la fin.
            start.held = u64::MAX;
            start.from = self.last.filter(|_| tied || play == Play::Mono);
            self.last = Some(f32::from(note.pitch));
            let sounding = self.voices.iter_mut().find(|v| v.is_busy() && !v.is_cut());
            if let Some(voice) = sounding {
                if tied || play == Play::Mono {
                    voice.aim(&scene, note.pitch, note.velocity);
                    voice.live = note.live;
                    voice.held = u64::MAX;
                    if play == Play::Mono || voice.is_released() {
                        voice.restart();
                    }
                    return;
                }
                voice.cut();
            }
        } else {
            let sounding = || self.voices.iter().filter(|v| v.is_busy() && !v.is_cut());
            if sounding().count() >= POLYPHONY {
                // D'abord la plus faible de celles qui s'éteignent, sinon la plus ancienne.
                let rank = |voice: &Voice| {
                    if voice.is_released() {
                        (0, voice.level(), 0)
                    } else {
                        (1, 0.0, voice.order)
                    }
                };
                let sounding = self
                    .voices
                    .iter_mut()
                    .filter(|v| v.is_busy() && !v.is_cut());
                let weakest = sounding.min_by(|a, b| {
                    let (a, b) = (rank(a), rank(b));
                    a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2))
                });
                if let Some(voice) = weakest {
                    voice.cut();
                }
            }
        }
        // Libre, sinon la plus ancienne de celles qu'on coupe.
        let free = self
            .voices
            .iter_mut()
            .min_by_key(|voice| (voice.is_busy(), !voice.is_cut(), voice.order));
        if let Some(voice) = free {
            voice.start(&scene, start);
        }
    }

    /// Suit un saut de la lecture : ce qui sonnait s'éteint, et les notes déjà commencées
    /// à cet endroit reprennent.
    fn catch_up(&mut self, score: &Score, first: usize, state: &PlayState) {
        if self.is_single() {
            self.drop_held(|held| !held.live);
        } else {
            for voice in self.voices.iter_mut().filter(|voice| !voice.live) {
                voice.release();
            }
        }
        for note in &score.notes[..first] {
            if note.end() > score.position {
                self.start_note(note, note.end() - score.position, 0, state);
            }
        }
    }

    fn start_note(&mut self, note: &Note, length: u64, wait: usize, state: &PlayState) {
        let seconds = wait as f64 / f64::from(self.rate);
        let moment = (
            state.quarters + seconds * f64::from(state.tempo) / 60.0,
            state.position as f64 / f64::from(self.rate) + seconds,
        );
        let held = Held {
            pitch: note.pitch.min(MAX_PITCH),
            velocity: note.velocity,
            until: self.clock.saturating_add(length.max(1)),
            live: false,
        };
        self.start(held, note.start, moment);
    }

    fn receive(&mut self, event: &ControlEvent) {
        for ((controller, motion), hand) in HANDS.iter().zip(&mut self.hands) {
            if event.controller == *controller {
                hand.set_target(event.value);
                // Reliée par le son, la molette ne fait plus que ce qu'il décide.
                if self.sound.as_ref().is_some_and(|sound| sound.uses(*motion)) {
                    self.wheels.receive(event.controller, 0.0);
                    return;
                }
            }
        }
        self.wheels.receive(event.controller, event.value);
    }

    fn snap_hands(&mut self) {
        self.wheels.snap();
        self.hands.iter_mut().for_each(Smoother::snap);
    }

    /// Position des molettes, échantillon par échantillon.
    fn advance_hands(
        &mut self,
        controls: &[ControlEvent],
        frames: usize,
    ) -> (Expression, [[f32; 3]; INTERNAL_BLOCK]) {
        let mut hands = [[0.0; 3]; INTERNAL_BLOCK];
        let mut expression = Expression {
            pitch: [1.0; INTERNAL_BLOCK],
            level: [1.0; INTERNAL_BLOCK],
        };
        let mut events = controls.iter().peekable();
        let mut index = 0;
        while index < frames {
            while let Some(event) = events.next_if(|event| event.time as usize <= index) {
                self.receive(event);
            }
            let next = events.peek().map_or(frames, |event| event.time as usize);
            let end = next.min(frames);
            let part = self.wheels.advance(&[], end - index);
            expression.pitch[index..end].copy_from_slice(&part.pitch[..end - index]);
            expression.level[index..end].copy_from_slice(&part.level[..end - index]);
            for hands in &mut hands[index..end] {
                *hands = std::array::from_fn(|hand| self.hands[hand].next_value());
            }
            index = end;
        }
        (expression, hands)
    }

    /// Remplit `left` et `right` (au plus `INTERNAL_BLOCK`). `score` : `None` si la lecture
    /// est muette. `controls` : molettes bougées dans ce bloc. Renvoie faux si rien ne
    /// sonne, sans toucher la sortie. Temps réel.
    pub(crate) fn render(
        &mut self,
        state: &PlayState,
        score: Option<Score>,
        controls: &[ControlEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> bool {
        let frames = left.len();
        if self.next.is_some() && !self.is_active() {
            self.change();
            self.duck = 1.0;
        }
        let resting = !self.is_active();
        if resting {
            for event in controls.iter().take_while(|event| event.time == 0) {
                self.receive(event);
            }
            self.snap_hands();
        }
        self.glide(frames);
        let mut upcoming = &[][..];
        if let Some(score) = &score {
            let first = score
                .notes
                .partition_point(|note| note.start < score.position);
            if self.expected != Some(score.position) {
                self.catch_up(score, first, state);
            }
            let end = score.position + frames as u64;
            let last = score.notes.partition_point(|note| note.start < end);
            upcoming = &score.notes[first..last];
            self.expected = Some(end);
        } else {
            // Le fondu du transport a déjà ramené ces voix au silence.
            self.expected = None;
            for voice in self.voices.iter_mut().filter(|voice| !voice.live) {
                voice.silence();
            }
            if self.is_single() {
                self.drop_held(|held| !held.live);
            }
        }
        if !self.is_active() && upcoming.is_empty() {
            for event in controls {
                self.receive(event);
            }
            self.snap_hands();
            self.clock += frames as u64;
            return false;
        }

        let (expression, hands) = self.advance_hands(controls, frames);
        let mut placed = [[0.0; INTERNAL_BLOCK]; 2];
        let mut live = [[0.0; INTERNAL_BLOCK]; 2];
        let position = score.map_or(0, |score| score.position);
        let mut index = 0;
        loop {
            // Au même instant, une note qui finit laisse sa place à celle qui part.
            let clock = self.clock;
            if self.stack.iter().flatten().any(|held| held.until <= clock) {
                self.drop_held(|held| held.until <= clock);
            }
            while let Some((note, rest)) = upcoming.split_first()
                && (note.start - position) as usize <= index
            {
                self.start_note(note, note.length, index, state);
                upcoming = rest;
            }
            if index == frames {
                break;
            }
            let start = upcoming
                .first()
                .map_or(frames, |note| (note.start - position) as usize);
            let ends = self.stack.iter().flatten().map(|held| held.until);
            let end = ends.min().map_or(usize::MAX, |until| {
                index.saturating_add((until - clock).min(INTERNAL_BLOCK as u64) as usize)
            });
            let end = start.min(end).min(frames);
            if let Some(sound) = &self.sound {
                let scene = Scene {
                    sound,
                    courses: &self.courses,
                    base: &self.base,
                    rate: self.rate,
                    tempo: state.tempo,
                    bend: &expression.pitch[..frames],
                    hands: &hands[..frames],
                };
                let size = self.cords.len() / VOICES;
                let voices = self
                    .voices
                    .iter_mut()
                    .zip(self.cords.chunks_exact_mut(size));
                for (voice, cords) in voices.filter(|(voice, _)| voice.is_busy()) {
                    let [left, right] = if voice.live { &mut live } else { &mut placed };
                    let output = [&mut left[index..end], &mut right[index..end]];
                    voice.render(&scene, index, cords, output);
                }
            }
            self.clock += (end - index) as u64;
            index = end;
            if index == frames {
                break;
            }
        }

        let slope = 1.0 / (DUCK_SECONDS * self.rate);
        let slope = if self.next.is_some() { -slope } else { slope };
        for index in 0..frames {
            let fade = score.map_or(0.0, |score| score.fades[index]);
            self.duck = (self.duck + slope).clamp(0.0, 1.0);
            let gain = expression.level[index] * self.duck;
            left[index] = (placed[0][index] * fade + live[0][index]) * gain;
            right[index] = (placed[1][index] * fade + live[1][index]) * gain;
        }
        if self.next.is_some() && self.duck == 0.0 {
            self.change();
        }
        true
    }

    /// Installe le son qui attendait. Les notes tenues continuent avec lui.
    fn change(&mut self) {
        if !self.has_room() {
            return;
        }
        if let Some(next) = self.next.take() {
            self.install(next);
            // Dans le silence, rien n'a à glisser.
            if let Some(sound) = &self.sound {
                self.moving = follow(
                    sound,
                    &self.driven,
                    [&mut self.courses, &mut self.base],
                    1.0,
                );
            }
        }
    }
}

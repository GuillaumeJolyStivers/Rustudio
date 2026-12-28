//! Instrument qui joue des sons enregistrés, un par touche ou transposés sur une
//! étendue de touches, avec des couches selon la force. Polyphonie fixe, allouée à la
//! création.

use std::sync::Arc;

use crate::clip::AudioClip;
use crate::control::ControlEvent;
use crate::dsp::pan_gains;
use crate::engine::INTERNAL_BLOCK;
use crate::synth::{Expression, MAX_PITCH, Note, Wheels};

/// Notes entendues à la fois.
const POLYPHONY: usize = 64;
/// Quelques voix de plus laissent s'éteindre celles qu'une note remplace.
const VOICES: usize = POLYPHONY + 16;
/// Extinction d'un son coupé par un autre.
const CUT_SECONDS: f32 = 0.004;
/// Plus courte boucle, en échantillons.
const MIN_LOOP: usize = 16;

/// Partie d'un son rejouée en rond tant que la note dure, en échantillons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleLoop {
    pub start: usize,
    /// Premier échantillon après la boucle.
    pub end: usize,
    /// Fondu de la fin de la boucle vers ce qui précède son début.
    pub fade: usize,
}

impl SampleLoop {
    /// Ramène la boucle dans un son de `frames` échantillons ; `None` si elle n'y tient pas.
    fn fitted(self, frames: usize) -> Option<Self> {
        let end = self.end.min(frames);
        let length = end.checked_sub(self.start)?;
        (length >= MIN_LOOP).then(|| Self {
            end,
            fade: self.fade.min(self.start).min(length),
            ..self
        })
    }
}

/// Volume d'un son dans le temps, en secondes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Envelope {
    pub attack: f32,
    /// Descente vers `sustain`.
    pub decay: f32,
    /// Niveau tenu, de 0 à 1.
    pub sustain: f32,
    /// Extinction, touche relâchée.
    pub release: f32,
}

impl Envelope {
    /// Niveau tant que la touche est tenue. Temps réel.
    fn level(&self, seconds: f32) -> f32 {
        if seconds < self.attack {
            return seconds / self.attack;
        }
        let left = 1.0 - (seconds - self.attack) / self.decay.max(1.0e-4);
        let left = left.max(0.0);
        self.sustain + (1.0 - self.sustain) * left * left
    }

    /// Vrai quand plus rien ne s'entendra.
    fn is_over(&self, seconds: f32) -> bool {
        self.sustain <= 0.0 && seconds >= self.attack + self.decay
    }
}

/// Son, et touches et forces qui le jouent.
#[derive(Debug, Clone)]
pub struct Zone {
    /// Entièrement en mémoire, sinon la zone reste muette.
    pub clip: Arc<AudioClip>,
    pub low: u8,
    pub high: u8,
    /// Touche où le son garde sa hauteur.
    pub root: u8,
    pub gain: f32,
    /// De -1 à 1.
    pub pan: f32,
    /// Joue le son en entier, même si la touche est relâchée.
    pub one_shot: bool,
    /// Deux zones du même groupe se coupent l'une l'autre ; 0 : aucun groupe.
    pub choke: u8,
    /// Forces qui jouent ce son, bornes comprises.
    pub velocities: [f32; 2],
    /// Part de la force dans le volume : 0, toujours plein ; 1, proportionnel.
    pub dynamics: f32,
    /// Une zone en boucle s'éteint toujours avec sa touche.
    pub looped: Option<SampleLoop>,
    /// `None` : volume constant, puis l'extinction commune.
    pub envelope: Option<Envelope>,
}

impl Zone {
    /// Distance entre cette force et celles de la zone.
    fn distance(&self, velocity: f32) -> f32 {
        let [soft, loud] = self.velocities;
        (soft - velocity).max(velocity - loud).max(0.0)
    }
}

/// Contenu de l'échantillonneur, immuable.
#[derive(Debug)]
pub struct Bank {
    zones: Vec<Zone>,
    /// Zones de toutes les touches, à la suite.
    layers: Vec<u16>,
    /// Où commencent celles de chaque touche.
    keys: [u32; MAX_PITCH as usize + 2],
    release_seconds: f32,
}

impl Bank {
    /// Si deux zones se disputent une touche et une force, la première gagne.
    pub fn new(mut zones: Vec<Zone>, release_seconds: f32) -> Self {
        for zone in &mut zones {
            let looped = zone.looped.take();
            zone.looped = looped.and_then(|looped| looped.fitted(zone.clip.frames()));
            zone.one_shot &= zone.looped.is_none();
        }
        let mut layers = Vec::new();
        let mut keys = [0; MAX_PITCH as usize + 2];
        for key in 0..=MAX_PITCH {
            for (zone, index) in zones.iter().zip(0..u16::MAX) {
                let samples = zone.clip.samples();
                let sounds = samples.is_some_and(|(left, _)| !left.is_empty());
                if sounds && (zone.low..=zone.high).contains(&key) {
                    layers.push(index);
                }
            }
            keys[usize::from(key) + 1] = layers.len() as u32;
        }
        Self {
            zones,
            layers,
            keys,
            release_seconds: release_seconds.clamp(0.001, 30.0),
        }
    }

    /// Zone d'une note : la première qui contient cette force, sinon la plus proche.
    /// Temps réel.
    fn find(&self, pitch: u8, velocity: f32) -> Option<(u16, &Zone)> {
        let key = usize::from(pitch.min(MAX_PITCH));
        let layers = self.keys[key] as usize..self.keys[key + 1] as usize;
        let mut best: Option<(u16, &Zone, f32)> = None;
        for index in self.layers.get(layers)? {
            let zone = self.zone(*index)?;
            let distance = zone.distance(velocity);
            if best.is_none_or(|(_, _, nearest)| distance < nearest) {
                best = Some((*index, zone, distance));
            }
        }
        best.map(|(index, zone, _)| (index, zone))
    }

    fn zone(&self, index: u16) -> Option<&Zone> {
        self.zones.get(usize::from(index))
    }
}

#[derive(Clone, Copy)]
struct Start {
    wait: usize,
    pitch: u8,
    velocity: f32,
    held: u64,
    /// Échantillons déjà écoulés depuis le vrai départ de la note.
    late: u64,
    live: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Idle,
    /// Attend le départ de la note dans ce bloc.
    Waiting,
    Playing,
    /// Touche relâchée.
    Release,
    /// Coupée par une autre.
    Cut,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    stage: Stage,
    /// Hors de la timeline : ne suit pas le fondu du transport.
    live: bool,
    pitch: u8,
    /// Échantillons avant le relâchement.
    held: u64,
    wait: usize,
    order: u64,
    /// Ancien ou nouveau contenu, et zone.
    bank: usize,
    zone: u16,
    /// Place dans le son, en échantillons.
    position: f64,
    step: f64,
    velocity: f32,
    /// Échantillons depuis le départ de la note.
    age: u64,
    /// Descend de 1 à 0 une fois la touche relâchée, ou le son coupé.
    envelope: f32,
    /// Niveau de l'enveloppe du son quand la touche a été relâchée.
    released_at: f32,
    /// À couper à cet instant du bloc.
    cut_at: Option<usize>,
}

impl Voice {
    fn is_busy(&self) -> bool {
        self.stage != Stage::Idle
    }

    fn cut(&mut self) {
        if self.is_busy() {
            self.stage = Stage::Cut;
        }
    }

    fn render(
        &mut self,
        zone: &Zone,
        [release, cut]: [f32; 2],
        sample_rate: f32,
        expression: &Expression,
        [left, right]: [&mut [f32]; 2],
    ) {
        let Some((from_left, from_right)) = zone.clip.samples() else {
            self.stage = Stage::Idle;
            return;
        };
        let (gain_left, gain_right) = pan_gains(zone.pan);
        let gain = zone.gain * (1.0 - zone.dynamics * (1.0 - self.velocity));
        let shape = zone.envelope;
        let release = shape.map_or(release, |shape| {
            1.0 / (shape.release * sample_rate).max(1.0)
        });
        let second = 1.0 / sample_rate;
        let (gain_left, gain_right) = (gain * gain_left, gain * gain_right);
        let output = left.iter_mut().zip(right.iter_mut());
        for (index, (left, right)) in output.enumerate() {
            if self.cut_at == Some(index) {
                self.cut_at = None;
                self.cut();
            }
            match self.stage {
                Stage::Idle => return,
                Stage::Waiting if index < self.wait => continue,
                Stage::Waiting => self.stage = Stage::Playing,
                Stage::Playing => {}
                Stage::Release => self.envelope -= release,
                Stage::Cut => self.envelope -= cut,
            }
            if self.envelope <= 0.0 || self.position >= from_left.len() as f64 {
                self.stage = Stage::Idle;
                return;
            }
            let level = match &shape {
                None => self.envelope,
                Some(shape) => {
                    let seconds = self.age as f32 * second;
                    if self.stage == Stage::Playing {
                        if shape.is_over(seconds) {
                            self.stage = Stage::Idle;
                            return;
                        }
                        self.released_at = shape.level(seconds);
                    }
                    // Une extinction en courbe s'entend plus régulière.
                    self.released_at * self.envelope * self.envelope
                }
            };
            let level = level * expression.level[index];
            let [sound_left, sound_right] = match &zone.looped {
                None => read_both([from_left, from_right], self.position),
                Some(looped) => read_loop([from_left, from_right], self.position, looped),
            };
            *left += sound_left * level * gain_left;
            *right += sound_right * level * gain_right;
            self.age += 1;
            self.position += self.step * f64::from(expression.pitch[index]);
            if let Some(looped) = &zone.looped {
                self.position = looped_place(self.position, looped);
            }
            if self.stage == Stage::Playing && !zone.one_shot {
                self.held = self.held.saturating_sub(1);
                if self.held == 0 {
                    self.stage = Stage::Release;
                }
            }
        }
    }
}

/// Ramène une position au-delà de la boucle à l'intérieur.
#[inline]
fn looped_place(position: f64, looped: &SampleLoop) -> f64 {
    let (start, end) = (looped.start as f64, looped.end as f64);
    if position < end {
        position
    } else {
        start + (position - start) % (end - start)
    }
}

#[inline]
fn read_both([left, right]: [&[f32]; 2], position: f64) -> [f32; 2] {
    let place = position as usize;
    let part = (position - place as f64) as f32;
    [read(left, place, part), read(right, place, part)]
}

/// Lit dans la boucle. Sa fin se fond dans ce qui précède son début : le retour, à
/// `end`, tombe alors juste sur `start`.
#[inline]
fn read_loop(sounds: [&[f32]; 2], position: f64, looped: &SampleLoop) -> [f32; 2] {
    let here = read_both(sounds, position);
    let (end, fade) = (looped.end as f64, looped.fade as f64);
    let entered = position - (end - fade);
    if entered <= 0.0 || looped.fade == 0 {
        return here;
    }
    let before = read_both(sounds, position - (end - looped.start as f64));
    let part = (entered / fade) as f32;
    [0, 1].map(|side| here[side] + (before[side] - here[side]) * part)
}

/// Interpolation cubique (Hermite) ; exacte sur un échantillon.
#[inline]
fn read(samples: &[f32], place: usize, part: f32) -> f32 {
    let at = |index: usize| samples.get(index).copied().unwrap_or(0.0);
    let here = at(place);
    if part == 0.0 {
        return here;
    }
    let before = if place == 0 { 0.0 } else { at(place - 1) };
    let (next, after) = (at(place + 1), at(place + 2));
    let c1 = 0.5 * (next - before);
    let c2 = before - 2.5 * here + 2.0 * next - 0.5 * after;
    let c3 = 0.5 * (after - before) + 1.5 * (here - next);
    ((c3 * part + c2) * part + c1) * part + here
}

pub(crate) struct Sampler {
    sample_rate: f32,
    /// Contenu en service et, à l'autre place, l'ancien, tant que des voix le jouent.
    banks: [Option<Arc<Bank>>; 2],
    current: usize,
    wheels: Wheels,
    voices: [Voice; VOICES],
    started: u64,
    /// Position attendue si la lecture continue sans saut.
    expected: Option<u64>,
}

impl Sampler {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            banks: [None, None],
            current: 0,
            wheels: Wheels::new(sample_rate),
            voices: [Voice::default(); VOICES],
            started: 0,
            expected: None,
        }
    }

    /// Vrai si l'échantillonneur est l'instrument de la piste.
    pub fn is_on(&self) -> bool {
        self.banks[self.current].is_some()
    }

    pub fn is_active(&self) -> bool {
        self.voices.iter().any(Voice::is_busy)
    }

    /// Faux tant que l'ancien contenu sonne encore ; le fait alors taire.
    pub fn make_room(&mut self) -> bool {
        let old = 1 - self.current;
        if self.banks[old].is_none() {
            return true;
        }
        for voice in self.voices.iter_mut().filter(|voice| voice.bank == old) {
            voice.cut();
        }
        false
    }

    /// Rend l'ancien contenu quand plus rien ne le joue, à ne pas détruire sur le
    /// thread audio.
    pub fn take_unused(&mut self) -> Option<Arc<Bank>> {
        let old = 1 - self.current;
        self.banks[old].as_ref()?;
        let mut voices = self.voices.iter();
        if voices.any(|voice| voice.is_busy() && voice.bank == old) {
            return None;
        }
        self.banks[old].take()
    }

    /// Change le contenu. La place doit être libre (`make_room`). Un son présent dans
    /// les deux continue, avec ses nouveaux réglages.
    pub fn set_bank(&mut self, bank: Option<Arc<Bank>>) {
        let old = self.current;
        self.current = 1 - old;
        let same = |zone: u16| {
            let before = self.banks[old].as_ref()?.zone(zone)?;
            let after = bank.as_ref()?.zone(zone)?;
            Arc::ptr_eq(&before.clip, &after.clip).then_some(())
        };
        for voice in self.voices.iter_mut().filter(|voice| voice.is_busy()) {
            if same(voice.zone).is_some() {
                voice.bank = 1 - old;
            } else if bank.is_none() {
                voice.cut();
            }
        }
        self.banks[self.current] = bank;
    }

    /// Tait tout immédiatement.
    pub fn silence(&mut self) {
        self.voices
            .iter_mut()
            .for_each(|voice| voice.stage = Stage::Idle);
        self.expected = None;
    }

    /// Remet les molettes au repos.
    pub fn rest(&mut self) {
        self.wheels = Wheels::new(self.sample_rate);
    }

    /// Note tenue jusqu'à `stop`, indépendante de la lecture.
    pub fn play(&mut self, pitch: u8, velocity: f32) {
        self.stop(pitch);
        self.start(Start {
            wait: 0,
            pitch,
            velocity,
            held: u64::MAX,
            late: 0,
            live: true,
        });
    }

    pub fn stop(&mut self, pitch: u8) {
        for voice in &mut self.voices {
            if voice.live && voice.pitch == pitch {
                // Au moins un échantillon : une frappe brève doit s'entendre.
                voice.held = voice.held.min(1);
            }
        }
    }

    fn start(&mut self, start: Start) {
        let Some(bank) = &self.banks[self.current] else {
            return;
        };
        let pitch = start.pitch.min(MAX_PITCH);
        let velocity = start.velocity.clamp(0.0, 1.0);
        let Some((index, zone)) = bank.find(pitch, velocity) else {
            return;
        };
        let step = ((f64::from(pitch) - f64::from(zone.root)) / 12.0).exp2();
        let mut position = start.late as f64 * step;
        if let Some(looped) = &zone.looped {
            position = looped_place(position, looped);
        }
        if position >= zone.clip.frames() as f64 {
            return;
        }
        let released_at = zone.envelope.map_or(1.0, |envelope| {
            envelope.level(start.late as f32 / self.sample_rate)
        });
        let (current, choke) = (self.current, zone.choke);
        for voice in self.voices.iter_mut().filter(|voice| voice.is_busy()) {
            let other = self.banks[voice.bank].as_ref();
            let group = other.and_then(|bank| bank.zone(voice.zone));
            if choke != 0
                && group.is_some_and(|zone| zone.choke == choke)
                && voice.stage != Stage::Waiting
            {
                voice.cut_at = Some(start.wait);
            }
        }
        let leaving = |voice: &Voice| voice.stage == Stage::Cut || voice.cut_at.is_some();
        let sounding = self
            .voices
            .iter()
            .filter(|voice| voice.is_busy() && !leaving(voice));
        if sounding.count() >= POLYPHONY {
            let sounding = self.voices.iter_mut().filter(|voice| {
                matches!(voice.stage, Stage::Playing | Stage::Release) && !leaving(voice)
            });
            // Une touche relâchée manquera moins qu'une touche tenue.
            let rank = |voice: &Voice| (voice.stage != Stage::Release, voice.order);
            if let Some(oldest) = sounding.min_by_key(|voice| rank(voice)) {
                oldest.cut_at = Some(start.wait);
            }
        }
        // Libre, sinon la plus avancée de celles qu'on coupe.
        let chosen = self.voices.iter_mut().min_by(|a, b| {
            let rank = |voice: &Voice| match voice.stage {
                Stage::Idle => (0, 0.0),
                Stage::Cut => (1, voice.envelope),
                Stage::Release => (2, voice.envelope),
                Stage::Waiting | Stage::Playing => (3, 1.0),
            };
            let (a_rank, b_rank) = (rank(a), rank(b));
            a_rank
                .0
                .cmp(&b_rank.0)
                .then(a_rank.1.total_cmp(&b_rank.1))
                .then(a.order.cmp(&b.order))
        });
        if let Some(voice) = chosen {
            self.started += 1;
            *voice = Voice {
                stage: Stage::Waiting,
                live: start.live,
                pitch,
                held: start.held,
                wait: start.wait,
                order: self.started,
                bank: current,
                zone: index,
                position,
                step,
                velocity,
                age: start.late,
                envelope: 1.0,
                released_at,
                cut_at: None,
            };
        }
    }

    /// Lance les notes de `notes` (triées par départ) jouées par le bloc.
    fn schedule(&mut self, notes: &[Note], position: u64, frames: usize) {
        let first = notes.partition_point(|note| note.start < position);
        if self.expected != Some(position) {
            let resuming = self.expected.is_none();
            // Départ, saut ou retour de boucle : les notes tenues s'éteignent, un son
            // joué en entier continue par-dessus.
            for voice in self.voices.iter_mut().filter(|voice| !voice.live) {
                voice.held = voice.held.min(1);
            }
            for note in &notes[..first] {
                let late = position - note.start;
                let one_shot = self.is_one_shot(note);
                if (one_shot && resuming) || (!one_shot && note.end() > position) {
                    let held = note.end().saturating_sub(position);
                    self.start_note(note, 0, held, late);
                }
            }
        }
        let end = position + frames as u64;
        for note in notes[first..].iter().take_while(|note| note.start < end) {
            self.start_note(note, (note.start - position) as usize, note.length, 0);
        }
        self.expected = Some(end);
    }

    fn is_one_shot(&self, note: &Note) -> bool {
        let bank = self.banks[self.current].as_ref();
        bank.and_then(|bank| bank.find(note.pitch, note.velocity.clamp(0.0, 1.0)))
            .is_some_and(|(_, zone)| zone.one_shot)
    }

    fn start_note(&mut self, note: &Note, wait: usize, held: u64, late: u64) {
        self.start(Start {
            wait,
            pitch: note.pitch,
            velocity: note.velocity,
            held,
            late,
            live: false,
        });
    }

    /// Remplit les tampons (au plus `INTERNAL_BLOCK`). `timeline` : notes, position et
    /// fondu du transport ; `None` si la lecture est muette. `ended` : elle l'est
    /// parce que le contenu est fini, et ce qui sonne va au bout. Renvoie faux si rien
    /// ne sonne, sans toucher les tampons.
    pub fn render(
        &mut self,
        timeline: Option<(&[Note], u64, &[f32])>,
        ended: bool,
        controls: &[ControlEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> bool {
        let frames = left.len();
        let receive = |wheels: &mut Wheels, controls: &mut dyn Iterator<Item = &ControlEvent>| {
            for event in controls {
                wheels.receive(event.controller, event.value);
            }
            wheels.snap();
        };
        if !self.is_active() {
            // Dans le silence, une molette n'a pas à glisser.
            let first = &mut controls.iter().take_while(|event| event.time == 0);
            receive(&mut self.wheels, first);
        }
        if let Some((notes, position, _)) = timeline {
            self.schedule(notes, position, frames);
        } else {
            self.expected = None;
            for voice in self.voices.iter_mut().filter(|voice| !voice.live) {
                if ended {
                    voice.live = true;
                    voice.held = voice.held.min(1);
                } else {
                    // Le fondu du transport l'a déjà ramenée au silence.
                    voice.stage = Stage::Idle;
                }
            }
        }
        if !self.is_active() {
            receive(&mut self.wheels, &mut controls.iter());
            return false;
        }
        let expression = self.wheels.advance(controls, frames);
        let cut = 1.0 / (CUT_SECONDS * self.sample_rate);
        let mut placed = [[0.0; INTERNAL_BLOCK]; 2];
        let mut live = [[0.0; INTERNAL_BLOCK]; 2];
        for voice in self.voices.iter_mut().filter(|voice| voice.is_busy()) {
            let bank = self.banks[voice.bank].as_ref();
            let Some((bank, zone)) = bank.and_then(|bank| Some((bank, bank.zone(voice.zone)?)))
            else {
                voice.stage = Stage::Idle;
                continue;
            };
            let release = 1.0 / (bank.release_seconds * self.sample_rate);
            let [to_left, to_right] = if voice.live { &mut live } else { &mut placed };
            let (to_left, to_right) = (&mut to_left[..frames], &mut to_right[..frames]);
            voice.render(
                zone,
                [release, cut],
                self.sample_rate,
                &expression,
                [to_left, to_right],
            );
            voice.wait = 0;
        }
        left.copy_from_slice(&live[0][..frames]);
        right.copy_from_slice(&live[1][..frames]);
        if let Some((_, _, fades)) = timeline {
            let output = left.iter_mut().zip(right.iter_mut());
            let placed = placed[0].iter().zip(&placed[1]).zip(fades);
            for ((left, right), ((placed_left, placed_right), fade)) in output.zip(placed) {
                *left += placed_left * fade;
                *right += placed_right * fade;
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

    fn ramp(frames: usize) -> Arc<AudioClip> {
        Arc::new(AudioClip::mono(
            (1..=frames).map(|i| i as f32 / 1_000.0).collect(),
        ))
    }

    fn zone(clip: &Arc<AudioClip>, low: u8, high: u8, root: u8) -> Zone {
        Zone {
            clip: Arc::clone(clip),
            low,
            high,
            root,
            gain: 1.0,
            pan: 0.0,
            one_shot: true,
            choke: 0,
            velocities: [0.0, 1.0],
            dynamics: 1.0,
            looped: None,
            envelope: None,
        }
    }

    fn sampler(zones: Vec<Zone>) -> Sampler {
        let mut sampler = Sampler::new(RATE);
        assert!(sampler.make_room());
        sampler.set_bank(Some(Arc::new(Bank::new(zones, 0.01))));
        sampler
    }

    fn note(start: u64, length: u64, pitch: u8) -> Note {
        Note {
            start,
            length,
            pitch,
            velocity: 1.0,
        }
    }

    fn play(sampler: &mut Sampler, notes: &[Note], from: u64, frames: usize) -> Vec<f32> {
        let mut output = vec![0.0; frames];
        let mut position = from;
        for block in output.chunks_mut(100) {
            let mut right = [0.0; 100];
            let timeline = Some((notes, position, &OPEN[..block.len()]));
            sampler.render(timeline, false, &[], block, &mut right[..block.len()]);
            position += block.len() as u64;
        }
        output
    }

    #[test]
    fn a_note_plays_its_own_sound_exactly_and_transposes_others() {
        let clip = ramp(400);
        let mut sampler = sampler(vec![zone(&clip, 36, 36, 36), zone(&clip, 60, 84, 60)]);
        let (samples, _) = clip.samples().unwrap();
        let output = play(
            &mut sampler,
            &[note(130, 10, 36), note(700, 10, 40)],
            0,
            1_000,
        );
        assert!(output[..130].iter().all(|sample| *sample == 0.0));
        assert_eq!(output[130..530], samples[..]);
        assert!(output[530..].iter().all(|sample| *sample == 0.0));
        assert!(!sampler.is_active());
        // Une octave plus haut : deux fois plus vite.
        let output = play(&mut sampler, &[note(1_000, 10, 72)], 1_000, 300);
        for (index, sample) in output[..190].iter().enumerate() {
            assert!((sample - samples[2 * index]).abs() < 1.0e-5);
        }
        assert!(output[200..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn held_notes_release_and_a_choke_group_cuts() {
        let long = Arc::new(AudioClip::mono(vec![1.0; 10_000]));
        let mut held = zone(&long, 60, 60, 60);
        held.one_shot = false;
        let (mut open, mut closed) = (zone(&long, 46, 46, 46), zone(&long, 42, 42, 42));
        (open.choke, closed.choke) = (1, 1);
        closed.gain = 0.5;
        let mut sampler = sampler(vec![held, open, closed]);
        let output = play(&mut sampler, &[note(0, 1_000, 60)], 0, 2_000);
        assert_eq!(output[999], 1.0);
        assert!((output[1_240] - 0.5).abs() < 0.01);
        assert_eq!(output[1_500], 0.0);

        let notes = [note(2_000, 10, 46), note(3_050, 10, 42)];
        let output = play(&mut sampler, &notes, 2_000, 2_000);
        assert_eq!(output[1_049], 1.0);
        assert_eq!(output[1_400], 0.5);
        let steps = output[1_060..1_300].windows(2);
        assert!(
            steps
                .into_iter()
                .all(|pair| (pair[0] - pair[1]).abs() < 0.01)
        );
    }

    #[test]
    fn many_notes_never_click_or_overflow() {
        let long = Arc::new(AudioClip::mono(vec![0.01; 100_000]));
        let mut sampler = sampler(vec![zone(&long, 0, 127, 60)]);
        let notes: Vec<_> = (0..200).map(|i| note(i * 200, 10, 60)).collect();
        let output = play(&mut sampler, &notes, 0, 40_000);
        let loudest = output.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
        assert!((0.63..0.67).contains(&loudest), "{loudest}");
        let steps = output.windows(2).map(|pair| pair[0] - pair[1]);
        assert!(steps.fold(0.0, f32::max) < 0.011);
    }

    #[test]
    fn a_new_bank_keeps_what_sounds_and_gives_the_old_one_back() {
        let long = Arc::new(AudioClip::mono(vec![1.0; 100_000]));
        let other = Arc::new(AudioClip::mono(vec![1.0; 100_000]));
        let mut sampler = sampler(vec![zone(&long, 60, 60, 60)]);
        play(&mut sampler, &[note(0, 10, 60)], 0, 100);
        let quieter = Zone {
            gain: 0.5,
            ..zone(&long, 60, 60, 60)
        };
        sampler.set_bank(Some(Arc::new(Bank::new(vec![quieter], 0.01))));
        assert!(sampler.take_unused().is_some());
        assert_eq!(play(&mut sampler, &[], 100, 100), [0.5; 100]);
        // Un autre son : l'ancien finit, sauf s'il faut sa place.
        assert!(sampler.make_room());
        sampler.set_bank(Some(Arc::new(Bank::new(
            vec![zone(&other, 60, 60, 60)],
            0.01,
        ))));
        assert!(sampler.take_unused().is_none());
        assert_eq!(play(&mut sampler, &[], 200, 100), [0.5; 100]);
        assert!(!sampler.make_room());
        play(&mut sampler, &[], 300, 300);
        assert!(sampler.take_unused().is_some());
        assert!(sampler.make_room());
    }

    #[test]
    fn each_strength_plays_its_layer() {
        let layer = |value: f32, soft: f32, loud: f32| Zone {
            velocities: [soft, loud],
            dynamics: 0.0,
            ..zone(&Arc::new(AudioClip::mono(vec![value; 500])), 60, 60, 60)
        };
        // Rien entre 0,5 et 0,7 : la couche la plus proche joue.
        let zones = vec![
            layer(0.1, 0.0, 0.3),
            layer(0.2, 0.3, 0.5),
            layer(0.4, 0.7, 1.0),
        ];
        let mut sampler = sampler(zones);
        let mut from = 0;
        for (velocity, expected) in [
            (0.0, 0.1),
            (0.3, 0.1),
            (0.31, 0.2),
            (0.58, 0.2),
            (0.65, 0.4),
            (1.0, 0.4),
        ] {
            let played = Note {
                velocity,
                ..note(from, 10, 60)
            };
            let output = play(&mut sampler, &[played], from, 600);
            assert_eq!(output[100], expected, "{velocity}");
            from += 600;
        }
        let half = Zone {
            dynamics: 0.5,
            ..layer(1.0, 0.0, 1.0)
        };
        sampler = self::sampler(vec![half]);
        let played = Note {
            velocity: 0.5,
            ..note(0, 10, 60)
        };
        assert_eq!(play(&mut sampler, &[played], 0, 10)[5], 0.75);
    }

    #[test]
    fn a_loop_lasts_as_long_as_the_key_without_a_step() {
        // Une attaque, puis un sinus de 100 échantillons par tour ; la boucle ne tombe
        // pas sur un nombre entier de tours et compte sur son fondu.
        let wave = |i: usize| (i as f32 / 100.0 * std::f32::consts::TAU).sin() * 0.5;
        let clip = Arc::new(AudioClip::mono((0..4_000).map(wave).collect()));
        for (end, fade, highest) in [(3_000, 0, 0.032), (3_037, 800, 0.036), (3_050, 0, 1.0)] {
            let looped = Zone {
                looped: Some(SampleLoop {
                    start: 1_000,
                    end,
                    fade,
                }),
                ..zone(&clip, 0, 127, 60)
            };
            let mut sampler = sampler(vec![looped]);
            let output = play(&mut sampler, &[note(0, 20_000, 60)], 0, 21_000);
            assert!(output[19_800..20_000].iter().any(|s| s.abs() > 0.2));
            assert!(output[20_500..].iter().all(|s| *s == 0.0));
            let steps = output.windows(2).map(|pair| (pair[0] - pair[1]).abs());
            let step = steps.fold(0.0, f32::max);
            assert!(step < highest, "{end} {step}");
        }
        // Reprise en cours de note : la même place que sans saut.
        let looped = Zone {
            looped: Some(SampleLoop {
                start: 1_000,
                end: 3_000,
                fade: 0,
            }),
            ..zone(&clip, 0, 127, 60)
        };
        let notes = [note(0, 20_000, 60)];
        let whole = play(&mut sampler(vec![looped.clone()]), &notes, 0, 12_000);
        let late = play(&mut sampler(vec![looped]), &notes, 10_000, 2_000);
        assert_eq!(whole[10_000..], late[..]);
    }

    #[test]
    fn a_released_key_stops_its_sound() {
        let clip = Arc::new(AudioClip::mono(vec![0.5; 48_000]));
        let held = |looped| Zone {
            one_shot: false,
            looped,
            ..zone(&clip, 0, 127, 60)
        };
        let forever = SampleLoop {
            start: 1_000,
            end: 40_000,
            fade: 100,
        };
        for zone in [held(None), held(Some(forever))] {
            let mut sampler = sampler(vec![zone]);
            let (mut left, mut right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
            let mut run = |sampler: &mut Sampler, blocks: usize| {
                (0..blocks)
                    .filter(|_| sampler.render(None, false, &[], &mut left, &mut right))
                    .count()
            };
            sampler.play(60, 1.0);
            sampler.play(64, 1.0);
            assert_eq!(run(&mut sampler, 50), 50);
            // L'autre touche tient toujours.
            sampler.stop(60);
            assert_eq!(run(&mut sampler, 100), 100);
            let busy = sampler.voices.iter().filter(|voice| voice.is_busy());
            assert_eq!(busy.count(), 1);
            sampler.stop(64);
            assert!(run(&mut sampler, 100) < 60);
            assert!(!sampler.is_active());
        }
    }

    #[test]
    fn an_envelope_shapes_the_sound_and_its_end() {
        let clip = Arc::new(AudioClip::mono(vec![1.0; 48_000]));
        let shaped = |sustain: f32| Zone {
            one_shot: false,
            envelope: Some(Envelope {
                attack: 0.01,
                decay: 0.02,
                sustain,
                release: 0.05,
            }),
            ..zone(&clip, 60, 60, 60)
        };
        let notes = [note(0, 9_600, 60)];
        let output = play(&mut sampler(vec![shaped(0.25)]), &notes, 0, 14_400);
        assert_eq!(output[0], 0.0);
        assert!((output[240] - 0.5).abs() < 0.01);
        assert!((output[960] - (0.25 + 0.75 * 0.25)).abs() < 0.01);
        assert!((output[9_000] - 0.25).abs() < 1.0e-3);
        assert!((output[10_800] - 0.25 * 0.25).abs() < 0.01);
        assert!(output[12_100..].iter().all(|s| *s == 0.0));
        let steps = output.windows(2).map(|pair| (pair[0] - pair[1]).abs());
        assert!(steps.fold(0.0, f32::max) < 0.005);
        // Sans tenue, la voix se libère dès la fin de la descente.
        let mut short = sampler(vec![shaped(0.0)]);
        play(&mut short, &[note(0, 40_000, 60)], 0, 1_600);
        assert!(!short.is_active());
    }

    #[test]
    fn a_released_key_gives_its_voice_first() {
        let long = Arc::new(AudioClip::mono(vec![0.01; 200_000]));
        let held = Zone {
            one_shot: false,
            ..zone(&long, 0, 127, 60)
        };
        let mut sampler = Sampler::new(RATE);
        assert!(sampler.make_room());
        sampler.set_bank(Some(Arc::new(Bank::new(vec![held], 10.0))));
        // La première tient ; les autres sont relâchées et s'éteignent lentement.
        let mut notes = vec![note(0, 100_000, 20)];
        notes.extend((1..100).map(|i| note(i * 100, 50, 60)));
        play(&mut sampler, &notes, 0, 12_000);
        let mut held = sampler.voices.iter().filter(|voice| voice.is_busy());
        assert!(held.any(|voice| voice.pitch == 20 && voice.stage == Stage::Playing));
    }

    #[test]
    fn the_end_rings_on_but_a_pause_is_silent() {
        let long = Arc::new(AudioClip::mono(vec![1.0; 100_000]));
        for ended in [true, false] {
            let mut sampler = sampler(vec![zone(&long, 60, 60, 60)]);
            play(&mut sampler, &[note(0, 10, 60)], 0, 100);
            let (mut left, mut right) = ([0.0; 100], [0.0; 100]);
            let sounds = sampler.render(None, ended, &[], &mut left, &mut right);
            assert_eq!((sounds, left[99] == 1.0), (ended, ended));
        }
    }
}

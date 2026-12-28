//! Instrument qui joue des sons enregistrés, un par touche ou transposés sur une
//! étendue de touches. Polyphonie fixe, allouée à la création.

use std::sync::Arc;

use crate::clip::AudioClip;
use crate::control::ControlEvent;
use crate::dsp::pan_gains;
use crate::engine::INTERNAL_BLOCK;
use crate::synth::{Expression, MAX_PITCH, Note, Wheels};

/// Notes entendues à la fois.
const POLYPHONY: usize = 32;
/// Quelques voix de plus laissent s'éteindre celles qu'une note remplace.
const VOICES: usize = POLYPHONY + 16;
/// Extinction d'un son coupé par un autre.
const CUT_SECONDS: f32 = 0.004;

/// Son et touches qui le jouent.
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
}

/// Contenu de l'échantillonneur, immuable.
#[derive(Debug)]
pub struct Bank {
    zones: Vec<Zone>,
    /// Zone de chaque touche.
    keys: [Option<u16>; MAX_PITCH as usize + 1],
    release_seconds: f32,
}

impl Bank {
    /// Si deux zones se disputent une touche, la première gagne.
    pub fn new(zones: Vec<Zone>, release_seconds: f32) -> Self {
        let mut keys = [None; MAX_PITCH as usize + 1];
        for (zone, index) in zones.iter().zip(0..u16::MAX).rev() {
            if zone
                .clip
                .samples()
                .is_some_and(|(left, _)| !left.is_empty())
            {
                for key in zone.low..=zone.high.min(MAX_PITCH) {
                    keys[usize::from(key)] = Some(index);
                }
            }
        }
        Self {
            zones,
            keys,
            release_seconds: release_seconds.clamp(0.001, 30.0),
        }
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
    envelope: f32,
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
        expression: &Expression,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let Some((from_left, from_right)) = zone.clip.samples() else {
            self.stage = Stage::Idle;
            return;
        };
        let (gain_left, gain_right) = pan_gains(zone.pan);
        let gain = zone.gain * self.velocity;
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
            let place = self.position as usize;
            let part = (self.position - place as f64) as f32;
            *left +=
                read(from_left, place, part) * self.envelope * gain_left * expression.level[index];
            *right += read(from_right, place, part)
                * self.envelope
                * gain_right
                * expression.level[index];
            self.position += self.step * f64::from(expression.pitch[index]);
            if self.stage == Stage::Playing && !zone.one_shot {
                self.held = self.held.saturating_sub(1);
                if self.held == 0 {
                    self.stage = Stage::Release;
                }
            }
        }
    }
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
            if voice.live && voice.pitch == pitch && voice.held == u64::MAX {
                // Au moins un échantillon : une frappe brève doit s'entendre.
                voice.held = 1;
            }
        }
    }

    fn start(&mut self, start: Start) {
        let Some(bank) = &self.banks[self.current] else {
            return;
        };
        let pitch = start.pitch.min(MAX_PITCH);
        let found =
            bank.keys[usize::from(pitch)].and_then(|index| Some((index, bank.zone(index)?)));
        let Some((index, zone)) = found else {
            return;
        };
        let step = ((f64::from(pitch) - f64::from(zone.root)) / 12.0).exp2();
        let position = start.late as f64 * step;
        if position >= zone.clip.frames() as f64 {
            return;
        }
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
            if let Some(oldest) = sounding.min_by_key(|voice| voice.order) {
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
                velocity: start.velocity.clamp(0.0, 1.0),
                envelope: 1.0,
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
                let one_shot = self.is_one_shot(note.pitch);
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

    fn is_one_shot(&self, pitch: u8) -> bool {
        let bank = self.banks[self.current].as_ref();
        bank.and_then(|bank| bank.zone(bank.keys[usize::from(pitch.min(MAX_PITCH))]?))
            .is_some_and(|zone| zone.one_shot)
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
            voice.render(zone, [release, cut], &expression, to_left, to_right);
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
        assert!((0.31..0.34).contains(&loudest), "{loudest}");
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

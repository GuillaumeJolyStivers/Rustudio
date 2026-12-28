//! Arpégiateur : égrène les notes tenues, au rythme du morceau.
//!
//! En direct, il traduit les touches enfoncées en départs et fins de notes, pour
//! n'importe quel instrument. Sur la timeline, [`arpeggiate`] applique la même règle à
//! l'avance : la lecture et l'export jouent alors des notes ordinaires.

use serde::{Deserialize, Serialize};

use crate::plugin::PlayState;
use crate::synth::MAX_PITCH;
use crate::tempo::TempoMap;

/// Pas d'un cycle d'accents, au plus.
pub const ARP_STEPS: usize = 16;
pub const MAX_ARP_OCTAVES: u8 = 4;
pub const MAX_ARP_SWING: f32 = 0.75;
/// Touches retenues à la fois.
const KEYS: usize = 32;
/// Notes en cours à la fois.
const SOUNDING: usize = 64;
/// Une touche enfoncée juste après un pas en fait encore partie, à cette part près.
const LATE: f64 = 0.25;
/// Écart sans importance entre deux instants, en noires.
const SAME: f64 = 1.0e-6;
/// Notes d'un arpège écrit, au plus.
const MAX_WRITTEN: usize = 500_000;
/// De même sur la timeline, où les notes sont arrondies à l'échantillon.
const NEAR: f64 = 1.0e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ArpOrder {
    #[default]
    Up,
    Down,
    UpDown,
    DownUp,
    /// Dans l'ordre où les touches ont été enfoncées.
    Played,
    Random,
    /// Toutes les notes à chaque pas.
    Chord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ArpRate {
    Half,
    Quarter,
    Eighth,
    EighthTriplet,
    #[default]
    Sixteenth,
    SixteenthTriplet,
    ThirtySecond,
}

impl ArpRate {
    /// Durée d'un pas, en noires.
    pub fn quarters(self) -> f64 {
        match self {
            Self::Half => 2.0,
            Self::Quarter => 1.0,
            Self::Eighth => 0.5,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::Sixteenth => 0.25,
            Self::SixteenthTriplet => 1.0 / 6.0,
            Self::ThirtySecond => 0.125,
        }
    }

    /// Un swing n'a de sens qu'avec des pas qui vont par deux.
    pub fn swings(self) -> bool {
        !matches!(self, Self::EighthTriplet | Self::SixteenthTriplet)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArpSettings {
    pub enabled: bool,
    pub order: ArpOrder,
    pub rate: ArpRate,
    /// Étendue, à partir des notes tenues.
    pub octaves: u8,
    /// Durée d'une note, en part du pas.
    pub gate: f32,
    /// Retard d'un pas sur deux, en part du pas.
    pub swing: f32,
    /// Compte les pas depuis le début de l'accord au lieu de la mesure.
    pub restart: bool,
    /// En direct, continue une fois les touches relâchées, jusqu'aux suivantes.
    pub hold: bool,
    /// Force de chaque pas, en centièmes ; 0 : un silence.
    pub accents: [u8; ARP_STEPS],
    /// Pas avant que les accents recommencent.
    pub length: u8,
}

impl Default for ArpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            order: ArpOrder::default(),
            rate: ArpRate::default(),
            octaves: 1,
            gate: 0.6,
            swing: 0.0,
            restart: false,
            hold: false,
            accents: [100; ARP_STEPS],
            length: 8,
        }
    }
}

impl ArpSettings {
    pub fn sanitized(mut self) -> Self {
        let within = |value: f32, low: f32, high: f32, rest: f32| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                rest
            }
        };
        self.octaves = self.octaves.clamp(1, MAX_ARP_OCTAVES);
        self.gate = within(self.gate, 0.05, 1.0, 0.6);
        self.swing = within(self.swing, 0.0, MAX_ARP_SWING, 0.0);
        self.length = self.length.clamp(1, ARP_STEPS as u8);
        self.accents = self.accents.map(|accent| accent.min(100));
        self
    }

    /// Force du pas de ce rang, de 0 à 1.
    fn accent(&self, rank: u64) -> f32 {
        let place = rank % u64::from(self.length.max(1));
        let accent = self.accents.get(place as usize).copied().unwrap_or(100);
        f32::from(accent) / 100.0
    }
}

/// Où tombent les pas : à partir d'un instant, et jusqu'à la mesure suivante.
#[derive(Clone, Copy)]
struct Steps {
    origin: f64,
    /// Infinie si les pas ne suivent pas les mesures.
    length: f64,
    step: f64,
    swing: f64,
}

impl Steps {
    fn new(settings: &ArpSettings, origin: f64, length: f64) -> Self {
        let swing = if settings.rate.swings() {
            f64::from(settings.swing)
        } else {
            0.0
        };
        Self {
            origin,
            length,
            step: settings.rate.quarters(),
            swing,
        }
    }

    fn time(&self, rank: u64) -> f64 {
        let late = if rank % 2 == 1 { self.swing } else { 0.0 };
        self.origin + (rank as f64 + late) * self.step
    }

    /// Dernier pas à cet instant ou avant.
    fn last(&self, time: f64) -> u64 {
        let rank = ((time - self.origin) / self.step).max(0.0) as u64 + 1;
        // Le swing retarde un pas : au plus deux rangs à redescendre.
        let before = (rank.saturating_sub(2)..=rank).rev();
        before
            .into_iter()
            .find(|rank| self.time(*rank) <= time)
            .unwrap_or(0)
    }

    /// Pas suivant ; `None` si la mesure suivante commence avant.
    fn after(&self, rank: u64) -> Option<u64> {
        (self.time(rank + 1) < self.origin + self.length - SAME).then_some(rank + 1)
    }
}

#[derive(Clone, Copy, Default)]
struct Key {
    pitch: u8,
    velocity: f32,
    /// Ordre d'arrivée.
    order: u64,
    /// Relâchée, mais retenue.
    up: bool,
}

/// Touches tenues, de la plus grave à la plus aiguë, et progression dans l'ordre choisi.
#[derive(Clone, Copy)]
struct Picker {
    keys: [Key; KEYS],
    count: usize,
    arrived: u64,
    /// Pas joués depuis le début de l'accord.
    played: u64,
}

impl Picker {
    fn new() -> Self {
        Self {
            keys: [Key::default(); KEYS],
            count: 0,
            arrived: 0,
            played: 0,
        }
    }

    fn keys(&self) -> &[Key] {
        &self.keys[..self.count]
    }

    fn press(&mut self, pitch: u8, velocity: f32) {
        self.release(pitch);
        if self.count == KEYS {
            return;
        }
        let place = self.keys().partition_point(|key| key.pitch < pitch);
        self.keys.copy_within(place..self.count, place + 1);
        self.arrived += 1;
        self.keys[place] = Key {
            pitch,
            velocity,
            order: self.arrived,
            up: false,
        };
        self.count += 1;
    }

    fn release(&mut self, pitch: u8) {
        self.retain(|key| key.pitch != pitch);
    }

    fn retain(&mut self, kept: impl Fn(&Key) -> bool) {
        let mut count = 0;
        for index in 0..self.count {
            if kept(&self.keys[index]) {
                self.keys[count] = self.keys[index];
                count += 1;
            }
        }
        self.count = count;
    }

    /// Notes du prochain pas. `seed` : le même donne le même tirage.
    fn next(&mut self, settings: &ArpSettings, seed: u64, mut play: impl FnMut(u8, f32)) {
        let count = self.count as u64;
        if count == 0 {
            return;
        }
        let octaves = u64::from(settings.octaves.max(1));
        let total = count * octaves;
        let there_and_back = |played: u64| {
            let period = (2 * total - 2).max(1);
            let place = played % period;
            place.min(period - place).min(total - 1)
        };
        let played = self.played;
        self.played += 1;
        let place = match settings.order {
            ArpOrder::Up | ArpOrder::Played => played % total,
            ArpOrder::Down => total - 1 - played % total,
            ArpOrder::UpDown => there_and_back(played),
            ArpOrder::DownUp => total - 1 - there_and_back(played),
            ArpOrder::Random => scramble(seed) % total,
            ArpOrder::Chord => {
                for key in self.keys() {
                    play(raised(key.pitch, played % octaves), key.velocity);
                }
                return;
            }
        };
        let rank = (place % count) as usize;
        let key = if settings.order == ArpOrder::Played {
            let earlier = |key: &Key| self.keys().iter().filter(|k| k.order < key.order).count();
            self.keys().iter().find(|key| earlier(key) == rank)
        } else {
            self.keys().get(rank)
        };
        if let Some(key) = key {
            play(raised(key.pitch, place / count), key.velocity);
        }
    }
}

/// Monte d'octaves, sans sortir du clavier.
fn raised(pitch: u8, octaves: u64) -> u8 {
    let mut pitch = u64::from(pitch) + 12 * octaves;
    while pitch > u64::from(MAX_PITCH) {
        pitch -= 12;
    }
    pitch as u8
}

fn scramble(seed: u64) -> u64 {
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    state ^ (state >> 31)
}

/// Départ ou fin de note à donner à l'instrument.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArpEvent {
    pub pitch: u8,
    /// `None` : fin de la note.
    pub velocity: Option<f32>,
}

/// Arpégiateur des notes jouées en direct. Mémoire fixe.
pub(crate) struct Arp {
    settings: ArpSettings,
    sample_rate: f64,
    picker: Picker,
    /// Un accord commence : son premier pas n'est pas joué.
    fresh: bool,
    /// Noires depuis le début de l'accord.
    clock: f64,
    /// Dernier pas joué, et position au bloc précédent, en noires.
    last: Option<f64>,
    before: f64,
    on_grid: bool,
    /// Notes en cours et échantillons qui leur restent.
    sounding: [Option<(u8, f64)>; SOUNDING],
    events: [ArpEvent; SOUNDING + KEYS],
    count: usize,
}

impl Arp {
    pub fn new(sample_rate: f32) -> Self {
        let blank = ArpEvent {
            pitch: 0,
            velocity: None,
        };
        Self {
            settings: ArpSettings::default(),
            sample_rate: f64::from(sample_rate),
            picker: Picker::new(),
            fresh: false,
            clock: 0.0,
            last: None,
            before: 0.0,
            on_grid: false,
            sounding: [None; SOUNDING],
            events: [blank; SOUNDING + KEYS],
            count: 0,
        }
    }

    pub fn is_on(&self) -> bool {
        self.settings.enabled
    }

    /// Une note sonne encore, ou une touche en jouera d'autres.
    pub fn is_busy(&self) -> bool {
        self.picker.count > 0 || self.sounding.iter().any(Option::is_some)
    }

    pub fn configure(&mut self, settings: ArpSettings) {
        self.settings = settings.sanitized();
        if !self.settings.enabled {
            self.picker.count = 0;
        } else if !self.settings.hold {
            self.let_go();
        }
    }

    /// Oublie les touches relâchées mais retenues.
    pub fn let_go(&mut self) {
        self.picker.retain(|key| !key.up);
    }

    pub fn press(&mut self, pitch: u8, velocity: f32) {
        if self.picker.keys().iter().all(|key| key.up) {
            self.picker.count = 0;
            self.picker.played = 0;
            self.fresh = true;
        }
        self.picker.press(pitch.min(MAX_PITCH), velocity);
    }

    /// Faux si l'arpégiateur ne tenait pas cette touche.
    pub fn release(&mut self, pitch: u8) -> bool {
        let keys = &mut self.picker.keys[..self.picker.count];
        let Some(key) = keys.iter_mut().find(|key| key.pitch == pitch) else {
            return false;
        };
        if self.settings.hold {
            key.up = true;
        } else {
            self.picker.release(pitch);
        }
        true
    }

    /// Événements de ce bloc, tous à son début : un bloc dure moins de 3 ms.
    pub fn events(&self) -> &[ArpEvent] {
        &self.events[..self.count]
    }

    fn push(&mut self, pitch: u8, velocity: Option<f32>) {
        if let Some(event) = self.events.get_mut(self.count) {
            *event = ArpEvent { pitch, velocity };
            self.count += 1;
        }
    }

    /// Avance d'un bloc. Temps réel.
    pub fn advance(&mut self, state: &PlayState, frames: usize) {
        self.count = 0;
        for index in 0..SOUNDING {
            if let Some((pitch, left)) = &mut self.sounding[index] {
                *left -= frames as f64;
                if *left <= 0.0 {
                    let pitch = *pitch;
                    self.sounding[index] = None;
                    self.push(pitch, None);
                }
            }
        }
        if self.picker.count == 0 {
            return;
        }
        let per_frame = f64::from(state.tempo) / 60.0 / self.sample_rate;
        let passed = frames as f64 * per_frame;
        if self.fresh {
            self.clock = 0.0;
        }
        let on_grid = state.playing && !self.settings.restart;
        let (now, steps) = if on_grid {
            let bar = state.signature.bar();
            let steps = Steps::new(&self.settings, state.bar_start, bar);
            (state.quarters, steps)
        } else {
            (self.clock, Steps::new(&self.settings, 0.0, f64::INFINITY))
        };
        if on_grid != self.on_grid || now < self.before - SAME {
            // Départ, arrêt ou retour en arrière : tout pas est à nouveau à jouer.
            self.last = None;
        }
        (self.on_grid, self.before) = (on_grid, now);
        self.clock += passed;
        let current = steps.last(now + SAME);
        let is_late = now - steps.time(current);
        let due = if std::mem::take(&mut self.fresh) && is_late < LATE * steps.step {
            Some((current, steps.time(current)))
        } else {
            let (rank, time) = if (now - steps.time(current)).abs() <= SAME {
                (current, steps.time(current))
            } else {
                match steps.after(current) {
                    Some(rank) => (rank, steps.time(rank)),
                    None => (0, steps.origin + steps.length),
                }
            };
            let done = self
                .last
                .is_some_and(|last| (last - time).abs() < 4.0 * SAME);
            (time < now + passed && !done).then_some((rank, time))
        };
        if let Some((rank, time)) = due {
            self.last = Some(time);
            let late = (now - time).max(0.0);
            self.play(rank, (time / steps.step).round() as u64, late, per_frame);
        }
    }

    /// Joue un pas, commencé il y a `late` noires.
    fn play(&mut self, rank: u64, seed: u64, late: f64, per_frame: f64) {
        let accent = self.settings.accent(rank);
        if accent <= 0.0 {
            return;
        }
        let step = self.settings.rate.quarters();
        let length = (f64::from(self.settings.gate) * step - late).max(0.05 * step) / per_frame;
        let settings = self.settings;
        let mut picker = self.picker;
        picker.next(&settings, seed, |pitch, velocity| {
            let sounding = &mut self.sounding;
            // La même hauteur repart : elle s'arrête d'abord.
            let same = |slot: &Option<(u8, f64)>| slot.is_some_and(|(p, _)| p == pitch);
            let place = sounding.iter().position(same);
            let Some(place) = place.or_else(|| sounding.iter().position(Option::is_none)) else {
                return;
            };
            if sounding[place].replace((pitch, length)).is_some() {
                self.push(pitch, None);
            }
            self.push(pitch, Some(velocity * accent));
        });
        self.picker = picker;
    }
}

/// Note en noires, sur la timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArpNote {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub velocity: f32,
}

/// Remplace des notes tenues par leur arpège. Hors du thread audio.
pub fn arpeggiate(notes: &[ArpNote], settings: &ArpSettings, map: &TempoMap) -> Vec<ArpNote> {
    let settings = settings.sanitized();
    let mut notes: Vec<_> = notes
        .iter()
        .filter(|note| note.end > note.start && note.start.is_finite() && note.end.is_finite())
        .copied()
        .collect();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut output = Vec::new();
    let mut rest = notes.as_slice();
    while let Some(first) = rest.first() {
        // Un accord dure tant qu'au moins une de ses notes est tenue.
        let mut end = first.end;
        let mut count = 1;
        while let Some(note) = rest.get(count).filter(|note| note.start < end - NEAR) {
            end = end.max(note.end);
            count += 1;
        }
        let (chord, others) = rest.split_at(count);
        play_chord(chord, end, &settings, map, &mut output);
        rest = others;
    }
    output
}

fn play_chord(
    mut notes: &[ArpNote],
    end: f64,
    settings: &ArpSettings,
    map: &TempoMap,
    output: &mut Vec<ArpNote>,
) {
    let start = notes[0].start;
    let bar = |quarters: f64| {
        let (start, end) = map.bar(quarters + NEAR);
        Steps::new(settings, start, end - start)
    };
    let mut steps = if settings.restart {
        Steps::new(settings, start, f64::INFINITY)
    } else {
        bar(start)
    };
    let window = LATE * steps.step;
    let mut rank = steps.last(start + NEAR);
    let mut picker = Picker::new();
    loop {
        let time = steps.time(rank);
        if time >= end - NEAR || output.len() >= MAX_WRITTEN {
            return;
        }
        while notes.first().is_some_and(|note| note.end <= time + NEAR) {
            notes = &notes[1..];
        }
        picker.count = 0;
        let mut from = f64::INFINITY;
        for note in notes.iter().take_while(|note| note.start < time + window) {
            if note.end > time + NEAR {
                picker.press(note.pitch, note.velocity);
                from = from.min(note.start);
            }
        }
        let accent = settings.accent(rank);
        if picker.count > 0 && accent > 0.0 {
            let from = from.max(time);
            let seed = (time / steps.step).round() as u64;
            let length = f64::from(settings.gate) * steps.step - (from - time);
            let until = from + length.max(0.05 * steps.step);
            picker.next(settings, seed, |pitch, velocity| {
                output.push(ArpNote {
                    start: from,
                    end: until,
                    pitch,
                    velocity: velocity * accent,
                });
            });
        }
        if let Some(next) = steps.after(rank) {
            rank = next;
        } else {
            steps = bar(steps.origin + steps.length);
            rank = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempo::Signature;

    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 128;

    fn chord(start: f64, end: f64, pitches: &[u8]) -> Vec<ArpNote> {
        let note = |pitch: &u8| ArpNote {
            start,
            end,
            pitch: *pitch,
            velocity: 0.8,
        };
        pitches.iter().map(note).collect()
    }

    fn settings(order: ArpOrder, octaves: u8) -> ArpSettings {
        ArpSettings {
            enabled: true,
            order,
            octaves,
            rate: ArpRate::Eighth,
            ..Default::default()
        }
    }

    fn pitches(notes: &[ArpNote]) -> Vec<u8> {
        notes.iter().map(|note| note.pitch).collect()
    }

    #[test]
    fn every_order_goes_through_the_chord() {
        let map = TempoMap::constant(120.0);
        let held = chord(0.0, 4.0, &[67, 60, 64]);
        let run = |order, octaves| pitches(&arpeggiate(&held, &settings(order, octaves), &map));
        assert_eq!(run(ArpOrder::Up, 1), [60, 64, 67, 60, 64, 67, 60, 64]);
        assert_eq!(run(ArpOrder::Up, 2), [60, 64, 67, 72, 76, 79, 60, 64]);
        assert_eq!(run(ArpOrder::Down, 2), [79, 76, 72, 67, 64, 60, 79, 76]);
        assert_eq!(run(ArpOrder::UpDown, 1), [60, 64, 67, 64, 60, 64, 67, 64]);
        assert_eq!(run(ArpOrder::DownUp, 1), [67, 64, 60, 64, 67, 64, 60, 64]);
        assert_eq!(run(ArpOrder::Played, 1), [67, 60, 64, 67, 60, 64, 67, 60]);
        assert_eq!(run(ArpOrder::Chord, 2).len(), 24);
        assert_eq!(run(ArpOrder::Chord, 2)[..6], [60, 64, 67, 72, 76, 79]);
        let random = run(ArpOrder::Random, 2);
        assert_eq!(random, run(ArpOrder::Random, 2));
        assert!(random.iter().any(|pitch| *pitch != random[0]));
        // Une seule note, et le haut du clavier.
        let high = chord(0.0, 1.0, &[125]);
        let run = |order| pitches(&arpeggiate(&high, &settings(order, 4), &map));
        assert_eq!(run(ArpOrder::UpDown), [125, 125]);
        for order in [ArpOrder::Up, ArpOrder::Down, ArpOrder::DownUp] {
            assert!(run(order).iter().all(|pitch| *pitch == 125));
        }
    }

    #[test]
    fn steps_follow_the_bar_the_swing_and_the_accents() {
        let map = TempoMap::constant(120.0);
        let mut arp = settings(ArpOrder::Up, 1);
        arp.swing = 0.5;
        arp.gate = 0.5;
        (arp.accents[1], arp.accents[2], arp.length) = (0, 50, 4);
        let notes = arpeggiate(&chord(0.0, 4.0, &[60, 64]), &arp, &map);
        let starts: Vec<_> = notes.iter().map(|note| note.start).collect();
        assert_eq!(starts, [0.0, 1.0, 1.75, 2.0, 3.0, 3.75]);
        // Un silence ne saute pas de note.
        assert_eq!(pitches(&notes), [60, 64, 60, 64, 60, 64]);
        assert_eq!(notes[0].end, 0.25);
        assert!((notes[1].velocity - 0.4).abs() < 1.0e-6);
        // Entre deux pas, l'accord attend le suivant, ou compte depuis son début.
        arp = settings(ArpOrder::Up, 1);
        let late = chord(0.3, 1.4, &[60]);
        let start = |arp: &ArpSettings| arpeggiate(&late, arp, &map)[0].start;
        assert_eq!(start(&arp), 0.5);
        arp.restart = true;
        assert_eq!(start(&arp), 0.3);
        // À peine en retard, il fait encore partie du pas.
        arp.restart = false;
        let loose = [chord(1.03, 2.0, &[60]), chord(1.05, 2.0, &[64])].concat();
        let notes = arpeggiate(&loose, &arp, &map);
        assert_eq!(notes[0].start, 1.03);
        assert!((notes[0].end - 1.3).abs() < 1.0e-6);
        assert_eq!((notes.len(), notes[1].start), (2, 1.5));
    }

    #[test]
    fn touching_chords_start_again_and_odd_bars_realign() {
        let map = TempoMap::new(120.0, Signature { beats: 7, unit: 8 }, &[]);
        let arp = ArpSettings {
            rate: ArpRate::Quarter,
            ..settings(ArpOrder::Up, 1)
        };
        let held = [chord(0.0, 3.5, &[60, 64]), chord(3.5, 7.0, &[62, 65])].concat();
        let notes = arpeggiate(&held, &arp, &map);
        let starts: Vec<_> = notes.iter().map(|note| note.start).collect();
        assert_eq!(starts, [0.0, 1.0, 2.0, 3.0, 3.5, 4.5, 5.5, 6.5]);
        assert_eq!(pitches(&notes), [60, 64, 60, 64, 62, 65, 62, 65]);
    }

    fn state(playing: bool, position: u64) -> PlayState {
        let quarters = position as f64 / RATE * 2.0;
        PlayState {
            playing,
            ended: false,
            position,
            tempo: 120.0,
            signature: Signature::default(),
            quarters,
            bar_start: (quarters / 4.0).floor() * 4.0,
            bar: (quarters / 4.0) as u64,
        }
    }

    /// Départs et fins entendus, avec leur instant en échantillons.
    fn run(arp: &mut Arp, playing: bool, from: u64, blocks: usize) -> Vec<(u64, u8, bool)> {
        let mut heard = Vec::new();
        for block in 0..blocks {
            let position = from + (block * BLOCK) as u64;
            arp.advance(&state(playing, position), BLOCK);
            let events = arp.events().iter();
            heard.extend(events.map(|e| (position, e.pitch, e.velocity.is_some())));
        }
        heard
    }

    fn starts(heard: &[(u64, u8, bool)]) -> Vec<(u64, u8)> {
        let starts = heard.iter().filter(|(_, _, start)| *start);
        starts.map(|(time, pitch, _)| (*time, *pitch)).collect()
    }

    #[test]
    fn live_keys_give_the_same_notes_as_the_timeline() {
        for swing in [0.0, 0.33] {
            let chosen = ArpSettings {
                swing,
                rate: ArpRate::Sixteenth,
                ..settings(ArpOrder::UpDown, 2)
            };
            let mut arp = Arp::new(RATE as f32);
            arp.configure(chosen);
            for pitch in [60, 64, 67] {
                arp.press(pitch, 0.8);
            }
            let heard = starts(&run(&mut arp, true, 0, 1_500));
            let map = TempoMap::constant(120.0);
            let end = 1_500.0 * BLOCK as f64 / RATE * 2.0;
            let written = arpeggiate(&chord(0.0, end, &[60, 64, 67]), &chosen, &map);
            assert_eq!(heard.len(), written.len());
            for ((time, pitch), note) in heard.iter().zip(&written) {
                let place = note.start / 2.0 * RATE;
                assert_eq!(*pitch, note.pitch);
                assert!(
                    (0.0..BLOCK as f64).contains(&(place - *time as f64)),
                    "{place} {time}"
                );
            }
        }
    }

    #[test]
    fn a_stopped_transport_starts_at_once_and_keeps_time() {
        let mut arp = Arp::new(RATE as f32);
        arp.configure(settings(ArpOrder::Up, 1));
        assert!(!arp.is_busy());
        // Arrêtée au milieu d'un pas : le premier départ n'attend pas.
        for pitch in [60, 64] {
            arp.press(pitch, 1.0);
        }
        let mut heard = Vec::new();
        for _ in 0..400 {
            arp.advance(&state(false, 5_000), BLOCK);
            heard.extend(arp.events().iter().map(|e| e.velocity.is_some()));
        }
        // 51 200 échantillons à 12 000 par pas : 5 départs, 5 fins.
        assert_eq!(heard.iter().filter(|start| **start).count(), 5);
        assert!(heard[0] && heard.len() >= 9);
        assert!(arp.release(60) && arp.release(64) && !arp.release(65));
        let rest = run(&mut arp, false, 0, 200);
        assert!(rest.iter().all(|(_, _, start)| !start));
        assert!(!arp.is_busy());
    }

    #[test]
    fn held_keys_go_on_until_the_next_ones() {
        let mut arp = Arp::new(RATE as f32);
        arp.configure(ArpSettings {
            hold: true,
            ..settings(ArpOrder::Up, 1)
        });
        arp.press(60, 1.0);
        run(&mut arp, true, 0, 1);
        arp.release(60);
        assert_eq!(starts(&run(&mut arp, true, 12_800, 300)).len(), 3);
        arp.press(72, 1.0);
        let next = starts(&run(&mut arp, true, 0, 300));
        assert!(next.len() == 4 && next.iter().all(|(_, pitch)| *pitch == 72));
        arp.release(72);
        arp.let_go();
        assert!(starts(&run(&mut arp, true, 0, 300)).is_empty());
        assert!(!arp.is_busy());
    }

    #[test]
    fn a_loop_plays_its_first_step_every_time() {
        let mut arp = Arp::new(RATE as f32);
        arp.configure(settings(ArpOrder::Up, 1));
        arp.press(60, 1.0);
        for _ in 0..5 {
            // Une croche tout juste : un seul pas par tour.
            assert_eq!(starts(&run(&mut arp, true, 0, 93)), [(0, 60)]);
        }
    }

    #[test]
    fn too_many_keys_and_wild_settings_are_harmless() {
        let mut arp = Arp::new(RATE as f32);
        arp.configure(ArpSettings {
            octaves: 200,
            gate: f32::NAN,
            swing: 9.0,
            length: 0,
            accents: [255; ARP_STEPS],
            rate: ArpRate::ThirtySecond,
            ..settings(ArpOrder::Chord, 1)
        });
        for pitch in 0..=MAX_PITCH {
            arp.press(pitch, 1.0);
        }
        let heard = run(&mut arp, true, 0, 2_000);
        let (started, ended): (Vec<_>, Vec<_>) = heard.into_iter().partition(|event| event.2);
        assert!(started.len() > 1_000 && ended.len() > 500);
        arp.configure(ArpSettings::default());
        run(&mut arp, true, 0, 200);
        assert!(!arp.is_busy());
    }
}

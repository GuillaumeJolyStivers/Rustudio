//! Gammes, accords et transformations de notes, sans rien d'affiché.

use daw_core::{lang::Text, tr};
use std::ops::Range;

use daw_core::synth::MAX_PITCH;
use serde::{Deserialize, Serialize};

use crate::project::{MIN_NOTE_SECONDS, Note};

/// Noms des douze notes, à partir de do.
pub const NOTE_NAMES: [Text; 12] = [
    Text("Do", "C"),
    Text("Do#", "C#"),
    Text("Ré", "D"),
    Text("Ré#", "D#"),
    Text("Mi", "E"),
    Text("Fa", "F"),
    Text("Fa#", "F#"),
    Text("Sol", "G"),
    Text("Sol#", "G#"),
    Text("La", "A"),
    Text("La#", "A#"),
    Text("Si", "B"),
];
/// Décalage extrême de l'humanisation, dans les deux sens.
pub const MAX_TIMING_MS: f64 = 30.0;
pub const MAX_VELOCITY_SPREAD: f32 = 0.3;
/// Des notes parties dans cet intervalle forment un accord, même humanisé.
const CHORD_SECONDS: f64 = 2.0 * MAX_TIMING_MS / 1_000.0 + 1.0e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Major,
    Minor,
    HarmonicMinor,
    MelodicMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
}

impl Mode {
    pub const ALL: [Self; 11] = [
        Self::Major,
        Self::Minor,
        Self::HarmonicMinor,
        Self::MelodicMinor,
        Self::Dorian,
        Self::Phrygian,
        Self::Lydian,
        Self::Mixolydian,
        Self::MajorPentatonic,
        Self::MinorPentatonic,
        Self::Blues,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Major => tr!("majeur", "major"),
            Self::Minor => tr!("mineur", "minor"),
            Self::HarmonicMinor => tr!("mineur harmonique", "harmonic minor"),
            Self::MelodicMinor => tr!("mineur mélodique", "melodic minor"),
            Self::Dorian => tr!("dorien", "dorian"),
            Self::Phrygian => tr!("phrygien", "phrygian"),
            Self::Lydian => tr!("lydien", "lydian"),
            Self::Mixolydian => tr!("mixolydien", "mixolydian"),
            Self::MajorPentatonic => tr!("penta majeur", "major pentatonic"),
            Self::MinorPentatonic => tr!("penta mineur", "minor pentatonic"),
            Self::Blues => "blues",
        }
    }

    /// Demi-tons au-dessus de la tonique.
    fn offsets(self) -> &'static [i32] {
        match self {
            Self::Major => &[0, 2, 4, 5, 7, 9, 11],
            Self::Minor => &[0, 2, 3, 5, 7, 8, 10],
            Self::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Self::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Self::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Self::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Self::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Self::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Self::MajorPentatonic => &[0, 2, 4, 7, 9],
            Self::MinorPentatonic => &[0, 3, 5, 7, 10],
            Self::Blues => &[0, 3, 5, 6, 7, 10],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scale {
    /// Tonique, de 0 (do) à 11 (si).
    pub root: u8,
    pub mode: Mode,
}

impl Scale {
    pub fn contains(self, pitch: u8) -> bool {
        let above = (i32::from(pitch) - i32::from(self.root)).rem_euclid(12);
        self.mode.offsets().contains(&above)
    }

    pub fn is_root(self, pitch: u8) -> bool {
        pitch % 12 == self.root % 12
    }

    /// Rang de la note de la gamme la plus proche au-dessous de `pitch`, ou de
    /// `pitch` lui-même.
    fn rank(self, pitch: u8) -> i32 {
        let offsets = self.mode.offsets();
        let above = i32::from(pitch) - i32::from(self.root);
        let within = above.rem_euclid(12);
        let passed = offsets.iter().filter(|offset| **offset <= within).count();
        above.div_euclid(12) * offsets.len() as i32 + passed as i32 - 1
    }

    /// Note de ce rang ; `None` hors de la plage MIDI.
    fn at(self, rank: i32) -> Option<u8> {
        let offsets = self.mode.offsets();
        let count = offsets.len() as i32;
        let offset = offsets[rank.rem_euclid(count) as usize];
        let pitch = rank.div_euclid(count) * 12 + offset + i32::from(self.root);
        u8::try_from(pitch).ok().filter(|pitch| *pitch <= MAX_PITCH)
    }

    /// Note de la gamme la plus proche ; à égale distance, celle du dessous.
    pub fn nearest(self, pitch: u8) -> u8 {
        let rank = self.rank(pitch);
        match (self.at(rank), self.at(rank + 1)) {
            (Some(below), Some(above)) if above - pitch < pitch - below => above,
            (Some(below), _) => below,
            (None, Some(above)) => above,
            (None, None) => pitch,
        }
    }

    /// Monte ou descend de `degrees` notes de la gamme. Une note étrangère rejoint
    /// d'abord sa voisine dans ce sens. `None` hors de la plage MIDI.
    pub fn step(self, pitch: u8, degrees: i32) -> Option<u8> {
        if degrees == 0 {
            return Some(pitch);
        }
        let between = i32::from(!self.contains(pitch) && degrees < 0);
        self.at(self.rank(pitch) + degrees + between)
    }

    /// Nombre de degrés de `from` à `to`, une note de la gamme : l'inverse de
    /// [`Self::step`].
    pub fn degrees(self, from: u8, to: u8) -> i32 {
        let between = i32::from(!self.contains(from) && to < from);
        self.rank(to) - self.rank(from) - between
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chord {
    /// Trois notes de la gamme, une sur deux.
    Triad,
    /// Quatre notes de la gamme, une sur deux.
    TriadSeventh,
    Major,
    Minor,
    Diminished,
    Augmented,
    Suspended2,
    Suspended4,
    Seventh,
    MajorSeventh,
    MinorSeventh,
    HalfDiminished,
}

impl Chord {
    pub const ALL: [Self; 12] = [
        Self::Triad,
        Self::TriadSeventh,
        Self::Major,
        Self::Minor,
        Self::Diminished,
        Self::Augmented,
        Self::Suspended2,
        Self::Suspended4,
        Self::Seventh,
        Self::MajorSeventh,
        Self::MinorSeventh,
        Self::HalfDiminished,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Triad => tr!("De la gamme", "From the scale"),
            Self::TriadSeventh => tr!("De la gamme, à 4 sons", "From the scale, 4 notes"),
            Self::Major => tr!("Majeur", "Major"),
            Self::Minor => tr!("Mineur", "Minor"),
            Self::Diminished => tr!("Diminué", "Diminished"),
            Self::Augmented => tr!("Augmenté", "Augmented"),
            Self::Suspended2 => "Sus 2",
            Self::Suspended4 => "Sus 4",
            Self::Seventh => "7",
            Self::MajorSeventh => tr!("7 majeur", "Major 7"),
            Self::MinorSeventh => tr!("Mineur 7", "Minor 7"),
            Self::HalfDiminished => tr!("Demi-diminué", "Half-diminished"),
        }
    }

    /// Vrai si l'accord dépend de la gamme choisie.
    pub fn follows_scale(self) -> bool {
        matches!(self, Self::Triad | Self::TriadSeventh)
    }

    /// Notes de l'accord bâti sur `root`, la fondamentale d'abord. Celles qui
    /// sortent de la plage MIDI manquent.
    pub fn pitches(self, root: u8, scale: Option<Scale>) -> Vec<u8> {
        let offsets: &[u8] = match self {
            Self::Triad | Self::TriadSeventh => {
                let Some(scale) = scale else {
                    return vec![root];
                };
                let root = scale.nearest(root);
                let count = if self == Self::Triad { 3 } else { 4 };
                let notes = (0..count).filter_map(|index| scale.step(root, index * 2));
                return notes.collect();
            }
            Self::Major => &[0, 4, 7],
            Self::Minor => &[0, 3, 7],
            Self::Diminished => &[0, 3, 6],
            Self::Augmented => &[0, 4, 8],
            Self::Suspended2 => &[0, 2, 7],
            Self::Suspended4 => &[0, 5, 7],
            Self::Seventh => &[0, 4, 7, 10],
            Self::MajorSeventh => &[0, 4, 7, 11],
            Self::MinorSeventh => &[0, 3, 7, 10],
            Self::HalfDiminished => &[0, 3, 6, 10],
        };
        let notes = offsets.iter().map(|offset| root.saturating_add(*offset));
        notes.filter(|pitch| *pitch <= MAX_PITCH).collect()
    }
}

/// Transposition d'un groupe de notes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shift {
    Semitones(i32),
    /// Notes d'une gamme.
    Degrees(i32, Scale),
}

impl Shift {
    /// `None` hors de la plage MIDI.
    pub fn apply(self, pitch: u8) -> Option<u8> {
        match self {
            Self::Semitones(shift) => u8::try_from(i32::from(pitch) + shift)
                .ok()
                .filter(|pitch| *pitch <= MAX_PITCH),
            Self::Degrees(degrees, scale) => scale.step(pitch, degrees),
        }
    }
}

/// Transpose les notes de ces rangs, toutes ou aucune : une note restée au bord
/// déformerait l'accord.
pub fn transpose(notes: &mut [Note], chosen: &[usize], shift: Shift) {
    let moved: Option<Vec<u8>> = chosen
        .iter()
        .map(|index| shift.apply(notes[*index].pitch))
        .collect();
    for (index, pitch) in chosen.iter().zip(moved.into_iter().flatten()) {
        notes[*index].pitch = pitch;
    }
}

/// Amène ces notes sur la gamme. Deux notes arrivées au même endroit n'en font plus
/// qu'une.
pub fn fit_scale(notes: &mut Vec<Note>, chosen: &[usize], scale: Scale) {
    let mut doubled = Vec::new();
    for index in chosen {
        let pitch = scale.nearest(notes[*index].pitch);
        if pitch == notes[*index].pitch {
            continue;
        }
        notes[*index].pitch = pitch;
        let start = notes[*index].start;
        let twin = |(other, note): (usize, &Note)| {
            other != *index
                && !doubled.contains(&other)
                && note.pitch == pitch
                && (note.start - start).abs() < 1.0e-6
        };
        if notes.iter().enumerate().any(twin) {
            doubled.push(*index);
        }
    }
    let mut index = 0;
    notes.retain(|_| {
        index += 1;
        !doubled.contains(&(index - 1))
    });
}

/// Renverse chaque accord : sa note la plus basse monte d'une octave, ou la plus
/// haute en descend. Une note seule ne bouge pas.
pub fn invert(notes: &mut [Note], chosen: &[usize], up: bool) {
    let mut order = chosen.to_vec();
    order.sort_by(|a, b| notes[*a].start.total_cmp(&notes[*b].start));
    let mut rest = &order[..];
    while let Some(first) = rest.first() {
        let limit = notes[*first].start + CHORD_SECONDS;
        let count = rest.partition_point(|index| notes[*index].start <= limit);
        let (chord, after) = rest.split_at(count);
        rest = after;
        let pitch = |index: &&usize| notes[**index].pitch;
        let (moved, shift) = if up {
            (chord.iter().min_by_key(pitch), 12)
        } else {
            (chord.iter().max_by_key(pitch), -12)
        };
        if let Some(moved) = moved.filter(|_| chord.len() > 1)
            && let Some(pitch) = Shift::Semitones(shift).apply(notes[*moved].pitch)
        {
            notes[*moved].pitch = pitch;
        }
    }
}

/// Écarts donnés par l'humanisation, dans les deux sens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Human {
    pub timing_ms: f64,
    /// De 0 à 1.
    pub velocity: f32,
}

/// Décale un peu ces notes et varie leur force. `heard` : partie audible du contenu,
/// dont aucune attaque ne sort.
pub fn humanize(
    notes: &mut [Note],
    chosen: &[usize],
    human: Human,
    heard: Range<f64>,
    random: &mut Random,
) {
    let before = notes.to_vec();
    for index in chosen {
        let note = &mut notes[*index];
        let start = note.start + random.spread() * human.timing_ms / 1_000.0;
        note.start = if heard.contains(&note.start) {
            start.clamp(heard.start, (heard.end - MIN_NOTE_SECONDS).max(heard.start))
        } else {
            start.max(0.0)
        };
        let velocity = note.velocity + random.spread() as f32 * human.velocity;
        note.velocity = velocity.clamp(0.01, 1.0);
    }
    // Deux coups de la même touche ne se chevauchent pas s'ils se suivaient : le
    // second couperait le premier, ou l'inverse, selon l'instrument.
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|a, b| {
        let key = |index: &usize| (before[*index].pitch, before[*index].start);
        let (a, b) = (key(a), key(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    for pair in order.windows(2) {
        let (first, second) = (pair[0], pair[1]);
        let followed = before[first].pitch == before[second].pitch
            && before[first].end() <= before[second].start + 1.0e-6;
        if followed && notes[first].end() > notes[second].start {
            let length = notes[second].start - notes[first].start;
            notes[first].length = length.max(MIN_NOTE_SECONDS);
        }
    }
}

/// Suite de nombres au hasard, la même à chaque lancement (SplitMix64).
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// Entre -1 et 1, plus souvent près de zéro.
    fn spread(&mut self) -> f64 {
        self.unit() - self.unit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C_MAJOR: Scale = Scale {
        root: 0,
        mode: Mode::Major,
    };

    fn note(start: f64, pitch: u8) -> Note {
        Note {
            start,
            length: 0.5,
            pitch,
            velocity: 0.5,
        }
    }

    fn pitches(notes: &[Note]) -> Vec<u8> {
        notes.iter().map(|note| note.pitch).collect()
    }

    #[test]
    fn every_scale_steps_through_its_own_notes() {
        for mode in Mode::ALL {
            for root in 0..12 {
                let scale = Scale { root, mode };
                assert!(mode.offsets().is_sorted() && mode.offsets()[0] == 0);
                for pitch in 0..=MAX_PITCH {
                    let near = scale.nearest(pitch);
                    assert!(scale.contains(near), "{scale:?} {pitch}");
                    assert_eq!(scale.contains(pitch), near == pitch);
                    let above = (pitch + 1..=MAX_PITCH).find(|next| scale.contains(*next));
                    assert_eq!(scale.step(pitch, 1), above, "{scale:?} {pitch}");
                    let below = (0..pitch).rev().find(|next| scale.contains(*next));
                    assert_eq!(scale.step(pitch, -1), below, "{scale:?} {pitch}");
                    for degrees in -9..=9 {
                        if let Some(target) = scale.step(pitch, degrees)
                            && degrees != 0
                        {
                            assert_eq!(scale.degrees(pitch, target), degrees);
                        }
                    }
                }
            }
        }
        // Mi bémol est entre ré et mi : celui du dessous.
        assert_eq!(C_MAJOR.nearest(63), 62);
    }

    #[test]
    fn chords_of_the_scale_change_their_colour() {
        let triad = |root| Chord::Triad.pitches(root, Some(C_MAJOR));
        assert_eq!(triad(60), [60, 64, 67], "do majeur");
        assert_eq!(triad(62), [62, 65, 69], "ré mineur");
        assert_eq!(triad(71), [71, 74, 77], "si diminué");
        let seventh = Chord::TriadSeventh.pitches(67, Some(C_MAJOR));
        assert_eq!(seventh, Chord::Seventh.pitches(67, None));
        assert_eq!(Chord::Triad.pitches(60, None), [60]);
        assert_eq!(Chord::Major.pitches(125, None), [125], "bord du clavier");
    }

    #[test]
    fn transposing_moves_all_the_notes_or_none() {
        let mut notes = vec![note(0.0, 60), note(0.0, 64), note(0.0, 67), note(1.0, 126)];
        transpose(&mut notes, &[0, 1, 2], Shift::Degrees(1, C_MAJOR));
        assert_eq!(pitches(&notes), [62, 65, 69, 126]);
        transpose(&mut notes, &[0, 3], Shift::Semitones(2));
        assert_eq!(pitches(&notes), [62, 65, 69, 126]);
        transpose(&mut notes, &[0, 3], Shift::Semitones(-12));
        assert_eq!(pitches(&notes), [50, 65, 69, 114]);
    }

    #[test]
    fn fitting_a_scale_leaves_no_doubled_note() {
        // Do dièse rejoint do, déjà là ; fa dièse n'a pas de jumeau.
        let mut notes = vec![note(0.0, 60), note(0.0, 61), note(0.5, 61), note(1.0, 66)];
        fit_scale(&mut notes, &[0, 1, 2, 3], C_MAJOR);
        assert_eq!(pitches(&notes), [60, 60, 65]);
        assert_eq!(notes[1].start, 0.5);
        // Deux notes déjà jumelles ne sont pas l'affaire de la gamme.
        let mut notes = vec![note(0.0, 60), note(0.0, 60)];
        fit_scale(&mut notes, &[0, 1], C_MAJOR);
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn each_chord_is_inverted_on_its_own() {
        let mut notes = vec![
            note(1.0, 65),
            note(0.0, 60),
            note(0.02, 64),
            note(0.0, 67),
            note(1.0, 69),
            note(2.0, 50),
        ];
        let all: Vec<usize> = (0..notes.len()).collect();
        invert(&mut notes, &all, true);
        assert_eq!(pitches(&notes), [77, 72, 64, 67, 69, 50]);
        invert(&mut notes, &all, false);
        assert_eq!(pitches(&notes), [65, 60, 64, 67, 69, 50]);
    }

    #[test]
    fn humanizing_stays_small_audible_and_without_overlap() {
        // Une même touche répétée sans silence, du début à la fin du clip.
        let original: Vec<Note> = (0..200).map(|i| note(f64::from(i) * 0.5, 60)).collect();
        let mut notes = original.clone();
        let all: Vec<usize> = (0..200).collect();
        let human = Human {
            timing_ms: 20.0,
            velocity: 0.1,
        };
        let mut random = Random::new(1);
        humanize(&mut notes, &all, human, 0.0..100.0, &mut random);
        let mut sum = 0.0;
        for (note, old) in notes.iter().zip(&original) {
            assert!((note.start - old.start).abs() <= 0.02 && note.start >= 0.0);
            assert!((note.velocity - old.velocity).abs() <= 0.1);
            sum += note.start - old.start;
        }
        assert!(notes != original && (sum / 200.0).abs() < 0.003, "{sum}");
        assert!(notes.is_sorted_by(|a, b| a.end() <= b.start + 1.0e-9));

        // Sans réglage, rien ne bouge ; une note non choisie non plus.
        let still = Human {
            timing_ms: 0.0,
            velocity: 0.0,
        };
        let mut same = original.clone();
        humanize(&mut same, &all, still, 0.0..100.0, &mut random);
        assert_eq!(same, original);
        humanize(&mut same, &[1], human, 0.0..100.0, &mut random);
        assert_eq!(same[2..], original[2..]);
    }
}

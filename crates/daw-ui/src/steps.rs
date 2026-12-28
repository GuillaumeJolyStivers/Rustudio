//! Saisie pas à pas : un accord tenu devient des notes au curseur quand toutes ses
//! touches sont relâchées, et le curseur avance.

use eframe::egui::Key;

use crate::harmony::Shift;

/// Touches du clavier de l'ordinateur, par leur place : deux rangées de lettres
/// disposées comme un piano, quelle que soit la langue du clavier.
const PIANO_KEYS: [Key; 16] = [
    Key::A,
    Key::W,
    Key::S,
    Key::E,
    Key::D,
    Key::F,
    Key::T,
    Key::G,
    Key::Y,
    Key::H,
    Key::U,
    Key::J,
    Key::K,
    Key::O,
    Key::L,
    Key::P,
];
/// Do le plus grave que le clavier de l'ordinateur atteint, et le plus aigu.
const OCTAVES: std::ops::RangeInclusive<u8> = 0..=108;

/// Demi-tons au-dessus du do de gauche.
pub fn piano_key(key: Key) -> Option<u8> {
    let index = PIANO_KEYS.iter().position(|known| *known == key)?;
    Some(index as u8)
}

/// D'où vient une note tenue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Clavier MIDI, que le moteur fait déjà entendre.
    Midi(u8),
    Computer(Key),
    Mouse,
}

struct Held {
    source: Source,
    pitches: Vec<u8>,
}

/// Notes posées par un pas.
pub struct Entry {
    pub clip: u64,
    /// En noires depuis le début du projet.
    pub start: f64,
    pub end: f64,
    pub pitches: Vec<u8>,
}

pub struct Steps {
    /// Où ira le prochain accord, en noires depuis le début du projet.
    pub cursor: f64,
    /// Do de gauche du clavier de l'ordinateur.
    pub octave: u8,
    held: Vec<Held>,
    /// Piste qui fait entendre les touches tenues.
    pub track: usize,
    /// Hauteurs et vélocités jouées depuis le dernier pas.
    pub chord: Vec<(u8, f32)>,
    /// Durée de l'accord tenu, en pas.
    pub count: u32,
    pub entries: Vec<Entry>,
}

impl Steps {
    pub fn new(cursor: f64) -> Self {
        Self {
            cursor,
            octave: 60,
            held: Vec::new(),
            track: 0,
            chord: Vec::new(),
            count: 1,
            entries: Vec::new(),
        }
    }

    pub fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    fn sounds(&self, pitch: u8) -> bool {
        self.held.iter().any(|held| held.pitches.contains(&pitch))
    }

    /// Enfonce une touche. Renvoie les hauteurs à faire entendre.
    pub fn press(&mut self, source: Source, pitches: Vec<u8>, velocity: f32) -> Vec<u8> {
        if self.held.iter().any(|held| held.source == source) {
            return Vec::new();
        }
        let new = pitches.iter().copied();
        let new = new.filter(|pitch| source != Source::Midi(*pitch) && !self.sounds(*pitch));
        let new = new.collect();
        for pitch in &pitches {
            if !self.chord.iter().any(|(known, _)| known == pitch) {
                self.chord.push((*pitch, velocity));
            }
        }
        self.held.push(Held { source, pitches });
        new
    }

    /// Relâche les touches de ces sources. Renvoie les hauteurs à faire taire.
    pub fn release(&mut self, released: impl Fn(Source) -> bool) -> Vec<u8> {
        let mut silenced = Vec::new();
        self.held.retain_mut(|held| {
            let released = released(held.source);
            if released {
                let pitches = held.pitches.drain(..);
                silenced.extend(pitches.filter(|pitch| held.source != Source::Midi(*pitch)));
            }
            !released
        });
        silenced.retain(|pitch| !self.sounds(*pitch));
        silenced
    }

    /// Accord terminé et sa durée en pas, une fois toutes les touches relâchées.
    pub fn finish(&mut self) -> Option<(Vec<(u8, f32)>, u32)> {
        if self.is_held() || self.chord.is_empty() {
            return None;
        }
        let count = std::mem::replace(&mut self.count, 1);
        Some((std::mem::take(&mut self.chord), count))
    }

    /// Change d'octave le clavier de l'ordinateur.
    pub fn move_octave(&mut self, up: bool) {
        let shift = Shift::Semitones(if up { 12 } else { -12 });
        if let Some(octave) = shift.apply(self.octave).filter(|c| OCTAVES.contains(c)) {
            self.octave = octave;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_ends_with_its_last_key() {
        let mut steps = Steps::new(0.0);
        assert_eq!(steps.press(Source::Mouse, vec![60, 64], 0.5), [60, 64]);
        // Déjà entendue ; et le moteur joue lui-même le clavier MIDI.
        assert_eq!(steps.press(Source::Midi(64), vec![64, 67], 0.9), [67]);
        assert!(steps.finish().is_none());
        assert_eq!(steps.release(|source| source == Source::Mouse), [60]);
        assert!(steps.finish().is_none(), "il reste une touche");
        steps.count = 3;
        assert_eq!(
            steps.release(|source| matches!(source, Source::Midi(_))),
            [67]
        );
        let (chord, count) = steps.finish().unwrap();
        assert_eq!(chord, [(60, 0.5), (64, 0.5), (67, 0.9)]);
        assert_eq!((count, steps.count), (3, 1));
        assert!(steps.finish().is_none());
    }

    #[test]
    fn the_letters_follow_a_piano() {
        let played = [Key::A, Key::S, Key::D, Key::F, Key::K].map(piano_key);
        assert_eq!(played, [Some(0), Some(2), Some(4), Some(5), Some(12)]);
        assert_eq!(piano_key(Key::Q), None);
        let mut steps = Steps::new(0.0);
        for _ in 0..20 {
            steps.move_octave(true);
        }
        // La plus haute lettre reste dans la plage MIDI.
        assert!(steps.octave + PIANO_KEYS.len() as u8 <= 128);
    }
}

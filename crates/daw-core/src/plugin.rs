//! Frontière avec les plugins externes. Le moteur ne connaît que ce trait ;
//! l'hôte qui charge les plugins vit dans une autre crate.

use std::fmt;

use crate::automation::ParamEvent;
use crate::control::ControlEvent;
use crate::engine::INTERNAL_BLOCK;
use crate::synth::{MAX_PITCH, Note};
use crate::tempo::Signature;

/// Nombre de plugins d'effet par tranche.
pub const MAX_PLUGINS: usize = 4;
/// Plus grand bloc confié à un plugin.
pub const MAX_BLOCK: usize = INTERNAL_BLOCK;
/// Retard total compensé par tranche, en échantillons.
pub const MAX_PLUGIN_LATENCY: usize = 16_384;

/// Sous ce niveau (-120 dB), la sortie d'un plugin est tenue pour du silence.
const QUIET: f32 = 1.0e-6;
/// Notes tenues à la fois par un instrument.
const HELD_NOTES: usize = 64;
/// Départs acceptés par bloc.
const STARTS_PER_BLOCK: usize = 64;
/// Fins des notes tenues, départs, puis fins de notes parties dans ce bloc.
const MAX_EVENTS: usize = 2 * HELD_NOTES + STARTS_PER_BLOCK;

/// État de la lecture au début d'un bloc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayState {
    pub playing: bool,
    /// La lecture s'est arrêtée d'elle-même, à la fin du contenu.
    pub ended: bool,
    /// En échantillons.
    pub position: u64,
    /// Constants pendant tout le bloc.
    pub tempo: f32,
    pub signature: Signature,
    /// Position en noires.
    pub quarters: f64,
    /// Début de la mesure en cours, en noires, et son numéro à partir de 0.
    pub bar_start: f64,
    pub bar: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEvent {
    /// Échantillons depuis le début du bloc.
    pub time: u32,
    /// Commun au départ et à la fin d'une même note.
    pub id: i32,
    pub pitch: u8,
    /// Vélocité de 0 à 1 ; `None` à la fin de la note.
    pub velocity: Option<f32>,
}

/// Ce qu'un plugin reçoit pour un bloc. Chaque liste est triée par temps ; à temps
/// égal, un contrôleur s'applique avant une note.
#[derive(Debug, Clone, Copy, Default)]
pub struct Events<'a> {
    pub notes: &'a [NoteEvent],
    pub controls: &'a [ControlEvent],
    /// Réglages conduits par une courbe, tous au début du bloc.
    pub params: &'a [ParamEvent],
}

/// Plugin prêt à jouer. Il change de thread avec le moteur ; le détruire, toujours
/// hors du thread audio, le rend à l'hôte.
pub trait Plugin: Send {
    /// Retard de la sortie sur l'entrée. Ne change pas tant que l'objet vit.
    fn latency(&self) -> usize;

    /// Traite sur place au plus [`MAX_BLOCK`] échantillons. Temps réel. La sortie ne
    /// contient que des nombres finis.
    fn process(&mut self, state: &PlayState, events: Events, left: &mut [f32], right: &mut [f32]);

    /// Nombre de sorties d'un instrument en plus de la principale. Ne change pas.
    fn extra_outputs(&self) -> usize {
        0
    }

    /// Sortie supplémentaire `index`, telle que [`Self::process`] vient de la remplir :
    /// [`MAX_BLOCK`] échantillons par côté, dont seul le début compte, tous finis.
    fn extra_output(&self, _index: usize) -> [&[f32]; 2] {
        [&[0.0; MAX_BLOCK]; 2]
    }
}

impl fmt::Debug for dyn Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plugin")
    }
}

pub(crate) fn is_audible(left: &[f32], right: &[f32]) -> bool {
    left.iter().chain(right).any(|sample| sample.abs() > QUIET)
}

#[derive(Clone, Copy)]
struct Held {
    pitch: u8,
    id: i32,
    /// Échantillons avant la fin.
    remaining: u64,
    /// Jouée par l'utilisateur, hors de la timeline.
    live: bool,
}

/// Traduit les notes d'une piste en départs et fins, bloc par bloc.
pub(crate) struct Sequencer {
    held: [Option<Held>; HELD_NOTES],
    events: [NoteEvent; MAX_EVENTS],
    count: usize,
    next_id: i32,
    /// Position attendue si la lecture continue sans saut.
    expected: Option<u64>,
}

impl Sequencer {
    pub fn new() -> Self {
        let blank = NoteEvent {
            time: 0,
            id: 0,
            pitch: 0,
            velocity: None,
        };
        Self {
            held: [None; HELD_NOTES],
            events: [blank; MAX_EVENTS],
            count: 0,
            next_id: 0,
            expected: None,
        }
    }

    /// Oublie tout : l'instrument vient de changer.
    pub fn reset(&mut self) {
        self.held = [None; HELD_NOTES];
        self.count = 0;
        self.expected = None;
    }

    /// Note tenue jusqu'à `stop`, au prochain bloc.
    pub fn play(&mut self, pitch: u8, velocity: f32) {
        self.stop(pitch);
        self.start(0, pitch, velocity, u64::MAX, true);
    }

    pub fn stop(&mut self, pitch: u8) {
        self.release(|held| held.live && held.pitch == pitch);
    }

    fn push(&mut self, event: NoteEvent) {
        if let Some(slot) = self.events.get_mut(self.count) {
            *slot = event;
            self.count += 1;
        }
    }

    /// Termine tout de suite les notes choisies.
    fn release(&mut self, chosen: impl Fn(&Held) -> bool) {
        for index in 0..HELD_NOTES {
            if let Some(held) = self.held[index].filter(&chosen) {
                // Sans place, la note reste tenue et finira au bloc suivant.
                if self.count < MAX_EVENTS - HELD_NOTES {
                    self.held[index] = None;
                    self.push(NoteEvent {
                        time: 0,
                        id: held.id,
                        pitch: held.pitch,
                        velocity: None,
                    });
                } else {
                    self.held[index] = Some(Held {
                        remaining: 1,
                        ..held
                    });
                }
            }
        }
    }

    fn start(&mut self, time: u32, pitch: u8, velocity: f32, length: u64, live: bool) {
        // Garde de quoi terminer toutes les notes tenues.
        if self.count >= MAX_EVENTS - HELD_NOTES {
            return;
        }
        let Some(free) = self.held.iter_mut().find(|held| held.is_none()) else {
            return;
        };
        let (id, pitch) = (self.next_id, pitch.min(MAX_PITCH));
        self.next_id = self.next_id.checked_add(1).unwrap_or(0);
        *free = Some(Held {
            pitch,
            id,
            // Compté depuis le début du bloc.
            remaining: length.saturating_add(u64::from(time)),
            live,
        });
        self.push(NoteEvent {
            time,
            id,
            pitch,
            velocity: Some(velocity.clamp(0.01, 1.0)),
        });
    }

    /// Événements du bloc, triés. `timeline` : notes (triées par départ) et position
    /// de la lecture ; `None` si elle est muette. Temps réel.
    pub fn advance(&mut self, timeline: Option<(&[Note], u64)>, frames: usize) -> &[NoteEvent] {
        if let Some((notes, position)) = timeline {
            let first = notes.partition_point(|note| note.start < position);
            if self.expected != Some(position) {
                // Départ, saut ou retour de boucle : ce qui sonnait s'arrête, et
                // les notes déjà commencées à cet endroit reprennent.
                self.release(|held| !held.live);
                for note in notes[..first].iter().filter(|note| note.end() > position) {
                    self.start(0, note.pitch, note.velocity, note.end() - position, false);
                }
            }
            let end = position + frames as u64;
            for note in notes[first..].iter().take_while(|note| note.start < end) {
                let time = (note.start - position) as u32;
                self.start(time, note.pitch, note.velocity, note.length, false);
            }
            self.expected = Some(end);
        } else {
            self.expected = None;
            self.release(|held| !held.live);
        }

        for index in 0..HELD_NOTES {
            let Some(held) = &mut self.held[index] else {
                continue;
            };
            if held.remaining >= frames as u64 {
                held.remaining -= frames as u64;
                continue;
            }
            let ended = NoteEvent {
                time: held.remaining as u32,
                id: held.id,
                pitch: held.pitch,
                velocity: None,
            };
            self.held[index] = None;
            self.push(ended);
        }
        let events = &mut self.events[..std::mem::take(&mut self.count)];
        // À temps égal, une fin passe avant un départ : une même touche rejouée
        // aussitôt n'est pas coupée. Tri sur place, sans allocation.
        events.sort_unstable_by_key(|event| (event.time, event.velocity.is_some(), event.id));
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(start: u64, length: u64, pitch: u8) -> Note {
        Note {
            start,
            length,
            pitch,
            velocity: 0.5,
        }
    }

    /// (instant absolu, hauteur, départ)
    fn run(sequencer: &mut Sequencer, notes: &[Note], from: u64) -> Vec<(u64, u8, bool)> {
        let events = sequencer.advance(Some((notes, from)), MAX_BLOCK).iter();
        events
            .map(|event| {
                let time = from + u64::from(event.time);
                (time, event.pitch, event.velocity.is_some())
            })
            .collect()
    }

    #[test]
    fn notes_start_and_end_on_their_sample() {
        let notes = [note(10, 5, 60), note(15, 113, 60), note(100, 200, 64)];
        let mut sequencer = Sequencer::new();
        assert_eq!(
            run(&mut sequencer, &notes, 0),
            [
                (10, 60, true),
                (15, 60, false),
                (15, 60, true),
                (100, 64, true)
            ]
        );
        assert_eq!(run(&mut sequencer, &notes, 128), [(128, 60, false)]);
        assert_eq!(run(&mut sequencer, &notes, 256), [(300, 64, false)]);
    }

    #[test]
    fn jumps_release_and_resume_and_stopping_spares_live_notes() {
        let notes = [note(0, 10_000, 60)];
        let mut sequencer = Sequencer::new();
        run(&mut sequencer, &notes, 0);
        sequencer.play(72, 1.0);
        assert_eq!(
            run(&mut sequencer, &notes, 5_000),
            [(5_000, 60, false), (5_000, 72, true), (5_000, 60, true)]
        );
        let ended: Vec<_> = sequencer.advance(None, MAX_BLOCK).to_vec();
        assert_eq!((ended.len(), ended[0].pitch), (1, 60));
        sequencer.stop(72);
        assert_eq!(sequencer.advance(None, MAX_BLOCK).len(), 1);
        assert!(sequencer.held.iter().all(Option::is_none));
    }

    #[test]
    fn a_flood_of_notes_never_leaves_one_stuck() {
        let notes: Vec<_> = (0..2_000)
            .map(|index| note(index / 4, 1 + index % 300, (index % 128) as u8))
            .collect();
        let mut sequencer = Sequencer::new();
        let mut held = std::collections::HashSet::new();
        for block in 0..40 {
            // Un saut de temps en temps.
            let position = block * 128 % 700;
            for event in sequencer.advance(Some((&notes, position)), MAX_BLOCK) {
                if event.velocity.is_some() {
                    assert!(held.insert(event.id));
                } else {
                    assert!(held.remove(&event.id));
                }
            }
        }
        for _ in 0..3 {
            for event in sequencer.advance(None, MAX_BLOCK) {
                assert!(held.remove(&event.id));
            }
        }
        assert!(held.is_empty());
    }
}

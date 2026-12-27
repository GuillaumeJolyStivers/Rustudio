//! Notes jouées en direct, du thread du clavier MIDI au thread audio sans passer
//! par l'interface.

use rtrb::{Consumer, Producer, RingBuffer};

use crate::synth::MAX_PITCH;

const PITCHES: usize = MAX_PITCH as usize + 1;
const CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveNote {
    pub pitch: u8,
    /// `None` : fin de la note.
    pub velocity: Option<f32>,
}

/// Bout à donner au clavier. Ses méthodes ne bloquent pas.
pub struct LiveInput {
    notes: Producer<LiveNote>,
}

impl LiveInput {
    pub fn play(&mut self, pitch: u8, velocity: f32) {
        // Garde de quoi relâcher toutes les touches : une note perdue vaut mieux
        // qu'une note qui ne s'arrête plus.
        if self.notes.slots() > PITCHES {
            self.push(pitch, Some(velocity));
        }
    }

    pub fn stop(&mut self, pitch: u8) {
        self.push(pitch, None);
    }

    fn push(&mut self, pitch: u8, velocity: Option<f32>) {
        // File pleine : le flux audio est mort, donc muet.
        let _ = self.notes.push(LiveNote {
            pitch: pitch.min(MAX_PITCH),
            velocity,
        });
    }
}

/// Bout du thread audio.
pub(crate) struct LiveOutput {
    notes: Consumer<LiveNote>,
    /// Piste qui joue ces notes.
    pub track: Option<usize>,
    pub held: [bool; PITCHES],
}

impl LiveOutput {
    /// Prochaine note arrivée, laissée dans la file. Temps réel.
    pub fn peek(&self) -> Option<LiveNote> {
        self.notes.peek().ok().copied()
    }

    /// Retire la prochaine note. Temps réel.
    pub fn pop(&mut self) -> Option<LiveNote> {
        self.notes.pop().ok()
    }

    /// Nombre de notes déjà arrivées, pour borner le travail d'un bloc.
    pub fn waiting(&self) -> usize {
        self.notes.slots()
    }
}

pub(crate) fn live() -> (LiveInput, LiveOutput) {
    let (producer, consumer) = RingBuffer::new(CAPACITY);
    let output = LiveOutput {
        notes: consumer,
        track: None,
        held: [false; PITCHES],
    };
    (LiveInput { notes: producer }, output)
}

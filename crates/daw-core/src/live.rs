//! Notes jouées en direct, du thread du clavier MIDI au thread audio sans passer
//! par l'interface.

use rtrb::{Consumer, Producer, RingBuffer};

use crate::control::{ControlValues, Controller, controls_at_rest};
use crate::synth::MAX_PITCH;

const PITCHES: usize = MAX_PITCH as usize + 1;
const CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) enum LiveEvent {
    Note {
        pitch: u8,
        /// `None` : fin de la note.
        velocity: Option<f32>,
    },
    Control {
        controller: Controller,
        value: f32,
    },
}

/// Bout à donner au clavier. Ses méthodes ne bloquent pas.
pub struct LiveInput {
    events: Producer<LiveEvent>,
}

impl LiveInput {
    pub fn play(&mut self, pitch: u8, velocity: f32) {
        // Garde de quoi relâcher toutes les touches : une note perdue vaut mieux
        // qu'une note qui ne s'arrête plus.
        if self.events.slots() > PITCHES {
            self.push(pitch, Some(velocity));
        }
    }

    /// Molette ou contrôleur bougé.
    pub fn control(&mut self, controller: Controller, value: f32) {
        if self.events.slots() > PITCHES {
            let _ = self.events.push(LiveEvent::Control { controller, value });
        }
    }

    pub fn stop(&mut self, pitch: u8) {
        self.push(pitch, None);
    }

    fn push(&mut self, pitch: u8, velocity: Option<f32>) {
        // File pleine : le flux audio est mort, donc muet.
        let _ = self.events.push(LiveEvent::Note {
            pitch: pitch.min(MAX_PITCH),
            velocity,
        });
    }
}

/// Bout du thread audio.
pub(crate) struct LiveOutput {
    events: Consumer<LiveEvent>,
    /// Piste qui joue ces notes.
    pub track: Option<usize>,
    pub held: [bool; PITCHES],
    pub controls: ControlValues,
}

impl LiveOutput {
    /// Prochain événement arrivé, laissé dans la file. Temps réel.
    pub fn peek(&self) -> Option<LiveEvent> {
        self.events.peek().ok().copied()
    }

    /// Retire le prochain événement. Temps réel.
    pub fn pop(&mut self) -> Option<LiveEvent> {
        self.events.pop().ok()
    }

    /// Nombre d'événements déjà arrivés, pour borner le travail d'un bloc.
    pub fn waiting(&self) -> usize {
        self.events.slots()
    }
}

pub(crate) fn live() -> (LiveInput, LiveOutput) {
    let (producer, consumer) = RingBuffer::new(CAPACITY);
    let output = LiveOutput {
        events: consumer,
        track: None,
        held: [false; PITCHES],
        controls: controls_at_rest(),
    };
    (LiveInput { events: producer }, output)
}

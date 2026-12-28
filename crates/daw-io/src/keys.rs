//! État d'un clavier MIDI : traduit ses messages en notes et en contrôleurs.

use daw_core::{ControlValues, Controller, controls_at_rest};

const NOTE_OFF: u8 = 0x80;
const NOTE_ON: u8 = 0x90;
const CONTROL: u8 = 0xb0;
const BEND: u8 = 0xe0;
const PRESSURE: u8 = 0xd0;
const SUSTAIN: u8 = 64;
const SOUND_OFF: u8 = 120;
const CONTROLS_OFF: u8 = 121;
/// 123 à 127 : toutes les notes doivent s'arrêter.
const NOTES_OFF: u8 = 123;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum KeyEvent {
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

impl KeyEvent {
    fn end(pitch: u8) -> Self {
        Self::Note {
            pitch,
            velocity: None,
        }
    }
}

/// Une note commencée finit toujours avant d'être rejouée. La pédale de maintien
/// prolonge les notes : aucun instrument n'a besoin de la connaître.
pub(crate) struct Keys {
    down: [bool; 128],
    sounding: [bool; 128],
    pedal: bool,
    controls: ControlValues,
}

impl Keys {
    pub fn new() -> Self {
        Self {
            down: [false; 128],
            sounding: [false; 128],
            pedal: false,
            controls: controls_at_rest(),
        }
    }

    /// Traduit un message. Le canal est ignoré, comme tout message sans effet sur les
    /// notes ou les contrôleurs.
    pub fn receive(&mut self, message: &[u8], mut emit: impl FnMut(KeyEvent)) {
        let (status, first, second) = match *message {
            [status, first, second] => (status, first, second),
            [status, first] => (status, first, 0),
            _ => return,
        };
        let (first, second) = (first & 0x7f, second & 0x7f);
        let key = usize::from(first);
        match status & 0xf0 {
            NOTE_ON if second > 0 => {
                if self.sounding[key] {
                    emit(KeyEvent::end(first));
                }
                self.down[key] = true;
                self.sounding[key] = true;
                emit(KeyEvent::Note {
                    pitch: first,
                    velocity: Some(f32::from(second) / 127.0),
                });
            }
            NOTE_ON | NOTE_OFF => {
                self.down[key] = false;
                if self.sounding[key] && !self.pedal {
                    self.sounding[key] = false;
                    emit(KeyEvent::end(first));
                }
            }
            CONTROL if first == SUSTAIN => {
                self.pedal = second >= 64;
                if !self.pedal {
                    self.release(emit);
                }
            }
            CONTROL if first == CONTROLS_OFF => self.rest(emit),
            CONTROL if first == SOUND_OFF || first >= NOTES_OFF => self.stop(emit),
            CONTROL => {
                if let Some(controller) = Controller::change(first) {
                    self.control(controller, f32::from(second) / 127.0, emit);
                }
            }
            PRESSURE => {
                self.control(Controller::PRESSURE, f32::from(first) / 127.0, emit);
            }
            BEND => {
                let bend = f32::from(u16::from(second) << 7 | u16::from(first));
                self.control(Controller::PITCH_BEND, (bend - 8_192.0) / 8_192.0, emit);
            }
            _ => {}
        }
    }

    fn control(&mut self, controller: Controller, value: f32, mut emit: impl FnMut(KeyEvent)) {
        let current = &mut self.controls[controller.index()];
        if *current != value {
            *current = value;
            emit(KeyEvent::Control { controller, value });
        }
    }

    /// Termine tout et remet les molettes au repos.
    pub fn reset(&mut self, mut emit: impl FnMut(KeyEvent)) {
        self.stop(&mut emit);
        self.rest(emit);
    }

    /// Remet au repos les molettes et l'expression, comme le demande la norme : le
    /// volume et le panoramique restent.
    fn rest(&mut self, mut emit: impl FnMut(KeyEvent)) {
        for controller in [
            Controller::PITCH_BEND,
            Controller::MODULATION,
            Controller::EXPRESSION,
            Controller::PRESSURE,
        ] {
            self.control(controller, controller.rest(), &mut emit);
        }
    }

    /// Termine toutes les notes, touches enfoncées comprises.
    fn stop(&mut self, emit: impl FnMut(KeyEvent)) {
        self.down = [false; 128];
        self.pedal = false;
        self.release(emit);
    }

    /// Termine ce que seule la pédale tenait.
    fn release(&mut self, mut emit: impl FnMut(KeyEvent)) {
        for pitch in 0..128_u8 {
            let key = usize::from(pitch);
            if self.sounding[key] && !self.down[key] {
                self.sounding[key] = false;
                emit(KeyEvent::end(pitch));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(messages: &[&[u8]]) -> Vec<(u8, bool)> {
        let mut keys = Keys::new();
        let mut events = Vec::new();
        for message in messages {
            keys.receive(message, |event| {
                if let KeyEvent::Note { pitch, velocity } = event {
                    events.push((pitch, velocity.is_some()));
                }
            });
        }
        events
    }

    #[test]
    fn notes_start_and_stop_on_any_channel() {
        let events = play(&[
            &[0x90, 60, 100],
            &[0x91, 64, 1],
            &[0x90, 60, 0],
            &[0x81, 64, 30],
            // Fin sans début, aftertouch, message court : rien.
            &[0x80, 70, 0],
            &[0xd0, 50],
            &[0xe0, 0, 64],
            &[],
        ]);
        assert_eq!(events, [(60, true), (64, true), (60, false), (64, false)]);
    }

    #[test]
    fn the_pedal_holds_released_notes_only() {
        let events = play(&[
            &[0x90, 60, 100],
            &[0x90, 64, 100],
            &[0xb0, 64, 127],
            &[0x80, 60, 0],
            // Rejouée sous la pédale : l'ancienne finit d'abord.
            &[0x90, 60, 90],
            &[0x80, 60, 0],
            &[0xb0, 64, 0],
            &[0x80, 64, 0],
        ]);
        assert_eq!(
            events,
            [
                (60, true),
                (64, true),
                (60, false),
                (60, true),
                (60, false),
                (64, false)
            ]
        );
    }

    #[test]
    fn wheels_and_controllers_are_translated_once() {
        let mut keys = Keys::new();
        let mut events = Vec::new();
        let messages: [&[u8]; 10] = [
            &[0xe0, 0, 64],
            &[0xe3, 0, 0],
            &[0xe0, 127, 127],
            &[0xe0, 127, 127],
            &[0xd0, 127],
            &[0xb0, 1, 127],
            &[0xb0, 7, 0],
            // Banque et réglage étendu : ignorés.
            &[0xb0, 0, 3],
            &[0xb0, 101, 0],
            &[0xb0, 121, 0],
        ];
        for message in messages {
            keys.receive(message, |event| match event {
                KeyEvent::Control { controller, value } => events.push((controller, value)),
                KeyEvent::Note { .. } => panic!("{event:?}"),
            });
        }
        assert_eq!(
            events,
            [
                (Controller::PITCH_BEND, -1.0),
                (Controller::PITCH_BEND, 8_191.0 / 8_192.0),
                (Controller::PRESSURE, 1.0),
                (Controller::MODULATION, 1.0),
                (Controller::VOLUME, 0.0),
                (Controller::PITCH_BEND, 0.0),
                (Controller::MODULATION, 0.0),
                (Controller::PRESSURE, 0.0),
            ]
        );
    }

    #[test]
    fn a_panic_message_ends_everything() {
        let events = play(&[
            &[0x90, 60, 100],
            &[0xb0, 64, 127],
            &[0xb0, 123, 0],
            &[0x80, 60, 0],
        ]);
        assert_eq!(events, [(60, true), (60, false)]);
    }
}

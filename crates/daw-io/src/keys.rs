//! État d'un clavier MIDI : traduit ses messages en débuts et fins de notes.

const NOTE_OFF: u8 = 0x80;
const NOTE_ON: u8 = 0x90;
const CONTROL: u8 = 0xb0;
const SUSTAIN: u8 = 64;
const SOUND_OFF: u8 = 120;
/// 123 à 127 : toutes les notes doivent s'arrêter.
const NOTES_OFF: u8 = 123;

/// Une note commencée finit toujours avant d'être rejouée. La pédale de maintien
/// prolonge les notes : aucun instrument n'a besoin de la connaître.
pub(crate) struct Keys {
    down: [bool; 128],
    sounding: [bool; 128],
    pedal: bool,
}

impl Keys {
    pub fn new() -> Self {
        Self {
            down: [false; 128],
            sounding: [false; 128],
            pedal: false,
        }
    }

    /// `emit(hauteur, vélocité)` : `None` pour une fin. Le canal est ignoré, comme
    /// tout message qui ne concerne pas une note.
    pub fn receive(&mut self, message: &[u8], mut emit: impl FnMut(u8, Option<f32>)) {
        let &[status, first, second] = message else {
            return;
        };
        let (first, second) = (first & 0x7f, second & 0x7f);
        let key = usize::from(first);
        match status & 0xf0 {
            NOTE_ON if second > 0 => {
                if self.sounding[key] {
                    emit(first, None);
                }
                self.down[key] = true;
                self.sounding[key] = true;
                emit(first, Some(f32::from(second) / 127.0));
            }
            NOTE_ON | NOTE_OFF => {
                self.down[key] = false;
                if self.sounding[key] && !self.pedal {
                    self.sounding[key] = false;
                    emit(first, None);
                }
            }
            CONTROL if first == SUSTAIN => {
                self.pedal = second >= 64;
                if !self.pedal {
                    self.release(emit);
                }
            }
            CONTROL if first == SOUND_OFF || first >= NOTES_OFF => self.reset(emit),
            _ => {}
        }
    }

    /// Termine tout, touches enfoncées comprises.
    pub fn reset(&mut self, emit: impl FnMut(u8, Option<f32>)) {
        self.down = [false; 128];
        self.pedal = false;
        self.release(emit);
    }

    /// Termine ce que seule la pédale tenait.
    fn release(&mut self, mut emit: impl FnMut(u8, Option<f32>)) {
        for pitch in 0..128_u8 {
            let key = usize::from(pitch);
            if self.sounding[key] && !self.down[key] {
                self.sounding[key] = false;
                emit(pitch, None);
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
            keys.receive(message, |pitch, velocity| {
                events.push((pitch, velocity.is_some()));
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

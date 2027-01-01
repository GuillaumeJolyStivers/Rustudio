//! Messages MIDI à envoyer au fil de la lecture : notes des pistes extérieures et horloge.
//! Tout vient de la position entendue : rien ne dérive, même après des heures.

use daw_core::synth::Note;
use daw_core::{ControlPoint, Controller, TempoMap};

const CLOCKS_PER_QUARTER: f64 = 24.0;
const CLOCKS_PER_STEP: u64 = 6;
/// Dernière double croche qu'un appareil puisse atteindre d'un coup.
const LAST_STEP: u64 = 16_383;
/// Recul dû à une correction de l'horloge, plus court que toute boucle.
const TREMOR: f64 = 0.04;
/// Retard au-delà duquel les notes manquées ne sont pas jouées en rafale.
const LATE: f64 = 0.25;

const NOTE_OFF: u8 = 0x80;
const NOTE_ON: u8 = 0x90;
const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const CONTINUE: u8 = 0xfb;
const STOP: u8 = 0xfc;
const POSITION: u8 = 0xf2;

/// Ce que joue une piste sur un appareil extérieur. Instants en échantillons.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExternalPart {
    /// Nom de la sortie MIDI.
    pub port: String,
    /// De 0 à 15.
    pub channel: u8,
    pub notes: Vec<Note>,
    pub controls: Vec<ControlPoint>,
}

/// Tout ce qu'il faut jouer.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub sample_rate: u32,
    pub tempo: TempoMap,
    pub parts: Vec<ExternalPart>,
    /// Sorties qui reçoivent l'horloge.
    pub clocks: Vec<String>,
}

struct Held {
    end: f64,
    port: String,
    channel: u8,
    pitch: u8,
}

/// Message d'un contrôleur.
pub(crate) fn control_message(channel: u8, controller: Controller, value: f32) -> ([u8; 3], usize) {
    let seven = (value.clamp(0.0, 1.0) * 127.0).round() as u8;
    match controller.number() {
        Some(number) => ([0xb0 | channel, number, seven], 3),
        None if controller == Controller::PRESSURE => ([0xd0 | channel, seven, 0], 2),
        None => {
            let bend = (8_192.0 + value * 8_192.0).round().clamp(0.0, 16_383.0) as u16;
            let (low, high) = ((bend & 0x7f) as u8, (bend >> 7) as u8);
            ([0xe0 | channel, low, high], 3)
        }
    }
}

pub(crate) fn note_message(channel: u8, pitch: u8, velocity: Option<f32>) -> [u8; 3] {
    match velocity {
        // Une force nulle voudrait dire la fin de la note.
        Some(velocity) => {
            let force = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
            [NOTE_ON | channel, pitch & 0x7f, force]
        }
        None => [NOTE_OFF | channel, pitch & 0x7f, 64],
    }
}

#[derive(Default)]
pub(crate) struct Conductor {
    score: Option<Score>,
    /// Tout ce qui précède est envoyé, et début de ce passage. `None` : arrêté.
    done: Option<(f64, f64)>,
    held: Vec<Held>,
    /// Prochain battement d'horloge.
    pulse: u64,
    /// Ordre à envoyer juste avant lui.
    departure: Option<u8>,
}

impl Conductor {
    pub fn is_idle(&self) -> bool {
        let score = self.score.as_ref();
        score.is_none_or(|score| score.parts.is_empty() && score.clocks.is_empty())
    }

    /// Change ce qui est joué, même en pleine lecture.
    pub fn set_score(&mut self, mut score: Score, send: &mut impl FnMut(&str, &[u8])) {
        for part in &mut score.parts {
            // Tri stable : à instant égal, le dernier contrôleur gagne.
            part.notes.sort_by_key(|note| note.start);
            part.controls.sort_by_key(|point| point.time);
        }
        let new_clock = self
            .score
            .as_ref()
            .is_none_or(|old| old.clocks != score.clocks || old.tempo != score.tempo);
        let position = self.done;
        if new_clock {
            self.advance(None, send);
        } else if let Some((now, _)) = position {
            // Une note effacée ou raccourcie ne doit pas rester.
            self.release(send, |held| !still_plays(&score, held, now));
        }
        self.score = Some(score);
        if new_clock && let Some((now, _)) = position {
            self.depart(now, send);
            self.done = position;
        }
    }

    fn release(
        &mut self,
        send: &mut impl FnMut(&str, &[u8]),
        mut which: impl FnMut(&Held) -> bool,
    ) {
        self.held.retain(|held| {
            let ends = which(held);
            if ends {
                send(&held.port, &note_message(held.channel, held.pitch, None));
            }
            !ends
        });
    }

    /// Envoie ce qui est dû jusqu'à cette position, dans un passage commencé à l'autre,
    /// en secondes. `None` : la lecture est arrêtée.
    pub fn advance(&mut self, position: Option<(f64, f64)>, send: &mut impl FnMut(&str, &[u8])) {
        if let Some((done, start)) = self.done
            && position.is_none_or(|(now, origin)| {
                origin != start || now < done - TREMOR || now > done + LATE
            })
        {
            self.release(send, |_| true);
            for port in self.score.iter().flat_map(|score| &score.clocks) {
                send(port, &[STOP]);
            }
            self.done = None;
        }
        let Some((now, origin)) = position else {
            return;
        };
        let from = match self.done {
            Some((done, _)) => done,
            None => {
                // Le passage a pu commencer depuis le dernier appel.
                let recent = (0.0..LATE).contains(&(now - origin));
                let from = if recent { origin } else { now };
                self.depart(from, send);
                from
            }
        };
        let now = now.max(from);
        // Juste au-delà de la position : une note posée au départ doit partir.
        self.play(from, now.next_up(), send);
        self.done = Some((now.next_up(), origin));
    }

    /// La lecture commence ici.
    fn depart(&mut self, at: f64, send: &mut impl FnMut(&str, &[u8])) {
        let Some(score) = &self.score else {
            return;
        };
        for part in &score.parts {
            // Les molettes là où les clips les ont laissées.
            let frame = at * f64::from(score.sample_rate);
            let past = part.controls.iter().filter(|c| (c.time as f64) < frame);
            let mut last: Vec<&ControlPoint> = Vec::new();
            for point in past {
                last.retain(|known| known.controller != point.controller);
                last.push(point);
            }
            for point in last {
                let (message, length) =
                    control_message(part.channel, point.controller, point.value);
                send(&part.port, &message[..length]);
            }
        }
        // Un appareil ne sait partir que d'une double croche.
        let steps = score.tempo.quarters(at) * 4.0;
        let step = (steps - 0.02).ceil().max(0.0) as u64;
        self.pulse = step * CLOCKS_PER_STEP;
        self.departure = Some(if step == 0 { START } else { CONTINUE });
        if step > 0 {
            let step = step.min(LAST_STEP);
            for port in &score.clocks {
                send(port, &[POSITION, (step & 0x7f) as u8, (step >> 7) as u8]);
            }
        }
    }

    fn play(&mut self, from: f64, to: f64, send: &mut impl FnMut(&str, &[u8])) {
        self.release(send, |held| held.end < to);
        let Some(score) = &self.score else {
            return;
        };
        let rate = f64::from(score.sample_rate);
        // Les échantillons dus : arrondir vers le haut ne répète ni n'oublie rien.
        let (first, last) = ((from * rate).ceil() as u64, (to * rate).ceil() as u64);
        for part in &score.parts {
            let start = part.controls.partition_point(|point| point.time < first);
            let due = part.controls[start..].iter();
            for point in due.take_while(|point| point.time < last) {
                let (message, length) =
                    control_message(part.channel, point.controller, point.value);
                send(&part.port, &message[..length]);
            }
            let start = part.notes.partition_point(|note| note.start < first);
            let due = part.notes[start..].iter();
            for note in due.take_while(|note| note.start < last) {
                let same = |held: &Held| {
                    held.pitch == note.pitch
                        && held.channel == part.channel
                        && held.port == part.port
                };
                if self.held.iter().any(same) {
                    send(&part.port, &note_message(part.channel, note.pitch, None));
                    self.held.retain(|held| !same(held));
                }
                let message = note_message(part.channel, note.pitch, Some(note.velocity));
                send(&part.port, &message);
                self.held.push(Held {
                    end: (note.start + note.length) as f64 / rate,
                    port: part.port.clone(),
                    channel: part.channel,
                    pitch: note.pitch,
                });
            }
        }
        if score.clocks.is_empty() {
            return;
        }
        while score.tempo.seconds(self.pulse as f64 / CLOCKS_PER_QUARTER) < to {
            let departure = self.departure.take();
            for port in &score.clocks {
                if let Some(departure) = departure {
                    send(port, &[departure]);
                }
                send(port, &[CLOCK]);
            }
            self.pulse += 1;
        }
    }
}

/// Vrai si une note qui sonne existe encore.
fn still_plays(score: &Score, held: &Held, now: f64) -> bool {
    let rate = f64::from(score.sample_rate);
    score.parts.iter().any(|part| {
        part.port == held.port
            && part.channel == held.channel
            && part.notes.iter().any(|note| {
                let (start, end) = (note.start as f64, (note.start + note.length) as f64);
                note.pitch == held.pitch && start / rate <= now && end / rate > now
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play_clock::tests::{clock, tick};
    use daw_core::{Signature, TempoMark};

    fn note(start: f64, length: f64, pitch: u8) -> Note {
        Note {
            start: (start * 48_000.0) as u64,
            length: (length * 48_000.0) as u64,
            pitch,
            velocity: 0.5,
        }
    }

    fn score(notes: Vec<Note>, clocks: &[&str]) -> Score {
        Score {
            sample_rate: 48_000,
            tempo: TempoMap::constant(120.0),
            parts: vec![ExternalPart {
                port: "synthé".to_owned(),
                channel: 2,
                notes,
                controls: Vec::new(),
            }],
            clocks: clocks.iter().map(|port| (*port).to_owned()).collect(),
        }
    }

    /// Joue ces positions et rend les messages, datés.
    fn play(
        conductor: &mut Conductor,
        positions: impl IntoIterator<Item = Option<f64>>,
    ) -> Vec<(f64, Vec<u8>)> {
        let mut sent = Vec::new();
        let mut origin = None;
        for position in positions {
            let heard = position.map(|now| (now, *origin.get_or_insert(now)));
            conductor.advance(heard, &mut |_, message| {
                sent.push((position.unwrap_or(-1.0), message.to_vec()));
            });
        }
        sent
    }

    fn run(from: f64, to: f64) -> impl Iterator<Item = Option<f64>> {
        let steps = ((to - from) * 1_000.0).round() as usize;
        (0..steps).map(move |step| Some(from + step as f64 / 1_000.0))
    }

    #[test]
    fn notes_start_end_and_stop_with_the_transport() {
        let mut conductor = Conductor::default();
        let notes = vec![note(0.0, 0.1, 60), note(0.1, 5.0, 60), note(0.2, 5.0, 64)];
        conductor.set_score(score(notes, &[]), &mut |_, _| {});
        let sent = play(&mut conductor, run(0.0, 0.5));
        let bytes: Vec<_> = sent.iter().map(|(_, message)| message.clone()).collect();
        let (on, off) = (0x92, 0x82);
        let expected = [[on, 60, 64], [off, 60, 64], [on, 60, 64], [on, 64, 64]];
        assert_eq!(bytes, expected);
        assert!((sent[2].0 - 0.1).abs() < 0.0021);
        // Une note effacée se tait, l'autre tient.
        let mut sent = Vec::new();
        let kept = score(vec![note(0.2, 5.0, 64)], &[]);
        conductor.set_score(kept, &mut |_, message| sent.push(message.to_vec()));
        assert_eq!(sent, [[off, 60, 64]]);
        let sent = play(&mut conductor, [None, None]);
        assert_eq!(sent, [(-1.0, vec![off, 64, 64])]);
    }

    #[test]
    fn the_clock_starts_on_time_and_finds_its_place() {
        let mut conductor = Conductor::default();
        conductor.set_score(score(Vec::new(), &["boîte"]), &mut |_, _| {});
        let sent = play(&mut conductor, run(0.0, 1.0).chain([None]));
        assert_eq!(sent[0].1, [START]);
        assert_eq!(sent.iter().filter(|(_, m)| *m == [CLOCK]).count(), 48);
        assert_eq!(sent.last().unwrap().1, [STOP]);
        // À 120, une double croche dure 125 ms : départ à la troisième.
        let sent = play(&mut conductor, run(0.3, 0.5));
        assert_eq!(sent[0].1, [POSITION, 3, 0]);
        assert_eq!(sent[1].1, [CONTINUE]);
        assert!((sent[1].0 - 0.375).abs() < 0.0015, "{}", sent[1].0);
        // Un saut arrête puis repart au bon endroit.
        let sent = play(&mut conductor, run(40.0, 40.01));
        let bytes: Vec<_> = sent.iter().map(|(_, message)| message.clone()).collect();
        assert_eq!(
            bytes[..3],
            [vec![STOP], vec![POSITION, 64, 2], vec![CONTINUE]]
        );
    }

    #[test]
    fn controls_follow_and_are_found_again_after_a_seek() {
        let point = |time: f64, controller, value| ControlPoint {
            time: (time * 48_000.0) as u64,
            controller,
            value,
        };
        let mut content = score(Vec::new(), &[]);
        content.parts[0].controls = vec![
            point(0.1, Controller::MODULATION, 0.5),
            point(0.2, Controller::MODULATION, 1.0),
            point(0.3, Controller::PITCH_BEND, -1.0),
            point(0.4, Controller::PRESSURE, 1.0),
        ];
        let mut conductor = Conductor::default();
        conductor.set_score(content, &mut |_, _| {});
        let sent = play(&mut conductor, run(0.25, 0.5));
        let bytes: Vec<_> = sent.iter().map(|(_, message)| message.clone()).collect();
        assert_eq!(
            bytes,
            [vec![0xb2, 1, 127], vec![0xe2, 0, 0], vec![0xd2, 127]]
        );
    }

    #[test]
    fn an_outside_device_stays_in_time_for_ten_minutes() {
        // La carte son va 80 millionièmes plus vite que l'ordinateur, et date ses tampons à
        // une milliseconde près. Le tempo change à la deuxième minute.
        const SKEW: f64 = 1.000_08;
        /// Retard entre le calcul d'un tampon et son écoute.
        const DELAY: f64 = 0.02;
        let tempo = TempoMap::new(
            97.3,
            Signature::default(),
            &[TempoMark {
                position: 200.0,
                tempo: Some(141.7),
                signature: None,
            }],
        );
        let (mut feed, mut clock) = clock();
        let mut conductor = Conductor::default();
        let content = Score {
            sample_rate: 48_000,
            tempo: tempo.clone(),
            parts: Vec::new(),
            clocks: vec!["boîte".to_owned()],
        };
        conductor.set_score(content, &mut |_, _| {});
        let (mut pulses, mut worst) = (0_u32, 0.0_f64);
        let mut rendered = 0_u32;
        for millisecond in 0..600_000_u32 {
            let now = f64::from(millisecond) / 1_000.0;
            if now * SKEW >= f64::from(rendered) * 0.01 {
                let jitter = f64::from(rendered * 7_919 % 200) / 100_000.0 - 0.001;
                rendered += 1;
                let position = f64::from(rendered) * 0.01;
                let heard = (position + DELAY) / SKEW + jitter;
                feed.push(tick(heard, position)).unwrap();
            }
            let position = clock.at((now * 1.0e9) as u64);
            conductor.advance(position, &mut |_, message| {
                if message == [CLOCK] {
                    let due = tempo.seconds(f64::from(pulses) / CLOCKS_PER_QUARTER);
                    worst = worst.max((now * SKEW - DELAY - due).abs());
                    pulses += 1;
                }
            });
        }
        assert!(pulses > 24 * 2 * 600, "{pulses}");
        assert!(worst < 0.0025, "écart de {worst} s");
    }
}

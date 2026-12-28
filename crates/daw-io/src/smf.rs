//! Lecture des fichiers MIDI (`.mid`, « Standard MIDI File »).

use std::fmt;
use std::path::Path;

use daw_core::{Controller, DEFAULT_TEMPO, MAX_TEMPO, MIN_TEMPO, Signature, TempoMark};

use crate::keys::{KeyEvent, Keys};

/// Bien au-delà d'un vrai fichier MIDI.
const MAX_BYTES: u64 = 64 << 20;
const META: u8 = 0xff;
const META_NAME: u8 = 0x03;
const META_END: u8 = 0x2f;
const META_TEMPO: u8 = 0x51;
const META_SIGNATURE: u8 = 0x58;
/// Canal réservé aux percussions, compté depuis 0.
const DRUMS: usize = 9;

/// Note d'un fichier. Instants en noires, indépendants du tempo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MidiNote {
    pub start: f64,
    pub length: f64,
    pub pitch: u8,
    pub velocity: f32,
}

/// Molette ou contrôleur bougé, à un instant en noires.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MidiControl {
    pub time: f64,
    pub controller: Controller,
    pub value: f32,
}

/// Notes d'un canal d'une piste du fichier.
#[derive(Debug, Clone, PartialEq)]
pub struct MidiTrack {
    pub name: Option<String>,
    pub drums: bool,
    /// Triées par départ, jamais vides.
    pub notes: Vec<MidiNote>,
    /// Dans l'ordre du fichier.
    pub controls: Vec<MidiControl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MidiFile {
    /// Tempo au début, si le fichier en donne un quelque part.
    pub tempo: Option<f32>,
    /// Mesure au début, si le fichier en donne une quelque part.
    pub signature: Option<Signature>,
    /// Changements suivants, dans l'ordre.
    pub changes: Vec<TempoMark>,
    pub tracks: Vec<MidiTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiFileError {
    Unreadable(String),
    NotMidi,
    /// Suite de motifs indépendants, très rare.
    Patterns,
    Empty,
}

impl fmt::Display for MidiFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => f.write_str(error),
            Self::NotMidi => f.write_str("ce n'est pas un fichier MIDI valide"),
            Self::Patterns => {
                f.write_str("les fichiers MIDI de format 2 ne sont pas pris en charge")
            }
            Self::Empty => f.write_str("ce fichier MIDI ne contient aucune note"),
        }
    }
}

impl std::error::Error for MidiFileError {}

pub fn load_midi(path: &Path) -> Result<MidiFile, MidiFileError> {
    let unreadable = |error: std::io::Error| MidiFileError::Unreadable(error.to_string());
    if std::fs::metadata(path).map_err(unreadable)?.len() > MAX_BYTES {
        return Err(MidiFileError::NotMidi);
    }
    parse(&std::fs::read(path).map_err(unreadable)?)
}

/// Lecture sans jamais dépasser la fin.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    fn number(&mut self, bytes: usize) -> Option<u32> {
        let bytes = self.take(bytes)?;
        Some(
            bytes
                .iter()
                .fold(0, |value, byte| value << 8 | u32::from(*byte)),
        )
    }

    /// Entier de longueur variable, 4 octets au plus.
    fn variable(&mut self) -> Option<u32> {
        let mut value = 0;
        for _ in 0..4 {
            let byte = self.byte()?;
            value = value << 7 | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    /// En-tête et contenu d'un bloc. Le dernier peut être coupé.
    fn chunk(&mut self) -> Option<(&'a [u8], Reader<'a>)> {
        let kind = self.take(4)?;
        let length = self.number(4)? as usize;
        let content = self.take(length.min(self.0.len()))?;
        Some((kind, Reader(content)))
    }
}

fn parse(bytes: &[u8]) -> Result<MidiFile, MidiFileError> {
    let mut file = Reader(bytes);
    let header = file.chunk().filter(|(kind, _)| *kind == b"MThd");
    let (_, mut header) = header.ok_or(MidiFileError::NotMidi)?;
    let mut field = || header.number(2).ok_or(MidiFileError::NotMidi);
    let (format, _, division) = (field()?, field()?, field()?);
    if format == 2 {
        return Err(MidiFileError::Patterns);
    }
    let ticks_per_beat = if division & 0x8000 == 0 {
        f64::from(division)
    } else {
        // Compté en images par seconde : une noire dure une demi-seconde, à 120.
        let frames = 256 - (division >> 8);
        f64::from(frames * (division & 0xff)) * 60.0 / f64::from(DEFAULT_TEMPO)
    };
    if ticks_per_beat <= 0.0 {
        return Err(MidiFileError::NotMidi);
    }

    let mut tracks = Vec::new();
    let mut marks = Vec::new();
    while let Some((kind, content)) = file.chunk() {
        if kind == b"MTrk" {
            read_track(content, ticks_per_beat, &mut tracks, &mut marks);
        }
    }
    if tracks.is_empty() {
        return Err(MidiFileError::Empty);
    }
    if division & 0x8000 != 0 {
        // Les instants sont absolus : aucun tempo ne les change.
        for mark in &mut marks {
            mark.tempo = None;
        }
    }
    let first = |mark: &&TempoMark| mark.position <= 0.0;
    let tempos = || marks.iter().filter(|mark| mark.tempo.is_some());
    let signatures = || marks.iter().filter(|mark| mark.signature.is_some());
    // Avant le premier changement, le format prévoit 120 et 4/4.
    let tempo = tempos().rfind(first).and_then(|mark| mark.tempo);
    let tempo = tempo.or(tempos().next().map(|_| DEFAULT_TEMPO));
    let signature = signatures().rfind(first).and_then(|mark| mark.signature);
    let signature = signature.or(signatures().next().map(|_| Signature::default()));
    TempoMark::normalize(&mut marks);
    let (mut tempo_now, mut signature_now) = (tempo, signature);
    marks.retain_mut(|mark| {
        // Répéter la valeur en cours n'est pas un changement.
        mark.tempo = mark.tempo.filter(|tempo| Some(*tempo) != tempo_now);
        mark.signature = mark.signature.filter(|new| Some(*new) != signature_now);
        tempo_now = mark.tempo.or(tempo_now);
        signature_now = mark.signature.or(signature_now);
        mark.tempo.is_some() || mark.signature.is_some()
    });
    Ok(MidiFile {
        tempo,
        signature,
        changes: marks,
        tracks,
    })
}

/// Ajoute une piste par canal utilisé. S'arrête à la première erreur : ce qui
/// précède est bon.
fn read_track(
    mut track: Reader,
    ticks_per_beat: f64,
    tracks: &mut Vec<MidiTrack>,
    marks: &mut Vec<TempoMark>,
) {
    let mut name = None;
    let mut channels: [Channel; 16] = std::array::from_fn(|_| Channel::new());
    let mut ticks = 0_u64;
    let mut status = 0;
    while let Some(delta) = track.variable() {
        ticks += u64::from(delta);
        let beats = ticks as f64 / ticks_per_beat;
        let Some(&next) = track.0.first() else {
            break;
        };
        // Sans octet d'état, le précédent s'applique encore.
        let current = if next & 0x80 != 0 { next } else { status };
        if next & 0x80 != 0 {
            track.byte();
        }
        match current {
            0x80..=0xef => {
                status = current;
                let length = if matches!(current & 0xf0, 0xc0 | 0xd0) {
                    1
                } else {
                    2
                };
                let Some(data) = track.take(length) else {
                    break;
                };
                if let [first, second] = *data {
                    channels[usize::from(current & 0x0f)].receive(&[current, first, second], beats);
                }
            }
            META => {
                let (Some(kind), Some(length)) = (track.byte(), track.variable()) else {
                    break;
                };
                let Some(data) = track.take(length as usize) else {
                    break;
                };
                match (kind, data) {
                    (META_NAME, _) if name.is_none() => name = text(data),
                    (META_TEMPO, &[a, b, c]) => {
                        let micros = u32::from_be_bytes([0, a, b, c]).max(1);
                        let tempo = (60.0e6 / f64::from(micros)) as f32;
                        marks.push(TempoMark {
                            position: beats,
                            tempo: Some(tempo.clamp(MIN_TEMPO, MAX_TEMPO)),
                            signature: None,
                        });
                    }
                    (META_SIGNATURE, &[numerator, power, ..]) => {
                        let signature = Signature {
                            beats: numerator,
                            unit: 1_u8.checked_shl(power.into()).unwrap_or(0),
                        };
                        if signature.is_valid() {
                            marks.push(TempoMark {
                                position: beats,
                                tempo: None,
                                signature: Some(signature),
                            });
                        }
                    }
                    (META_END, _) => break,
                    _ => {}
                }
            }
            // Message exclusif d'un fabricant.
            0xf0 | 0xf7 => {
                let skipped = track
                    .variable()
                    .and_then(|length| track.take(length as usize));
                if skipped.is_none() {
                    break;
                }
            }
            _ => break,
        }
    }
    let end = ticks as f64 / ticks_per_beat;
    for (index, mut channel) in channels.into_iter().enumerate() {
        channel.finish(end);
        if !channel.notes.is_empty() {
            channel.notes.sort_by(|a, b| a.start.total_cmp(&b.start));
            tracks.push(MidiTrack {
                name: name.clone(),
                drums: index == DRUMS,
                notes: channel.notes,
                controls: channel.controls,
            });
        }
    }
}

struct Channel {
    keys: Keys,
    held: [Option<(f64, f32)>; 128],
    notes: Vec<MidiNote>,
    controls: Vec<MidiControl>,
}

impl Channel {
    fn new() -> Self {
        Self {
            keys: Keys::new(),
            held: [None; 128],
            notes: Vec::new(),
            controls: Vec::new(),
        }
    }

    fn receive(&mut self, message: &[u8], time: f64) {
        let (held, notes) = (&mut self.held, &mut self.notes);
        self.keys.receive(message, |event| match event {
            KeyEvent::Note { pitch, velocity } => note(held, notes, time, pitch, velocity),
            KeyEvent::Control { controller, value } => self.controls.push(MidiControl {
                time,
                controller,
                value,
            }),
        });
    }

    fn finish(&mut self, time: f64) {
        let (held, notes) = (&mut self.held, &mut self.notes);
        self.keys.reset(|event| {
            if let KeyEvent::Note { pitch, velocity } = event {
                note(held, notes, time, pitch, velocity);
            }
        });
    }
}

fn note(
    held: &mut [Option<(f64, f32)>; 128],
    notes: &mut Vec<MidiNote>,
    time: f64,
    pitch: u8,
    velocity: Option<f32>,
) {
    let key = &mut held[usize::from(pitch)];
    if let Some((start, velocity)) = key.take() {
        notes.push(MidiNote {
            start,
            length: time - start,
            pitch,
            velocity,
        });
    }
    *key = velocity.map(|velocity| (time, velocity));
}

/// Texte en UTF-8, sinon en Latin-1 : le format ne précise rien.
fn text(bytes: &[u8]) -> Option<String> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
    };
    let text: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut bytes = kind.to_vec();
        bytes.extend((content.len() as u32).to_be_bytes());
        bytes.extend(content);
        bytes
    }

    fn file(format: u8, division: [u8; 2], tracks: &[&[u8]]) -> Vec<u8> {
        let header = [0, format, 0, tracks.len() as u8, division[0], division[1]];
        let mut bytes = chunk(b"MThd", &header);
        for track in tracks {
            bytes.extend(chunk(b"MTrk", track));
        }
        bytes
    }

    /// 96 divisions par noire.
    const DIVISION: [u8; 2] = [0, 96];

    #[test]
    fn tracks_channels_tempo_and_names_are_read() {
        let conductor = [
            // Tempo 100 et 6/8, puis 140 et encore 6/8.
            &[0, 0xff, 0x51, 3, 0x09, 0x27, 0xc0][..],
            &[0, 0xff, 0x58, 4, 6, 3, 36, 8],
            &[0x83, 0x00, 0xff, 0x51, 3, 0x06, 0x8a, 0x1b],
            &[0, 0xff, 0x58, 4, 6, 3, 36, 8],
            &[0, 0xff, 0x2f, 0],
        ]
        .concat();
        let music = [
            // « Piano é » en Latin-1, puis un message exclusif.
            &[0, 0xff, 0x03, 7, b'P', b'i', b'a', b'n', b'o', b' ', 0xe9][..],
            &[0, 0xf0, 3, 1, 2, 0xf7],
            &[0, 0xc0, 5],
            &[0, 0x90, 60, 127],
            // État implicite ; vélocité nulle : fin de note.
            &[48, 64, 64],
            &[0, 0xe0, 0, 96],
            &[0, 0xb0, 1, 127],
            &[0, 0x90, 70, 0],
            &[48, 60, 0],
            &[0, 0x99, 36, 100],
            // 200 divisions, sur deux octets. Notes jamais terminées.
            &[0x81, 0x48, 0xff, 0x2f, 0],
        ]
        .concat();
        let read = parse(&file(1, DIVISION, &[&conductor, &music])).unwrap();
        assert_eq!(read.tempo, Some(100.0));
        assert_eq!(read.signature, Some(Signature { beats: 6, unit: 8 }));
        let [change] = read.changes[..] else {
            panic!("{:?}", read.changes);
        };
        assert_eq!((change.position, change.signature), (4.0, None));
        assert!((change.tempo.unwrap() - 140.0).abs() < 0.01);
        let [piano, drums] = &read.tracks[..] else {
            panic!("{read:?}");
        };
        assert_eq!(piano.name.as_deref(), Some("Piano é"));
        assert_eq!((piano.drums, drums.drums), (false, true));
        let end = 296.0 / 96.0;
        let note = |start, length, pitch, velocity: u8| MidiNote {
            start,
            length,
            pitch,
            velocity: f32::from(velocity) / 127.0,
        };
        assert_eq!(
            piano.notes,
            [note(0.0, 1.0, 60, 127), note(0.5, end - 0.5, 64, 64)]
        );
        let control = |controller, value| MidiControl {
            time: 0.5,
            controller,
            value,
        };
        assert_eq!(
            piano.controls,
            [
                control(Controller::PITCH_BEND, 0.5),
                control(Controller::MODULATION, 1.0)
            ]
        );
        assert!(drums.controls.is_empty());
        assert_eq!(drums.notes, [note(1.0, end - 1.0, 36, 100)]);
    }

    #[test]
    fn the_pedal_and_repeated_keys_are_handled() {
        let track = [
            &[0, 0xb0, 64, 127][..],
            &[0, 0x90, 60, 80],
            &[24, 60, 0],
            &[24, 60, 90],
            &[24, 60, 0],
            &[24, 0xb0, 64, 0],
        ]
        .concat();
        let read = parse(&file(0, DIVISION, &[&track])).unwrap();
        assert_eq!((read.tempo, read.signature), (None, None));
        let notes = &read.tracks[0].notes;
        let times: Vec<_> = notes.iter().map(|note| (note.start, note.length)).collect();
        assert_eq!(times, [(0.0, 0.5), (0.5, 0.5)]);
    }

    #[test]
    fn frame_based_files_keep_their_duration() {
        // 25 images de 40 divisions : 1000 par seconde, soit 2 noires à 120.
        let track = [&[0, 0x90, 60, 80][..], &[0x87, 0x68, 60, 0]].concat();
        let read = parse(&file(0, [0xe7, 40], &[&track])).unwrap();
        assert_eq!(read.tracks[0].notes[0].length, 2.0);
    }

    #[test]
    fn broken_files_never_panic() {
        assert_eq!(parse(b""), Err(MidiFileError::NotMidi));
        assert_eq!(parse(b"RIFF\0\0\0\x04WAVE"), Err(MidiFileError::NotMidi));
        assert_eq!(parse(&file(1, [0, 0], &[])), Err(MidiFileError::NotMidi));
        assert_eq!(parse(&file(2, DIVISION, &[])), Err(MidiFileError::Patterns));
        assert_eq!(parse(&file(1, DIVISION, &[&[]])), Err(MidiFileError::Empty));
        let track = [
            &[0, 0xff, 0x03, 2, b'A', b'B'][..],
            &[0, 0x90, 60, 80, 96, 60, 0],
            &[0, 0xf0, 2, 1, 0xf7, 0, 0xe0, 0, 64, 0, 0xff, 0x2f, 0],
        ]
        .concat();
        let whole = file(0, DIVISION, &[&track]);
        assert!(parse(&whole).is_ok());
        for length in 0..whole.len() {
            // Coupé n'importe où : une erreur ou un début, sans panique.
            let _ = parse(&whole[..length]);
        }
        let mut seed = 1_u32;
        for _ in 0..20_000 {
            let mut damaged = whole.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let index = (seed >> 8) as usize % damaged.len();
                damaged[index] = (seed >> 24) as u8;
            }
            if let Ok(read) = parse(&damaged) {
                let mut notes = read.tracks.iter().flat_map(|track| &track.notes);
                assert!(notes.all(|note| note.length >= 0.0 && note.start.is_finite()));
            }
        }
    }
}

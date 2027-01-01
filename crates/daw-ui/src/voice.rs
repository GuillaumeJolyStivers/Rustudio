//! Notes chantées dans un clip audio, et leur correction. Seules les notes corrigées sont
//! dans le projet : les autres sont relues dans le fichier.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::AudioClip;
use daw_io::{PitchReader, PitchTrack, SungNote, TunedNote, Tuning, sung_notes};
use eframe::egui::Context;

use crate::harmony::Scale;
use crate::media::LoadedAudio;
use crate::project::Clip;

/// Morceau de note trop court pour être corrigé seul.
const SHORTEST: f64 = 0.06;
/// Échantillons analysés d'un coup.
const BLOCK: usize = 65_536;

/// Ce que le fichier fait entendre, sans correction.
#[derive(Debug, Clone, Default)]
pub struct Voice {
    pub track: PitchTrack,
    notes: Vec<SungNote>,
}

impl Voice {
    fn read(clip: &AudioClip, sample_rate: u32, cancelled: &AtomicBool) -> Option<Self> {
        let mut reader = PitchReader::new(sample_rate);
        for from in (0..clip.frames()).step_by(BLOCK) {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let range = from..(from + BLOCK).min(clip.frames());
            if let Some((left, right)) = clip.samples() {
                reader.push(&left[range.clone()], &right[range]);
            } else {
                let (left, right) = clip.read_disk(range)?.ok()?;
                reader.push(&left, &right);
            }
        }
        let track = reader.finish();
        let notes = sung_notes(&track);
        Some(Self { track, notes })
    }

    /// Hauteur moyenne entre ces instants du fichier.
    fn center(&self, range: Range<f64>) -> Option<f32> {
        let index = |time: f64| (time / self.track.step).round().max(0.0) as usize;
        let end = index(range.end).min(self.track.values.len());
        let values = self.track.values.get(index(range.start)..end)?;
        let mut values: Vec<f32> = values.iter().flatten().copied().collect();
        values.sort_by(f32::total_cmp);
        values.get(values.len() / 2).copied()
    }

    /// Notes du fichier entre ces instants : les corrections de `tuning`, et le reste
    /// intact, coupé à `cuts`.
    pub fn notes(&self, tuning: &Tuning, cuts: &[f64], heard: Range<f64>) -> Vec<TunedNote> {
        let mut notes: Vec<TunedNote> = tuning.notes().collect();
        for sung in &self.notes {
            let mut edges = vec![sung.start];
            let inside = cuts.iter().copied();
            edges.extend(inside.filter(|cut| (sung.start..sung.end).contains(cut)));
            edges.push(sung.end);
            edges.sort_by(f64::total_cmp);
            for piece in edges.windows(2) {
                for rest in without(piece[0]..piece[1], tuning) {
                    let whole = rest == (sung.start..sung.end);
                    let center = if whole {
                        Some(sung.pitch)
                    } else {
                        self.center(rest.clone())
                    };
                    if let Some(pitch) = center.filter(|_| rest.end - rest.start >= SHORTEST) {
                        notes.push(TunedNote {
                            start: rest.start,
                            end: rest.end,
                            pitch,
                            shift: 0.0,
                            steady: 0.0,
                        });
                    }
                }
            }
        }
        notes.retain(|note| note.start < heard.end && note.end > heard.start);
        notes.sort_by(|a, b| a.start.total_cmp(&b.start));
        notes
    }
}

/// Ce qui reste de `range` hors des notes corrigées.
fn without(range: Range<f64>, tuning: &Tuning) -> Vec<Range<f64>> {
    let (mut from, mut rest) = (range.start, Vec::new());
    for note in tuning.notes() {
        if note.end <= from || note.start >= range.end {
            continue;
        }
        if note.start > from {
            rest.push(from..note.start);
        }
        from = from.max(note.end);
    }
    if from < range.end {
        rest.push(from..range.end);
    }
    rest
}

/// Analyse d'un fichier en cours. La détruire l'abandonne.
pub struct Listening {
    pub path: PathBuf,
    pub sample_rate: u32,
    result: Receiver<Option<Voice>>,
    cancelled: Arc<AtomicBool>,
}

impl Listening {
    pub fn start(path: PathBuf, audio: &LoadedAudio, ctx: &Context) -> Self {
        let (sender, result) = channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (clip, stop, ctx) = (audio.clip.clone(), Arc::clone(&cancelled), ctx.clone());
        let sample_rate = audio.sample_rate;
        std::thread::spawn(move || {
            // Le récepteur a pu disparaître avec l'éditeur.
            let _ = sender.send(Voice::read(&clip, sample_rate, &stop));
            ctx.request_repaint();
        });
        Self {
            path,
            sample_rate,
            result,
            cancelled,
        }
    }

    /// Rien tant que ce n'est pas fini. Un fichier illisible n'a pas de notes.
    pub fn poll(&self) -> Option<Voice> {
        match self.result.try_recv() {
            Ok(voice) => Some(voice.unwrap_or_default()),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Voice::default()),
        }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Note juste la plus proche d'une hauteur chantée : de la gamme, sinon du clavier.
pub fn nearest(pitch: f32, scale: Option<Scale>) -> f32 {
    let around = pitch.round() as i32;
    let allowed = (around - 7..=around + 7)
        .filter_map(|note| u8::try_from(note).ok())
        .filter(|note| *note <= 127 && scale.is_none_or(|scale| scale.contains(*note)));
    let gap = |note: &u8| (f32::from(*note) - pitch).abs();
    let best = allowed.min_by(|a, b| gap(a).total_cmp(&gap(b)));
    best.map_or(pitch, f32::from)
}

/// Amène une note vers la hauteur juste. `strength` : de 0 (rien) à 1 (exactement).
pub fn corrected(note: &TunedNote, scale: Option<Scale>, strength: f32) -> TunedNote {
    TunedNote {
        shift: (nearest(note.pitch, scale) - note.pitch) * strength,
        ..*note
    }
}

impl Clip {
    /// Partie du fichier qu'entend le clip.
    pub fn heard_range(&self) -> Range<f64> {
        let (a, b) = (self.source_at(self.start), self.source_at(self.end()));
        a.min(b)..a.max(b)
    }

    /// Remplace la correction de ces notes, sans toucher aux autres.
    pub fn tune(&mut self, notes: &[TunedNote]) {
        let free = |known: &TunedNote| {
            let apart = |note: &TunedNote| known.end <= note.start || known.start >= note.end;
            notes.iter().all(apart)
        };
        let mut kept: Vec<_> = self.stretch.tuning.notes().filter(free).collect();
        kept.extend_from_slice(notes);
        self.stretch.tuning = Tuning::new(&kept);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::harmony::Mode;
    use crate::project::tests::clip;
    use daw_io::frequency_of;

    /// Notes tenues à la suite : durée et hauteur.
    pub fn singing(notes: &[(f64, f64)]) -> Vec<f32> {
        let mut phase = 0.0_f64;
        let mut sound = Vec::new();
        for (seconds, pitch) in notes {
            for _ in 0..(seconds * 48_000.0) as usize {
                phase += frequency_of(*pitch) / 48_000.0;
                let turn = std::f64::consts::TAU * phase;
                let partials = (1..8).map(|rank| (turn * f64::from(rank)).sin() / f64::from(rank));
                sound.push((0.2 * partials.sum::<f64>()) as f32);
            }
        }
        sound
    }

    pub fn voice(notes: &[(f64, f64)]) -> Voice {
        let clip = AudioClip::mono(singing(notes));
        Voice::read(&clip, 48_000, &AtomicBool::new(false)).unwrap()
    }

    fn close(value: f64, expected: f64) {
        assert!((value - expected).abs() < 0.03, "{value} != {expected}");
    }

    const C_MAJOR: Option<Scale> = Some(Scale {
        root: 0,
        mode: Mode::Major,
    });

    #[test]
    fn the_nearest_right_note_follows_the_scale() {
        assert_eq!(nearest(61.2, None), 61.0);
        assert_eq!(nearest(61.2, C_MAJOR), 62.0);
        assert_eq!(nearest(60.9, C_MAJOR), 60.0);
        assert_eq!(nearest(-4.0, None), 0.0);
    }

    #[test]
    fn notes_are_corrected_one_by_one() {
        let voice = voice(&[(0.5, 59.7), (0.5, 62.3), (0.5, 64.1)]);
        let mut clip = clip(1, 2.0, 1.5);
        let notes =
            |clip: &Clip, cuts: &[f64]| voice.notes(&clip.stretch.tuning, cuts, clip.heard_range());
        let before = notes(&clip, &[]);
        assert_eq!(before.len(), 3, "{before:?}");
        clip.tune(&[corrected(&before[1], C_MAJOR, 1.0)]);
        let after = notes(&clip, &[]);
        close(f64::from(after[1].pitch + after[1].shift), 62.0);
        close(after[1].end, 1.0);
        assert_eq!((after[0], after[2]), (before[0], before[2]));
        assert_eq!(clip.stretch.tuning.notes().count(), 1);

        // Une moitié de note se corrige seule ; la remettre ne laisse pas de trace.
        let halves = notes(&clip, &[0.25]);
        assert_eq!(halves.len(), 4);
        let low = corrected(&halves[0], C_MAJOR, 0.5);
        clip.tune(&[low]);
        let halves = notes(&clip, &[]);
        assert_eq!(halves.len(), 4);
        close(f64::from(halves[0].shift), 0.15);
        close(halves[1].start, 0.25);
        let plain: Vec<_> = halves
            .iter()
            .map(|note| TunedNote {
                shift: 0.0,
                ..*note
            })
            .collect();
        clip.tune(&plain);
        assert!(clip.stretch.tuning.is_empty());

        // Un clip rogné ne montre que ses notes.
        (clip.offset, clip.length) = (1.1, 0.4);
        assert_eq!(notes(&clip, &[]).len(), 1);
    }
}

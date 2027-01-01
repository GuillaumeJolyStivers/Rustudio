//! Correction de la hauteur d'une voix, note par note. Lent : réservé aux threads de
//! travail.
//!
//! La voix est une suite d'impulsions presque identiques, une par période. Les rapprocher
//! la fait monter, les écarter la fait descendre, et chacune garde son timbre. Les notes
//! non corrigées sont recopiées échantillon par échantillon.

use std::collections::VecDeque;
use std::f64::consts::{FRAC_PI_2, PI};
use std::ops::Range;
use std::sync::Arc;

use crate::pitch::{PitchFinder, VOICE_RANGE, frequency_of, semitones_of};

/// Correction extrême, dans les deux sens, en demi-tons.
pub const MAX_TUNING: f32 = 12.0;
/// Notes plus longues traitées par morceaux : leur son attend en mémoire.
const MAX_NOTE_SECONDS: f64 = 30.0;
/// Écart à la hauteur mesurée que la stabilisation corrige au plus.
const MOST_STEADIED: f64 = 3.0;
/// Écart entre deux mesures de la hauteur.
const STEP_SECONDS: f64 = 0.005;
/// Fin de note où la voix rejoint la suite sans à-coup.
const LANDING_SECONDS: f64 = 0.06;
/// Points lus de chaque côté pour placer une impulsion entre deux échantillons.
const REACH: i64 = 12;

/// Note corrigée, en secondes dans le fichier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TunedNote {
    pub start: f64,
    pub end: f64,
    /// Hauteur chantée, en demi-tons.
    pub pitch: f32,
    /// Demi-tons ajoutés.
    pub shift: f32,
    /// De 0 (la voix garde ses mouvements) à 1 (hauteur fixe).
    pub steady: f32,
}

/// Notes corrigées d'un fichier, assez arrondies pour servir de clé : début et fin en
/// microsecondes, hauteur, correction et stabilité en centièmes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Tuning(Arc<[([u64; 2], [i32; 3])]>);

impl Tuning {
    /// Garde les notes qui changent quelque chose, dans l'ordre et sans recouvrement.
    pub fn new(notes: &[TunedNote]) -> Self {
        let round = |value: f32| (f64::from(value) * 100.0).round() as i32;
        let valid = |note: &&TunedNote| {
            [note.start, note.end].iter().all(|time| time.is_finite())
                && [note.pitch, note.shift, note.steady]
                    .iter()
                    .all(|value| value.is_finite())
        };
        let notes = notes.iter().filter(valid).map(|note| {
            let edges = [note.start, note.end].map(|time| (time.max(0.0) * 1.0e6).round() as u64);
            let shift = note.shift.clamp(-MAX_TUNING, MAX_TUNING);
            let steady = note.steady.clamp(0.0, 1.0);
            let pitch = note.pitch.clamp(0.0, 127.0);
            (edges, [pitch, shift, steady].map(round))
        });
        let mut kept: Vec<_> = notes
            .filter(|(edges, [_, shift, steady])| {
                edges[0] < edges[1] && (*shift != 0 || *steady != 0)
            })
            .collect();
        kept.sort_by_key(|(edges, _)| *edges);
        let mut last = 0;
        kept.retain_mut(|(edges, _)| {
            edges[0] = edges[0].max(last);
            let valid = edges[0] < edges[1];
            last = last.max(edges[1]);
            valid
        });
        Self(kept.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn notes(&self) -> impl DoubleEndedIterator<Item = TunedNote> {
        self.0.iter().map(|(edges, values)| {
            let [start, end] = edges.map(|time| time as f64 / 1.0e6);
            let [pitch, shift, steady] = values.map(|value| value as f32 / 100.0);
            TunedNote {
                start,
                end,
                pitch,
                shift,
                steady,
            }
        })
    }
}

/// Note à corriger, en échantillons.
struct Passage {
    range: Range<usize>,
    note: TunedNote,
}

/// Corrige un son reçu bloc par bloc, sans en changer la durée.
pub(crate) struct Corrector {
    sample_rate: u32,
    passages: VecDeque<Passage>,
    /// Son d'origine encore utile, à partir de l'échantillon `base`.
    input: Vec<Vec<f32>>,
    base: usize,
    /// Échantillons déjà rendus.
    sent: usize,
    /// Son lu autour d'une note.
    margin: usize,
}

impl Corrector {
    pub fn new(tuning: &Tuning, sample_rate: u32, channels: usize) -> Self {
        let rate = f64::from(sample_rate);
        let longest = (MAX_NOTE_SECONDS * rate) as usize;
        let mut passages = VecDeque::new();
        for note in tuning.notes() {
            let [start, end] = [note.start, note.end].map(|time| (time * rate).round() as usize);
            for from in (start..end).step_by(longest) {
                let range = from..(from + longest).min(end);
                passages.push_back(Passage { range, note });
            }
        }
        Self {
            sample_rate,
            passages,
            input: vec![Vec::new(); channels],
            base: 0,
            sent: 0,
            margin: (6.0 * rate / VOICE_RANGE.start) as usize,
        }
    }

    /// Reçoit un bloc par canal, et ajoute à `ready` ce qui est prêt.
    pub fn push(&mut self, channels: &[&[f32]], ready: &mut [Vec<f32>]) {
        for (input, channel) in self.input.iter_mut().zip(channels) {
            input.extend_from_slice(channel);
        }
        self.run(false, ready);
    }

    pub fn finish(&mut self, ready: &mut [Vec<f32>]) {
        self.run(true, ready);
    }

    fn run(&mut self, finished: bool, ready: &mut [Vec<f32>]) {
        let known = self.base + self.input.first().map_or(0, Vec::len);
        while let Some(passage) = self.passages.front() {
            let (start, end) = (passage.range.start, passage.range.end.min(known));
            let note = passage.note;
            if !finished && known < passage.range.end + self.margin {
                self.copy(start.min(known), ready);
                break;
            }
            if start < end {
                self.copy(start, ready);
                self.correct(start..end, &note, ready);
                self.sent = end;
            }
            self.passages.pop_front();
        }
        if self.passages.is_empty() {
            self.copy(known, ready);
        }
        let oldest = self.sent.saturating_sub(self.margin);
        let passed = oldest.saturating_sub(self.base);
        for input in &mut self.input {
            input.drain(..passed.min(input.len()));
        }
        self.base += passed;
    }

    /// Rend le son d'origine jusqu'à `end`.
    fn copy(&mut self, end: usize, ready: &mut [Vec<f32>]) {
        if end > self.sent {
            let range = self.sent - self.base..end - self.base;
            for (input, ready) in self.input.iter().zip(ready) {
                ready.extend_from_slice(&input[range.clone()]);
            }
            self.sent = end;
        }
    }

    fn correct(&self, range: Range<usize>, note: &TunedNote, ready: &mut [Vec<f32>]) {
        let start = range.start - self.base;
        let mono: Vec<f32> = (0..self.input[0].len())
            .map(|index| self.input.iter().map(|channel| channel[index]).sum())
            .collect();
        let local = start..range.end - self.base;
        let pulses = Contour::read(&mono, local.clone(), note, self.sample_rate)
            .map(|contour| contour.pulses(&mono, local.clone()))
            .unwrap_or_default();
        let grains = grains(&pulses, self.sample_rate);
        for (input, ready) in self.input.iter().zip(ready) {
            let from = ready.len();
            ready.extend_from_slice(&input[local.clone()]);
            let (Some(first), Some(last)) = (pulses.first(), pulses.last()) else {
                continue;
            };
            let replaced = first.at.ceil() as usize..last.at.floor() as usize + 1;
            let replaced = replaced.start.max(local.start)..replaced.end.min(local.end);
            let output = &mut ready[from + replaced.start - start..from + replaced.end - start];
            output.fill(0.0);
            for grain in &grains {
                grain.add(input, output, replaced.start as i64);
            }
        }
    }
}

/// Impulsion de la voix d'origine.
struct Pulse {
    /// En échantillons.
    at: f64,
    period: f64,
    /// Rapport voulu des fréquences, jusqu'à la suivante.
    ratio: f64,
}

/// Période et correction au fil d'une note, à intervalles réguliers.
struct Contour {
    from: usize,
    step: f64,
    periods: Vec<f64>,
    ratios: Vec<f64>,
}

impl Contour {
    /// Rien si la note n'a pas de hauteur.
    fn read(sound: &[f32], range: Range<usize>, note: &TunedNote, rate: u32) -> Option<Self> {
        // La hauteur est déjà connue, à peu près : pas d'erreur d'octave.
        let near = [-6.0, 6.0].map(|gap| frequency_of(f64::from(note.pitch) + gap));
        let mut finder = PitchFinder::new(rate, near[0]..near[1]);
        let span = finder.span();
        let rate = f64::from(rate);
        let step = STEP_SECONDS * rate;
        let count = (range.len() as f64 / step) as usize + 1;
        let mut window = vec![0.0; span];
        let mut found: Vec<Option<f64>> = Vec::with_capacity(count);
        for index in 0..count {
            let center = range.start + (index as f64 * step) as usize;
            for (offset, sample) in window.iter_mut().enumerate() {
                let at = (center + offset).checked_sub(span / 2);
                *sample = at.and_then(|at| sound.get(at)).copied().unwrap_or(0.0);
            }
            found.push(finder.period(&window));
        }
        // Une consonne prend la période de la voyelle voisine.
        let mut last = *found.iter().flatten().next()?;
        let periods: Vec<f64> = found
            .iter()
            .map(|period| {
                last = period.unwrap_or(last);
                last
            })
            .collect();
        let ratios = periods.iter().map(|period| {
            let drift = f64::from(note.pitch) - semitones_of(rate / period);
            let drift = drift.clamp(-MOST_STEADIED, MOST_STEADIED);
            let shift = f64::from(note.shift) + f64::from(note.steady) * drift;
            (shift / 12.0).exp2()
        });
        Some(Self {
            from: range.start,
            step,
            ratios: ratios.collect(),
            periods,
        })
    }

    fn at(&self, values: &[f64], position: f64) -> f64 {
        let place = ((position - self.from as f64) / self.step).max(0.0);
        let index = (place as usize).min(values.len() - 1);
        let next = (index + 1).min(values.len() - 1);
        let part = (place - index as f64).min(1.0);
        values[index] + (values[next] - values[index]) * part
    }

    /// Suit les impulsions d'une période à l'autre.
    fn pulses(&self, sound: &[f32], range: Range<usize>) -> Vec<Pulse> {
        let pulse = |at: f64| Pulse {
            at,
            period: self.at(&self.periods, at),
            ratio: self.at(&self.ratios, at),
        };
        let opening = range.start..(range.start + self.periods[0] as usize).min(range.end);
        let Some(first) = opening.max_by(|a, b| sound[*a].abs().total_cmp(&sound[*b].abs())) else {
            return Vec::new();
        };
        let mut pulses = vec![pulse(first as f64)];
        while let Some(last) = pulses.last() {
            let next = last.at + following(sound, last.at, last.period);
            if next > (range.end - 1) as f64 {
                break;
            }
            pulses.push(pulse(next));
        }
        if pulses.len() < 3 {
            pulses.clear();
        }
        pulses
    }
}

/// Distance jusqu'à l'impulsion suivante : là où le son ressemble le plus à lui-même.
fn following(sound: &[f32], at: f64, period: f64) -> f64 {
    let half = (0.75 * period) as i64;
    let reach = (0.1 * period).ceil().max(2.0) as i64;
    let center = at.round() as i64;
    let get = |index: i64| {
        let sample = usize::try_from(index).ok().and_then(|at| sound.get(at));
        f64::from(sample.copied().unwrap_or(0.0))
    };
    let likeness = |lag: i64| {
        let (mut product, mut energy) = (0.0, 1.0e-12);
        for offset in -half..=half {
            let (near, far) = (get(center + offset), get(center + offset + lag));
            product += near * far;
            energy += near * near + far * far;
        }
        2.0 * product / energy
    };
    let guess = period.round() as i64;
    let lags = guess - reach - 1..=guess + reach + 1;
    let values: Vec<f64> = lags.clone().map(likeness).collect();
    let peak = (1..values.len() - 1).max_by(|a, b| values[*a].total_cmp(&values[*b]));
    let Some(peak) = peak.filter(|peak| values[*peak] > 0.3) else {
        return period;
    };
    let [before, top, after] = [values[peak - 1], values[peak], values[peak + 1]];
    let bend = before - 2.0 * top + after;
    let shift = if bend < 0.0 {
        (0.5 * (before - after) / bend).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (lags.start() + peak as i64) as f64 + shift
}

/// Impulsion posée à sa nouvelle place.
struct Grain {
    at: f64,
    /// Impulsion d'origine.
    source: f64,
    /// Étendue de chaque côté.
    before: f64,
    after: f64,
}

/// Nouvelles places des impulsions. La première et la dernière ne bougent pas : la voix
/// se raccorde à ce qui l'entoure.
fn grains(pulses: &[Pulse], sample_rate: u32) -> Vec<Grain> {
    let Some(last) = pulses.last() else {
        return Vec::new();
    };
    // Périodes voulues depuis le début, à chaque impulsion.
    let mut turns = vec![0.0];
    for pulse in &pulses[..pulses.len() - 1] {
        turns.push(turns[turns.len() - 1] + pulse.ratio);
    }
    let total = turns[turns.len() - 1];
    let count = total.round().max(1.0);
    // Il en faut un nombre entier : la fin de la note absorbe la différence.
    let length = last.at - pulses[0].at;
    let landing = (LANDING_SECONDS * f64::from(sample_rate)).min(length / 3.0);
    let opening = last.at - landing;
    for (turn, pulse) in turns.iter_mut().zip(pulses) {
        let progress = ((pulse.at - opening) / landing).clamp(0.0, 1.0);
        let eased = progress * progress * (3.0 - 2.0 * progress);
        *turn += (count - total) * eased;
    }
    let mut index = 0;
    let mut places = Vec::with_capacity(count as usize + 1);
    for turn in 0..=count as usize {
        let turn = turn as f64;
        while index + 2 < turns.len() && turns[index + 1] <= turn {
            index += 1;
        }
        let gap = (turns[index + 1] - turns[index]).max(1.0e-9);
        let part = ((turn - turns[index]) / gap).clamp(0.0, 1.0);
        let (from, to) = (&pulses[index], &pulses[index + 1]);
        let source = if part < 0.5 { from } else { to };
        places.push((from.at + (to.at - from.at) * part, source));
    }
    let gap = |index: usize| places[index + 1].0 - places[index].0;
    let place = |(index, (at, source)): (usize, &(f64, &Pulse))| Grain {
        at: *at,
        source: source.at,
        before: index.checked_sub(1).map_or(0.0, gap).min(source.period),
        after: if index + 1 < places.len() {
            gap(index).min(source.period)
        } else {
            0.0
        },
    };
    places.iter().enumerate().map(place).collect()
}

impl Grain {
    /// Ajoute l'impulsion à `output`, qui commence à l'échantillon `start`.
    fn add(&self, input: &[f32], output: &mut [f32], start: i64) {
        let moved = self.source - self.at;
        let whole = moved.floor();
        let weights = between(moved - whole);
        let from = ((self.at - self.before).ceil() as i64).max(start);
        let to = ((self.at + self.after).floor() as i64).min(start + output.len() as i64 - 1);
        for index in from..=to {
            let distance = index as f64 - self.at;
            let side = if distance < 0.0 {
                self.before
            } else {
                self.after
            };
            let fade = if side > 0.0 {
                (FRAC_PI_2 * (distance / side).abs().min(1.0)).cos().powi(2)
            } else {
                1.0
            };
            let center = index + whole as i64;
            let read = weights
                .iter()
                .zip(center - REACH + 1..)
                .map(|(weight, at)| {
                    let sample = usize::try_from(at).ok().and_then(|at| input.get(at));
                    weight * f64::from(sample.copied().unwrap_or(0.0))
                });
            output[(index - start) as usize] += (fade * read.sum::<f64>()) as f32;
        }
    }
}

/// Poids des échantillons voisins pour lire à `part` après le premier du milieu.
fn between(part: f64) -> [f64; 2 * REACH as usize] {
    let mut weights = std::array::from_fn(|index| {
        let distance = index as f64 - (REACH - 1) as f64 - part;
        if distance.abs() < 1.0e-9 {
            return 1.0;
        }
        let window = (FRAC_PI_2 * distance / REACH as f64).cos().powi(2);
        (PI * distance).sin() / (PI * distance) * window
    });
    let sum: f64 = weights.iter().sum();
    weights.iter_mut().for_each(|weight| *weight /= sum);
    weights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch::tests::{RATE, read, sing};

    fn note(start: f64, end: f64, pitch: f32, shift: f32, steady: f32) -> TunedNote {
        TunedNote {
            start,
            end,
            pitch,
            shift,
            steady,
        }
    }

    fn correct(channels: &[Vec<f32>], notes: &[TunedNote], block: usize) -> Vec<Vec<f32>> {
        let mut corrector = Corrector::new(&Tuning::new(notes), RATE, channels.len());
        let mut ready = vec![Vec::new(); channels.len()];
        for from in (0..channels[0].len()).step_by(block) {
            let to = (from + block).min(channels[0].len());
            let blocks: Vec<_> = channels.iter().map(|channel| &channel[from..to]).collect();
            corrector.push(&blocks, &mut ready);
        }
        corrector.finish(&mut ready);
        ready
    }

    /// Trois notes liées ; celle du milieu est fausse de 40 centièmes, avec un vibrato.
    fn phrase() -> Vec<f32> {
        sing(1.8, |time| match time {
            t if t < 0.6 => 57.0,
            t if t < 1.2 => 58.6 + 0.3 * ((t - 0.6) * 35.0).sin(),
            _ => 62.0,
        })
    }

    fn pitches(sound: &[f32], range: Range<usize>) -> Vec<f32> {
        let track = read(sound);
        track.values[range]
            .iter()
            .map(|value| value.unwrap())
            .collect()
    }

    #[test]
    fn a_wrong_note_is_corrected_and_the_others_are_untouched() {
        let sound = phrase();
        let result = &correct(
            std::slice::from_ref(&sound),
            &[note(0.6, 1.2, 58.6, 0.4, 0.0)],
            1_000,
        )[0];
        assert_eq!(result.len(), sound.len());
        let edges = [0.6, 1.2].map(|time| (time * f64::from(RATE)) as usize);
        assert_eq!(result[..edges[0]], sound[..edges[0]]);
        assert_eq!(result[edges[1]..], sound[edges[1]..]);
        // Le vibrato reste, 40 centièmes plus haut.
        let (before, after) = (pitches(&sound, 66..112), pitches(result, 66..112));
        for (before, after) in before.iter().zip(&after) {
            assert!((after - before - 0.4).abs() < 0.06, "{before} -> {after}");
        }
        let steepest = |sound: &[f32]| {
            let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0.0, f32::max)
        };
        assert!(steepest(result) < 1.1 * steepest(&sound));
    }

    #[test]
    fn a_note_can_be_held_steady() {
        let result = &correct(&[phrase()], &[note(0.6, 1.2, 58.6, 0.4, 1.0)], 5_000)[0];
        for pitch in pitches(result, 66..112) {
            assert!((pitch - 59.0).abs() < 0.05, "{pitch}");
        }
    }

    #[test]
    fn the_timbre_and_the_level_stay() {
        use realfft::RealFftPlanner;

        let sound = sing(1.0, |_| 50.0);
        let result = &correct(
            std::slice::from_ref(&sound),
            &[note(0.0, 1.0, 50.0, 5.0, 0.0)],
            48_000,
        )[0];
        let level = |sound: &[f32]| {
            (sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32).sqrt()
        };
        let middle = 8_000..40_000;
        let change = level(&result[middle.clone()]) / level(&sound[middle]);
        assert!((0.8..1.3).contains(&change), "{change}");
        // Les résonances de la voyelle restent autour de 700 Hz.
        let transform = RealFftPlanner::<f32>::new().plan_fft_forward(32_768);
        let mut input = result[7_000..7_000 + 32_768].to_vec();
        let mut spectrum = transform.make_output_vec();
        transform.process(&mut input, &mut spectrum).unwrap();
        let loudest = spectrum.iter().enumerate();
        let loudest = loudest.max_by(|a, b| a.1.norm().total_cmp(&b.1.norm()));
        let loudest = loudest.unwrap().0 as f32 * RATE as f32 / 32_768.0;
        assert!((560.0..840.0).contains(&loudest), "{loudest} Hz");
    }

    #[test]
    fn the_result_does_not_depend_on_the_blocks_and_keeps_both_channels() {
        let left = phrase();
        let right: Vec<f32> = left.iter().map(|sample| 0.5 * sample).collect();
        let notes = [
            note(0.1, 0.6, 57.0, -1.0, 0.3),
            note(0.6, 1.2, 58.6, 0.4, 0.0),
            // Une note enregistrée qui dépasse la fin du fichier.
            note(1.3, 9.0, 62.0, 2.0, 0.0),
        ];
        let channels = [left, right];
        let whole = correct(&channels, &notes, 1_000_000);
        assert_eq!(whole, correct(&channels, &notes, 700));
        for (left, right) in whole[0].iter().zip(&whole[1]) {
            assert!((0.5 * left - right).abs() < 1.0e-6);
        }
        assert!((pitches(&whole[0], 30..40)[0] - 56.0).abs() < 0.05);
        assert!((pitches(&whole[0], 140..160)[0] - 64.0).abs() < 0.05);
    }

    #[test]
    fn a_breath_marked_as_a_note_is_left_alone() {
        let silence = vec![0.0; 48_000];
        let notes = [
            note(0.2, 0.8, 60.0, 1.0, 0.0),
            note(3.0, 4.0, 60.0, 1.0, 0.0),
        ];
        assert_eq!(
            correct(std::slice::from_ref(&silence), &notes, 480)[0],
            silence
        );
    }

    #[test]
    fn only_useful_notes_are_kept_in_order() {
        let tuning = Tuning::new(&[
            note(1.0, 2.0, 60.0, 1.0, 0.0),
            note(0.0, 1.2, 62.0, 0.0, 0.5),
            note(3.0, 4.0, 60.0, 0.0, 0.0),
            note(5.0, 4.0, 60.0, 1.0, 0.0),
            note(f64::NAN, 4.0, 60.0, 1.0, 0.0),
            note(6.0, 7.0, 60.0, 90.0, 9.0),
        ]);
        let notes: Vec<_> = tuning.notes().collect();
        let wanted = [
            note(0.0, 1.2, 62.0, 0.0, 0.5),
            note(1.2, 2.0, 60.0, 1.0, 0.0),
            note(6.0, 7.0, 60.0, MAX_TUNING, 1.0),
        ];
        assert_eq!(notes, wanted);
        assert_eq!(Tuning::new(&notes), tuning);
    }
}

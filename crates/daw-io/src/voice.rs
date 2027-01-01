//! Découpe d'une voix en notes, d'après sa hauteur au fil du temps.

use crate::pitch::PitchTrack;

/// Hauteurs essayées pour chaque note, en demi-tons.
const LEVEL: f32 = 0.5;
/// Écart compté au plus pour une mesure : un glissé ne pèse pas plus.
const MOST: f32 = 2.0;
/// Coût d'un changement de note, en demi-tons fois mesures. Un vibrato d'un demi-ton n'en
/// vaut pas la peine.
const CHANGE: f32 = 8.0;
/// Trou toléré dans une note : une consonne brève.
const GAP: usize = 2;
const SHORTEST_SECONDS: f64 = 0.06;

/// Note chantée, en secondes dans le son.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SungNote {
    pub start: f64,
    pub end: f64,
    /// Hauteur moyenne, en demi-tons.
    pub pitch: f32,
}

/// Notes d'une voix, dans l'ordre et sans recouvrement.
pub fn sung_notes(track: &PitchTrack) -> Vec<SungNote> {
    let shortest = (SHORTEST_SECONDS / track.step.max(1.0e-3)).ceil() as usize;
    let mut notes = Vec::new();
    for (from, values) in phrases(&track.values) {
        let mut parts = split(&values);
        merge(&mut parts, &values, shortest);
        for (start, end) in parts {
            if end - start >= shortest {
                notes.push(SungNote {
                    start: (from + start) as f64 * track.step,
                    end: (from + end) as f64 * track.step,
                    pitch: center(&values[start..end]),
                });
            }
        }
    }
    notes
}

/// Passages chantés sans interruption, et leur début. Les petits trous sont comblés.
fn phrases(values: &[Option<f32>]) -> Vec<(usize, Vec<f32>)> {
    let mut found: Vec<(usize, Vec<f32>)> = Vec::new();
    for (index, value) in values.iter().enumerate() {
        let Some(value) = *value else {
            continue;
        };
        match found.last_mut() {
            Some((from, phrase)) if index - (*from + phrase.len()) <= GAP => {
                let missing = index - (*from + phrase.len());
                let last = phrase.last().copied().unwrap_or(value);
                phrase.extend(
                    (1..=missing)
                        .map(|step| last + (value - last) * step as f32 / (missing + 1) as f32),
                );
                phrase.push(value);
            }
            _ => found.push((index, vec![value])),
        }
    }
    found
}

/// Suite de paliers qui s'écarte le moins de la voix, avec le moins de changements.
fn split(values: &[f32]) -> Vec<(usize, usize)> {
    let lowest = values.iter().copied().fold(f32::INFINITY, f32::min);
    let highest = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let count = ((highest - lowest) / LEVEL).ceil() as usize + 1;
    let mut costs = vec![0.0_f32; count];
    // Palier d'où vient chaque palier, mesure par mesure.
    let mut origins: Vec<Vec<u16>> = Vec::with_capacity(values.len());
    let cheapest = |costs: &[f32]| {
        let best = costs.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1));
        best.map_or((0, 0.0), |(level, cost)| (level, *cost))
    };
    for value in values {
        let (best, base) = cheapest(&costs);
        let mut origin = Vec::with_capacity(count);
        for (level, cost) in costs.iter_mut().enumerate() {
            let stays = *cost <= base + CHANGE;
            origin.push(if stays { level } else { best } as u16);
            let gap = (value - (lowest + level as f32 * LEVEL)).abs();
            *cost = cost.min(base + CHANGE) - base + gap.min(MOST);
        }
        origins.push(origin);
    }
    let mut level = cheapest(&costs).0;
    let (mut parts, mut end) = (Vec::new(), values.len());
    for (index, origin) in origins.iter().enumerate().rev() {
        let from = usize::from(origin[level]);
        if from != level && index > 0 {
            parts.push((index, end));
            end = index;
        }
        level = from;
    }
    parts.push((0, end));
    parts.reverse();
    parts
}

/// Réunit les voisins de même hauteur, et rend à sa voisine une note trop courte.
fn merge(parts: &mut Vec<(usize, usize)>, values: &[f32], shortest: usize) {
    loop {
        let centers: Vec<f32> = parts
            .iter()
            .map(|(start, end)| center(&values[*start..*end]))
            .collect();
        let gaps = centers.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        let is_short = |index: usize| parts[index].1 - parts[index].0 < shortest;
        let joined = gaps
            .enumerate()
            .filter(|(index, gap)| *gap < 0.6 || is_short(*index) || is_short(index + 1))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((index, _)) = joined else {
            return;
        };
        parts[index].1 = parts[index + 1].1;
        parts.remove(index + 1);
    }
}

/// Hauteur du milieu de la note : son attaque et sa fin glissent souvent.
fn center(values: &[f32]) -> f32 {
    let edge = values.len() / 6;
    let mut middle = values[edge..values.len() - edge].to_vec();
    middle.sort_by(f32::total_cmp);
    let kept = middle.len() / 4;
    let kept = &middle[kept..middle.len() - kept];
    kept.iter().sum::<f32>() / kept.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch::tests::{read, sing};

    #[test]
    fn a_phrase_is_cut_into_its_notes() {
        // Trois notes liées, un vibrato sur la dernière, un silence, puis une autre.
        let pitch = |time: f64| match time {
            t if t < 0.5 => 57.2,
            t if t < 0.56 => 57.2 + (t - 0.5) / 0.06 * 1.9,
            t if t < 1.0 => 59.1,
            t => 62.0 + 0.5 * ((t - 1.0) * 36.0).sin(),
        };
        let mut sound = sing(2.0, pitch);
        sound.extend([0.0; 9_600]);
        sound.extend(sing(0.4, |_| 62.0));
        let notes = sung_notes(&read(&sound));
        let wanted = [
            (0.0, 0.53, 57.2),
            (0.53, 1.0, 59.1),
            (1.0, 2.0, 62.0),
            (2.2, 2.6, 62.0),
        ];
        assert_eq!(notes.len(), wanted.len(), "{notes:?}");
        for (note, (start, end, pitch)) in notes.iter().zip(wanted) {
            assert!((note.start - start).abs() < 0.03, "{note:?}");
            assert!((note.end - end).abs() < 0.03, "{note:?}");
            assert!((note.pitch - pitch).abs() < 0.12, "{note:?}");
        }
    }

    #[test]
    fn a_slow_drift_stays_one_note() {
        let notes = sung_notes(&read(&sing(1.5, |time| 60.0 + 0.3 * time)));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(sung_notes(&PitchTrack::default()).is_empty());
    }
}

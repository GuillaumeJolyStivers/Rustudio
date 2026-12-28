//! Correspondance entre les secondes et les mesures, avec des changements de tempo et
//! de mesure. Les positions musicales se comptent en noires depuis le début du projet.

use serde::{Deserialize, Serialize};

pub const DEFAULT_TEMPO: f32 = 120.0;
pub const MIN_TEMPO: f32 = 20.0;
pub const MAX_TEMPO: f32 = 400.0;
/// Bien au-delà d'un ralenti écrit note à note.
pub const MAX_TEMPO_MARKS: usize = 10_000;

const MAX_BEATS: u8 = 32;
const MAX_UNIT: u8 = 32;
/// Écart entre deux positions confondues, en noires.
const SAME: f64 = 1.0e-6;
/// Tolérance d'arrondi en nombre de pas de grille.
const ROUNDING: f64 = 1.0e-9;
/// Un échantillon s'arrondit au plus proche : une position lue peut précéder de peu
/// le temps qu'elle désigne.
const FRAME_SECONDS: f64 = 2.0e-5;

/// Nombre de temps par mesure et valeur d'un temps : 6/8 fait six croches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub beats: u8,
    pub unit: u8,
}

impl Default for Signature {
    fn default() -> Self {
        Self { beats: 4, unit: 4 }
    }
}

impl Signature {
    pub fn is_valid(self) -> bool {
        (1..=MAX_BEATS).contains(&self.beats)
            && (1..=MAX_UNIT).contains(&self.unit)
            && self.unit.is_power_of_two()
    }

    /// Durée d'un temps, en noires.
    pub fn beat(self) -> f64 {
        4.0 / f64::from(self.unit)
    }

    /// Durée d'une mesure, en noires.
    pub fn bar(self) -> f64 {
        f64::from(self.beats) * self.beat()
    }
}

/// Changement en cours de route. Ce qui est absent ne change pas. Une nouvelle mesure
/// commence là où sa durée change, même au milieu de la précédente.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TempoMark {
    /// En noires depuis le début du projet.
    pub position: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
}

impl TempoMark {
    /// Trie, réunit ce qui tombe au même endroit et écarte ce qui n'a pas de sens.
    pub fn normalize(marks: &mut Vec<TempoMark>) {
        for mark in marks.iter_mut() {
            mark.tempo = mark.tempo.filter(|tempo| tempo.is_finite());
            mark.tempo = mark.tempo.map(|tempo| tempo.clamp(MIN_TEMPO, MAX_TEMPO));
            mark.signature = mark.signature.filter(|signature| signature.is_valid());
        }
        marks.retain(|mark| {
            mark.position.is_finite()
                && mark.position > SAME
                && (mark.tempo.is_some() || mark.signature.is_some())
        });
        marks.sort_by(|a, b| a.position.total_cmp(&b.position));
        marks.dedup_by(|later, kept| {
            let same = later.position - kept.position <= SAME;
            if same {
                kept.tempo = later.tempo.or(kept.tempo);
                kept.signature = later.signature.or(kept.signature);
            }
            same
        });
        marks.truncate(MAX_TEMPO_MARKS);
    }

    pub fn is_at(&self, position: f64) -> bool {
        (self.position - position).abs() <= SAME
    }
}

/// Position musicale, numérotée à partir de 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MusicalPosition {
    pub bar: u64,
    pub beat: u64,
}

/// Partie du projet où tempo et mesure sont constants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Section {
    /// Début, en noires.
    pub start: f64,
    /// Début, en secondes.
    pub seconds: f64,
    pub tempo: f32,
    pub signature: Signature,
    /// Début d'une mesure à partir duquel compter les autres, en noires. Peut
    /// précéder la section.
    bar_start: f64,
    /// Numéro de cette mesure, à partir de 0.
    bar: u64,
    /// Où les mesures repartent ensuite, en noires.
    restart: f64,
}

impl Section {
    fn quarter(&self) -> f64 {
        60.0 / f64::from(self.tempo)
    }

    /// Durée d'un temps, en secondes.
    pub fn beat_seconds(&self) -> f64 {
        self.signature.beat() * self.quarter()
    }

    fn to_seconds(self, quarters: f64) -> f64 {
        self.seconds + (quarters - self.start) * 60.0 / f64::from(self.tempo)
    }

    fn to_quarters(self, seconds: f64) -> f64 {
        self.start + (seconds - self.seconds) * f64::from(self.tempo) / 60.0
    }

    pub(crate) fn quarters_at(&self, position: u64, sample_rate: f64) -> f64 {
        self.to_quarters(position as f64 / sample_rate)
    }

    /// Début de la mesure en cours, en noires, et son numéro à partir de 0.
    pub fn bar_at(&self, quarters: f64) -> (f64, u64) {
        let bar = self.signature.bar();
        let passed = ((quarters - self.bar_start) / bar + ROUNDING)
            .floor()
            .max(0.0);
        (self.bar_start + passed * bar, self.bar + passed as u64)
    }

    /// Premier temps à partir de l'échantillon `position`, comme si la section
    /// durait toujours, et vrai s'il commence une mesure.
    pub(crate) fn next_beat(&self, position: u64, sample_rate: f64) -> (u64, bool) {
        let beat = self.signature.beat();
        let frame = |index: f64| {
            let ahead = self.bar_start + index * beat - self.start;
            // Exactement sur le changement : au même échantillon que lui.
            let ahead = if ahead.abs() <= SAME { 0.0 } else { ahead };
            let seconds = self.seconds + ahead * 60.0 / f64::from(self.tempo);
            (seconds * sample_rate).round().max(0.0) as u64
        };
        let quarters = self.to_quarters(position as f64 / sample_rate);
        let mut index = ((quarters - self.bar_start) / beat).floor().max(0.0);
        // Un pas suffit ; deux couvrent les arrondis.
        for _ in 0..2 {
            if frame(index) < position {
                index += 1.0;
            }
        }
        let is_bar = (index as u64).is_multiple_of(u64::from(self.signature.beats));
        (frame(index), is_bar)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LineKind {
    /// Plus fin qu'un temps.
    Step,
    Beat,
    Bar,
}

/// Trait de la grille.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridLine {
    pub seconds: f64,
    pub kind: LineKind,
    /// Mesure en cours, à partir de 1.
    pub bar: u64,
}

/// Tempo et mesure de tout le projet. Immuable : le moteur en reçoit une copie.
#[derive(Debug, Clone, PartialEq)]
pub struct TempoMap {
    /// Jamais vide ; la première commence à 0.
    sections: Vec<Section>,
}

impl Default for TempoMap {
    fn default() -> Self {
        Self::constant(DEFAULT_TEMPO)
    }
}

impl TempoMap {
    /// `marks` dans l'ordre, tel que le laisse [`TempoMark::normalize`].
    pub fn new(tempo: f32, signature: Signature, marks: &[TempoMark]) -> Self {
        let sane = |tempo: f32| {
            if tempo.is_finite() {
                tempo.clamp(MIN_TEMPO, MAX_TEMPO)
            } else {
                DEFAULT_TEMPO
            }
        };
        let signature = Some(signature).filter(|signature| signature.is_valid());
        let mut last = Section {
            start: 0.0,
            seconds: 0.0,
            tempo: sane(tempo),
            signature: signature.unwrap_or_default(),
            bar_start: 0.0,
            bar: 0,
            restart: f64::INFINITY,
        };
        let mut sections = Vec::with_capacity(marks.len() + 1);
        sections.push(last);
        for mark in marks {
            let tempo = mark.tempo.map_or(last.tempo, sane);
            let signature = mark.signature.filter(|signature| signature.is_valid());
            let signature = signature.unwrap_or(last.signature);
            let changes = tempo != last.tempo || signature != last.signature;
            if !changes || !mark.position.is_finite() || mark.position <= last.start {
                continue;
            }
            let mut next = Section {
                start: mark.position,
                seconds: last.to_seconds(mark.position),
                tempo,
                signature,
                ..last
            };
            if signature != last.signature {
                // Une mesure entamée compte pour une.
                let bars = (mark.position - last.bar_start) / last.signature.bar();
                next.bar = last.bar + (bars - SAME).ceil().max(0.0) as u64;
                next.bar_start = mark.position;
                for section in sections.iter_mut().rev() {
                    if section.restart.is_finite() {
                        break;
                    }
                    section.restart = mark.position;
                }
            }
            sections.push(next);
            last = next;
        }
        Self { sections }
    }

    pub fn constant(tempo: f32) -> Self {
        Self::new(tempo, Signature::default(), &[])
    }

    /// Vrai si le tempo ne change jamais.
    pub fn is_steady(&self) -> bool {
        self.sections
            .iter()
            .all(|section| section.tempo == self.sections[0].tempo)
    }

    /// Rang de la dernière section commencée.
    fn find(&self, started: impl Fn(&Section) -> bool) -> usize {
        self.sections.partition_point(started).saturating_sub(1)
    }

    /// Section entendue à `seconds`.
    pub fn at(&self, seconds: f64) -> &Section {
        &self.sections[self.find(|section| section.seconds <= seconds + FRAME_SECONDS)]
    }

    /// Section à une position en noires.
    pub fn section(&self, quarters: f64) -> &Section {
        &self.sections[self.find(|section| section.start <= quarters + SAME)]
    }

    /// Section de l'échantillon `position`, et premier échantillon de la suivante.
    pub(crate) fn at_frame(&self, position: u64, sample_rate: f64) -> (&Section, Option<u64>) {
        let frame = |section: &Section| (section.seconds * sample_rate).round() as u64;
        let index = self.find(|section| frame(section) <= position);
        let next = self.sections.get(index + 1).map(frame);
        (&self.sections[index], next)
    }

    /// Avant le début du projet, le premier tempo se prolonge.
    pub fn quarters(&self, seconds: f64) -> f64 {
        let index = self.find(|section| section.seconds <= seconds);
        self.sections[index].to_quarters(seconds)
    }

    pub fn seconds(&self, quarters: f64) -> f64 {
        let index = self.find(|section| section.start <= quarters);
        self.sections[index].to_seconds(quarters)
    }

    pub fn position(&self, seconds: f64) -> MusicalPosition {
        let quarters = self.quarters(seconds.max(0.0) + FRAME_SECONDS);
        let section = self.section(quarters);
        let (start, bar) = section.bar_at(quarters);
        MusicalPosition {
            bar: bar + 1,
            beat: ((quarters - start) / section.signature.beat()) as u64 + 1,
        }
    }

    /// Pas de grille autour d'une position, en noires. Les pas se comptent depuis le
    /// début de chaque mesure, qui en est toujours un.
    pub fn around(&self, quarters: f64, step: f64) -> (f64, f64) {
        let quarters = quarters.max(0.0);
        let section = self.section(quarters);
        let (start, _) = section.bar_at(quarters);
        let end = (start + section.signature.bar()).min(section.restart);
        if step >= end - start {
            return (start, end);
        }
        let before = start + ((quarters - start) / step + ROUNDING).floor().max(0.0) * step;
        // Un reste de pas infime ne compte pas.
        let after = if end - before - step < SAME {
            end
        } else {
            before + step
        };
        (before, after)
    }

    /// Mesure autour d'une position, en noires.
    pub fn bar(&self, quarters: f64) -> (f64, f64) {
        self.around(quarters, f64::INFINITY)
    }

    /// Pas de grille le plus proche, en secondes. `step` en noires ; sans pas, le
    /// temps.
    pub fn snap(&self, seconds: f64, step: Option<f64>) -> f64 {
        let quarters = self.quarters(seconds);
        self.seconds(self.nearest(quarters, step))
    }

    /// Pas de grille le plus proche, en noires.
    pub fn nearest(&self, quarters: f64, step: Option<f64>) -> f64 {
        let step = step.unwrap_or_else(|| self.section(quarters).signature.beat());
        let (before, after) = self.around(quarters, step);
        if quarters - before < after - quarters {
            before
        } else {
            after
        }
    }

    /// Début de la mesure qui contient `seconds`.
    pub fn bar_before(&self, seconds: f64) -> f64 {
        self.seconds(self.bar(self.quarters(seconds) + SAME).0)
    }

    /// Fin de la mesure qui contient `seconds`, ou `seconds` s'il en finit une.
    pub fn bar_after(&self, seconds: f64) -> f64 {
        let quarters = self.quarters(seconds);
        let (before, after) = self.bar(quarters);
        self.seconds(if quarters - before < SAME {
            before
        } else {
            after
        })
    }

    /// Fin de la `count`-ième mesure depuis celle qui commence à `seconds`.
    pub fn bars_later(&self, seconds: f64, count: usize) -> f64 {
        let mut quarters = self.quarters(seconds);
        for _ in 0..count {
            quarters = self.bar(quarters + SAME).1;
        }
        self.seconds(quarters)
    }

    /// Traits de la grille entre deux instants, espacés d'au moins `gap` secondes :
    /// d'abord tous les pas de `step` noires, puis les temps, les mesures, et une
    /// mesure sur 2, 4, 8…
    pub fn grid(&self, from: f64, to: f64, step: Option<f64>, gap: f64) -> Vec<GridLine> {
        let mut lines = Vec::new();
        let from = from.max(0.0);
        let first = self.find(|section| section.seconds <= from);
        for (index, section) in self.sections.iter().enumerate().skip(first) {
            if section.seconds > to {
                break;
            }
            let next = self.sections.get(index + 1);
            let end = next.map_or(f64::INFINITY, |next| next.start - SAME);
            let begin = section.to_quarters(from).max(section.start) - SAME;
            let last = section.to_quarters(to);
            let (beat, bar) = (section.signature.beat(), section.signature.bar());
            let quarter = section.quarter();
            let fits = |step: &f64| *step * quarter >= gap;
            let fine = step
                .into_iter()
                .chain(
                    [beat]
                        .into_iter()
                        .filter(|beat| step.is_none_or(|step| step < *beat)),
                )
                .find(fits);
            let (mut start, mut number) = section.bar_at(begin.max(0.0));
            let mut every = 1_u64;
            if fine.is_none() {
                while bar * quarter * (every as f64) < gap {
                    every *= 2;
                }
                let late = number % every;
                if late > 0 {
                    number += every - late;
                    start += (every - late) as f64 * bar;
                }
            }
            while start <= last && start < end {
                let line = |quarters: f64, kind| GridLine {
                    seconds: section.to_seconds(quarters),
                    kind,
                    bar: number + 1,
                };
                if start >= begin {
                    lines.push(line(start, LineKind::Bar));
                }
                if let Some(step) = fine {
                    let count = ((bar - SAME) / step).floor() as u64;
                    for index in 1..=count {
                        let ahead = index as f64 * step;
                        let place = start + ahead;
                        if place > last || place >= end {
                            break;
                        }
                        let beats = ahead / beat;
                        let kind = if (beats - beats.round()).abs() < SAME {
                            LineKind::Beat
                        } else {
                            LineKind::Step
                        };
                        if place >= begin {
                            lines.push(line(place, kind));
                        }
                    }
                }
                number += every;
                start += every as f64 * bar;
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(position: f64, tempo: Option<f32>, signature: Option<(u8, u8)>) -> TempoMark {
        TempoMark {
            position,
            tempo,
            signature: signature.map(|(beats, unit)| Signature { beats, unit }),
        }
    }

    /// Deux mesures à 4/4 et 120, puis 60 au milieu de la troisième, puis 3/4 et
    /// 6/8, à une mesure d'intervalle.
    fn map() -> TempoMap {
        let marks = [
            mark(10.0, Some(60.0), None),
            mark(12.0, None, Some((3, 4))),
            mark(15.0, None, Some((6, 8))),
        ];
        TempoMap::new(120.0, Signature::default(), &marks)
    }

    #[test]
    fn musical_position_counts_from_one() {
        let at = |map: &TempoMap, seconds| {
            let position = map.position(seconds);
            (position.bar, position.beat)
        };
        let steady = TempoMap::default();
        assert_eq!(at(&steady, 0.0), (1, 1));
        assert_eq!(at(&steady, 1.5), (1, 4));
        assert_eq!(at(&steady, 2.0), (2, 1));
        let map = map();
        assert_eq!(at(&map, 4.0), (3, 1));
        assert_eq!(at(&map, 5.0), (3, 3));
        assert_eq!(at(&map, 6.0), (3, 4));
        assert_eq!(at(&map, 7.0), (4, 1));
        assert_eq!(at(&map, 9.0), (4, 3));
        assert_eq!(at(&map, 10.0), (5, 1));
        assert_eq!(at(&map, 10.5), (5, 2));
        assert_eq!(at(&map, 13.0), (6, 1));
    }

    #[test]
    fn seconds_and_quarters_undo_each_other() {
        let map = map();
        assert!(!map.is_steady());
        for (quarters, seconds) in [
            (-2.0, -1.0),
            (0.0, 0.0),
            (10.0, 5.0),
            (11.0, 6.0),
            (15.0, 10.0),
        ] {
            assert_eq!(map.seconds(quarters), seconds);
            assert_eq!(map.quarters(seconds), quarters);
        }
    }

    #[test]
    fn the_grid_restarts_with_each_bar_and_thins_out() {
        let map = map();
        assert_eq!(map.snap(5.4, None), 5.0);
        assert_eq!(map.snap(5.6, None), 6.0);
        assert_eq!(map.snap(10.7, None), 10.5);
        // Un pas de 2 noires ne tombe pas juste dans une mesure de 3.
        assert_eq!(map.around(14.5, 2.0), (14.0, 15.0));
        assert_eq!(map.around(12.5, 2.0), (12.0, 14.0));
        assert_eq!(map.bar_before(8.0), 7.0);
        assert_eq!((map.bar_after(8.0), map.bar_after(7.0)), (10.0, 7.0));
        assert_eq!(map.bars_later(4.0, 3), 13.0);

        let lines = |from, to, step, gap| -> Vec<(f64, u64, LineKind)> {
            let lines = map.grid(from, to, step, gap).into_iter();
            lines
                .map(|line| (line.seconds, line.bar, line.kind))
                .collect()
        };
        use LineKind::{Bar, Beat, Step};
        assert_eq!(
            lines(4.0, 8.0, None, 0.1),
            [
                (4.0, 3, Bar),
                (4.5, 3, Beat),
                (5.0, 3, Beat),
                (6.0, 3, Beat),
                (7.0, 4, Bar),
                (8.0, 4, Beat)
            ]
        );
        assert_eq!(
            lines(4.0, 4.4, Some(0.5), 0.1),
            [(4.0, 3, Bar), (4.25, 3, Step)]
        );
        assert_eq!(
            lines(0.0, 13.0, None, 1.5),
            [
                (0.0, 1, Bar),
                (2.0, 2, Bar),
                (4.0, 3, Bar),
                (7.0, 4, Bar),
                (10.0, 5, Bar),
                (13.0, 6, Bar)
            ]
        );
        let sparse = TempoMap::default().grid(3.0, 20.0, None, 5.0);
        assert!(sparse.iter().map(|line| line.bar).eq([5, 9]));
    }

    #[test]
    fn beats_never_miss_a_change() {
        for rate in [44_100.0, 48_000.0] {
            // Tempos quelconques, changés tantôt sur un temps, tantôt à côté.
            let marks: Vec<_> = (1..200_u16)
                .map(|index| {
                    let signature = (index % 20 == 0).then_some((5 + (index / 20 % 3) as u8, 8));
                    let position = f64::from(index) + f64::from(index % 7 / 6) * 0.3;
                    mark(position, Some(80.0 + f32::from(index * 37 % 91)), signature)
                })
                .collect();
            let map = TempoMap::new(97.3, Signature::default(), &marks);
            let mut beats = Vec::new();
            let mut position = 0;
            while position < (map.seconds(200.0) * rate) as u64 {
                let (section, next) = map.at_frame(position, rate);
                let (frame, is_bar) = section.next_beat(position, rate);
                position = match next {
                    Some(next) if next <= frame => next,
                    _ => {
                        beats.push((frame, is_bar));
                        frame + 1
                    }
                };
            }
            let expected = map.grid(0.0, map.seconds(200.0) - 0.001, None, 0.0);
            let expected = expected.iter().map(|line| {
                let frame = (line.seconds * rate).round() as u64;
                (frame, line.kind == LineKind::Bar)
            });
            let count = beats.len().min(expected.len());
            assert!(count > 200);
            assert!(expected.take(count).eq(beats.into_iter().take(count)));
        }
    }

    #[test]
    fn marks_are_put_in_order() {
        let mut marks = vec![
            mark(8.0, Some(900.0), None),
            mark(4.0, None, Some((3, 5))),
            mark(8.0, None, Some((3, 4))),
            mark(-1.0, Some(100.0), None),
            mark(f64::NAN, Some(100.0), None),
        ];
        TempoMark::normalize(&mut marks);
        assert_eq!(marks, [mark(8.0, Some(MAX_TEMPO), Some((3, 4)))]);
    }
}

//! Position du projet entendue à un instant donné, d'après les dates des tampons.

use std::collections::VecDeque;
use std::ops::Range;

use rtrb::Consumer;

/// Dates moyennées, pour effacer la gigue du pilote.
const MEMORY_SECONDS: f64 = 0.5;
/// Écart d'arrondi entre deux positions égales.
const SAME_SECONDS: f64 = 1.0e-4;
/// Sans tampon depuis ce temps, la lecture est arrêtée.
const SILENCE_SECONDS: f64 = 0.03;

/// Tampon rendu : sa fin sera entendue à `heard`, en nanosecondes, et c'est la `position`
/// du projet, en échantillons.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tick {
    pub heard: u64,
    pub position: u64,
    pub frames: u64,
}

/// Passage lu d'un seul tenant.
struct Segment {
    /// Instant où il commence à s'entendre.
    start: f64,
    /// Position où il commence.
    origin: f64,
    /// Fin du dernier tampon : instant, et position.
    end: f64,
    position: f64,
    /// Instants, et position moins instant.
    offsets: VecDeque<(f64, f64)>,
}

impl Segment {
    fn offset(&self) -> f64 {
        let mut offsets: Vec<f64> = self.offsets.iter().map(|(_, offset)| *offset).collect();
        offsets.sort_by(f64::total_cmp);
        offsets.get(offsets.len() / 2).copied().unwrap_or(0.0)
    }

    fn add(&mut self, at: f64, offset: f64) {
        self.end = at;
        self.position = at + offset;
        self.offsets.push_back((at, offset));
        while self
            .offsets
            .front()
            .is_some_and(|(old, _)| *old < at - MEMORY_SECONDS)
        {
            self.offsets.pop_front();
        }
    }
}

pub(crate) struct PlayClock {
    feed: Consumer<Tick>,
    sample_rate: f64,
    looped: Option<Range<f64>>,
    /// Le passage en cours, et celui d'avant : un tampon est daté avant d'être entendu.
    now: Option<Segment>,
    before: Option<(Segment, f64)>,
}

impl PlayClock {
    pub fn new(feed: Consumer<Tick>, sample_rate: u32) -> Self {
        Self {
            feed,
            sample_rate: f64::from(sample_rate),
            looped: None,
            now: None,
            before: None,
        }
    }

    /// Boucle du projet, en secondes : sert à dater exactement ses retours.
    pub fn set_loop(&mut self, looped: Option<Range<f64>>) {
        self.looped = looped;
    }

    fn receive(&mut self, tick: Tick) {
        let at = tick.heard as f64 / 1.0e9;
        let position = tick.position as f64 / self.sample_rate;
        let length = tick.frames as f64 / self.sample_rate;
        let offset = position - at;
        // Seule la position dit si la lecture a sauté : un pilote peut corriger ses dates.
        if let Some(now) = &mut self.now
            && at - now.end < length + SILENCE_SECONDS
            && (now.position + length - position).abs() < SAME_SECONDS
        {
            now.add(at, offset);
            return;
        }
        let old = self.now.take();
        let mut offsets = VecDeque::new();
        let mut origin = (position - length).max(0.0);
        let mut start = at - (position - origin);
        if let (Some(old), Some(looped)) = (&old, &self.looped) {
            // Retour de boucle : les dates déjà connues restent bonnes.
            let back = looped.end - looped.start;
            if (old.position + length - back - position).abs() < SAME_SECONDS {
                origin = position - (position - looped.start).clamp(0.0, length);
                start = at - (position - origin);
                let moved = old.offsets.iter().map(|(at, offset)| (*at, offset - back));
                offsets.extend(moved);
            }
        }
        let mut segment = Segment {
            start,
            origin,
            end: at,
            position,
            offsets,
        };
        segment.add(at, offset);
        self.before = old.map(|old| {
            let offset = old.offset();
            (old, offset)
        });
        self.now = Some(segment);
    }

    /// Position entendue à cet instant, et celle où ce passage a commencé, en secondes.
    /// `None` : rien ne joue.
    pub fn at(&mut self, nanos: u64) -> Option<(f64, f64)> {
        while let Ok(tick) = self.feed.pop() {
            self.receive(tick);
        }
        let at = nanos as f64 / 1.0e9;
        let now = self.now.as_ref()?;
        if at >= now.start {
            // À l'arrêt, le son ne va pas plus loin que le dernier tampon.
            let position = at.min(now.end) + now.offset();
            return (at < now.end + SILENCE_SECONDS).then_some((position, now.origin));
        }
        let (before, offset) = self.before.as_ref()?;
        (at >= before.start && at < before.end + SILENCE_SECONDS)
            .then_some((at + offset, before.origin))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rtrb::{Producer, RingBuffer};

    pub fn clock() -> (Producer<Tick>, PlayClock) {
        let (feed, ticks) = RingBuffer::new(64);
        (feed, PlayClock::new(ticks, 48_000))
    }

    /// Tampon de 10 ms dont la fin s'entend à `heard` secondes.
    pub fn tick(heard: f64, position: f64) -> Tick {
        Tick {
            heard: (heard * 1.0e9) as u64,
            position: (position * 48_000.0).round() as u64,
            frames: 480,
        }
    }

    fn at(clock: &mut PlayClock, seconds: f64) -> Option<f64> {
        clock
            .at((seconds * 1.0e9) as u64)
            .map(|(position, _)| position)
    }

    #[test]
    fn jitter_is_smoothed_and_a_stop_is_seen() {
        let (mut feed, mut clock) = clock();
        assert_eq!(at(&mut clock, 1.0), None);
        for index in 1..=100 {
            let time = f64::from(index) * 0.01;
            let jitter = [0.0, 0.002, -0.002][index as usize % 3];
            feed.push(tick(5.0 + time + jitter, time)).unwrap();
            if index > 40 {
                let heard = at(&mut clock, 5.0 + time - 0.005).unwrap();
                assert!((heard - (time - 0.005)).abs() < 1.0e-4, "{heard} à {time}");
            }
            at(&mut clock, 5.0 + time);
        }
        assert_eq!(at(&mut clock, 4.9), None);
        assert!(at(&mut clock, 6.02).is_some());
        assert_eq!(at(&mut clock, 6.1), None);
    }

    #[test]
    fn a_loop_comes_back_at_its_exact_time() {
        let (mut feed, mut clock) = clock();
        clock.set_loop(Some(1.0..2.003));
        // La boucle revient à 2,003 s, au milieu d'un tampon.
        for index in 1..=300 {
            let time = f64::from(index) * 0.01;
            let position = if time < 2.003 { time } else { time - 1.003 };
            feed.push(tick(time, position)).unwrap();
            let time = time - 0.009;
            let heard = at(&mut clock, time).unwrap();
            let expected = if time < 2.003 { time } else { time - 1.003 };
            assert!(
                (heard - expected).abs() < 1.0e-4,
                "{heard} au lieu de {expected}"
            );
        }
    }
}

//! Volume dessiné sur un clip.

use crate::dsp::fader_gain;

/// Écart entre deux lectures de la courbe, compté dans le son : couper un clip ne change
/// rien à ce que l'on entend.
const TICK_FRAMES: usize = 32;

/// Points reliés par des droites, en dB. Avant le premier et après le dernier, le volume
/// ne bouge plus.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VolumeLine {
    /// Échantillon du son, et volume. Triés.
    points: Vec<(f64, f32)>,
}

impl VolumeLine {
    pub fn new(mut points: Vec<(f64, f32)>) -> Self {
        points.retain(|(time, db)| time.is_finite() && db.is_finite());
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self { points }
    }

    fn db_at(&self, frame: f64) -> f32 {
        let next = self.points.partition_point(|(time, _)| *time <= frame);
        let before = next.checked_sub(1).and_then(|last| self.points.get(last));
        match (before, self.points.get(next)) {
            (Some(&(start, from)), Some(&(end, to))) => {
                from + (to - from) * ((frame - start) / (end - start)) as f32
            }
            (Some(&(_, db)), None) | (None, Some(&(_, db))) => db,
            (None, None) => 0.0,
        }
    }

    /// Gain à un échantillon du son.
    pub fn gain_at(&self, frame: f64) -> f32 {
        fader_gain(self.db_at(frame))
    }

    /// Multiplie `gains`, qui commencent à l'échantillon `from` du son. Temps réel.
    pub(crate) fn apply(&self, from: usize, gains: &mut [f32]) {
        let mut tick = from / TICK_FRAMES;
        let mut inside = from % TICK_FRAMES;
        let at = |tick: usize| self.gain_at((tick * TICK_FRAMES) as f64);
        let mut start = at(tick);
        let mut rest = gains;
        while !rest.is_empty() {
            let end = at(tick + 1);
            let count = (TICK_FRAMES - inside).min(rest.len());
            let (now, later) = rest.split_at_mut(count);
            for (index, gain) in (inside..).zip(now) {
                *gain *= start + (end - start) * (index as f32 / TICK_FRAMES as f32);
            }
            (tick, inside, start, rest) = (tick + 1, 0, end, later);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_followed_the_same_whatever_the_blocks() {
        let line = VolumeLine::new(vec![(4_000.0, -20.0), (1_000.0, 0.0), (f64::NAN, 3.0)]);
        let mut whole = vec![1.0; 6_000];
        line.apply(0, &mut whole);
        assert_eq!((whole[0], whole[900]), (1.0, 1.0));
        assert!((whole[2_500] - 10.0_f32.powf(-0.5)).abs() < 1.0e-3);
        assert!((whole[5_999] - 0.1).abs() < 1.0e-6);
        let mut parts = vec![1.0; 6_000];
        for (index, part) in parts.chunks_mut(77).enumerate() {
            line.apply(index * 77, part);
        }
        assert_eq!(parts, whole);
    }

    #[test]
    fn the_bottom_is_silent_and_an_empty_line_changes_nothing() {
        let mut gains = [1.0; 100];
        VolumeLine::default().apply(50, &mut gains);
        assert_eq!(gains, [1.0; 100]);
        VolumeLine::new(vec![(0.0, -60.0)]).apply(50, &mut gains);
        assert_eq!(gains, [0.0; 100]);
    }
}

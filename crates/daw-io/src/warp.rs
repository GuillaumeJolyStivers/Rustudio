//! Points d'ancrage d'un son : des instants du fichier, chacun placé à l'instant voulu.
//! Entre deux points le son s'étire d'autant ; après le dernier, il garde sa vitesse. Le
//! début du fichier reste au début.

use std::sync::Arc;

/// Instant d'origine et instant obtenu, en secondes.
pub type WarpPoint = [f64; 2];

/// Écart minimal entre deux points, d'un côté comme de l'autre.
pub const MIN_WARP_GAP: f64 = 0.01;

const MICROS: f64 = 1.0e6;

/// Points rangés, en microsecondes : le même calcul donne ainsi la même clé. Une copie ne
/// recopie pas les points.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Warp(Arc<[[u64; 2]]>);

impl Warp {
    /// Range les points et écarte ceux qui se croisent ou se touchent.
    pub fn new(points: &[WarpPoint]) -> Self {
        let valid = |point: &&WarpPoint| point.iter().all(|t| t.is_finite() && *t >= 0.0);
        let points = points.iter().filter(valid);
        let mut sorted: Vec<_> = points
            .map(|point| point.map(|time| (time * MICROS).round() as u64))
            .collect();
        sorted.sort_unstable();
        let gap = (MIN_WARP_GAP * MICROS) as u64;
        let mut last = [0; 2];
        sorted.retain(|point| {
            let apart = (0..2).all(|side| point[side] >= last[side] + gap);
            if apart {
                last = *point;
            }
            apart
        });
        Self(sorted.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn points(&self) -> impl ExactSizeIterator<Item = WarpPoint> + DoubleEndedIterator {
        self.0.iter().map(|point| point.map(|t| t as f64 / MICROS))
    }

    /// Place obtenue par l'instant `time` du fichier.
    pub fn place(&self, time: f64) -> f64 {
        self.follow(time, 0)
    }

    /// Instant du fichier entendu à `time`.
    pub fn origin(&self, time: f64) -> f64 {
        self.follow(time, 1)
    }

    fn follow(&self, time: f64, side: usize) -> f64 {
        if time <= 0.0 {
            return time;
        }
        let other = 1 - side;
        let point = |rank: usize| self.0[rank].map(|t| t as f64 / MICROS);
        let after = self
            .0
            .partition_point(|point| point[side] as f64 / MICROS <= time);
        let from = after.checked_sub(1).map_or([0.0; 2], point);
        if after == self.0.len() {
            return from[other] + time - from[side];
        }
        let to = point(after);
        let part = (time - from[side]) / (to[side] - from[side]);
        from[other] + part * (to[other] - from[other])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1.0e-5, "{a} au lieu de {b}");
    }

    #[test]
    fn both_ways_agree_everywhere() {
        let given = [[2.0, 2.5], [1.0, 0.8], [1.001, 0.9], [3.0, 2.4], [4.0, 4.0]];
        let warp = Warp::new(&given);
        let kept: Vec<_> = warp.points().collect();
        assert_eq!(kept, [[1.0, 0.8], [2.0, 2.5], [4.0, 4.0]]);
        for step in -4..30 {
            let time = f64::from(step) * 0.2;
            close(warp.origin(warp.place(time)), time);
        }
        close(warp.place(5.0), 5.0);
        close(warp.place(1.5), 1.65);
        close(warp.place(0.5), 0.4);
        close(Warp::default().place(1.5), 1.5);
    }
}

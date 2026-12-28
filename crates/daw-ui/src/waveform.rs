//! Formes d'onde multi-résolution, calculées au fil du chargement.

use std::ops::Range;

/// Échantillons par case au niveau le plus fin.
pub const BASE_BIN: usize = 64;
/// Réduction d'un niveau au suivant.
const REDUCTION: usize = 4;

/// Extrêmes du signal, gauche et droite confondues.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    pub min: f32,
    pub max: f32,
}

impl Extent {
    const EMPTY: Self = Self {
        min: f32::INFINITY,
        max: f32::NEG_INFINITY,
    };

    fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    pub fn of_samples(left: &[f32], right: &[f32]) -> Self {
        left.iter()
            .chain(right)
            .fold(Self::EMPTY, |extent, &sample| {
                extent.merge(Self {
                    min: sample,
                    max: sample,
                })
            })
    }
}

/// Extrêmes sur 16 bits, bien assez pour l'écran : 15 Mo par heure d'audio.
/// Arrondis vers l'extérieur, limités à la pleine échelle comme le dessin.
#[derive(Debug, Clone, Copy)]
struct Bin {
    min: i16,
    max: i16,
}

const BIN_SCALE: f32 = 32_767.0;

impl From<Extent> for Bin {
    fn from(extent: Extent) -> Self {
        // La conversion sature.
        Self {
            min: (extent.min * BIN_SCALE).floor() as i16,
            max: (extent.max * BIN_SCALE).ceil() as i16,
        }
    }
}

impl From<Bin> for Extent {
    fn from(bin: Bin) -> Self {
        Self {
            min: f32::from(bin.min) / BIN_SCALE,
            max: f32::from(bin.max) / BIN_SCALE,
        }
    }
}

impl Bin {
    fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

/// Reçoit l'audio par morceaux de taille quelconque.
pub struct WaveformBuilder {
    level: Vec<Bin>,
    /// Case en cours et nombre d'échantillons déjà vus.
    open: (Extent, usize),
    frames: usize,
}

impl WaveformBuilder {
    pub fn new() -> Self {
        Self {
            level: Vec::new(),
            open: (Extent::EMPTY, 0),
            frames: 0,
        }
    }

    pub fn push(&mut self, mut left: &[f32], mut right: &[f32]) {
        self.frames += left.len();
        while !left.is_empty() {
            let (extent, seen) = self.open;
            let count = (BASE_BIN - seen).min(left.len());
            let (now_left, now_right) = (&left[..count], &right[..count]);
            (left, right) = (&left[count..], &right[count..]);
            let extent = extent.merge(Extent::of_samples(now_left, now_right));
            self.open = (extent, seen + count);
            if self.open.1 == BASE_BIN {
                self.close_bin();
            }
        }
    }

    fn close_bin(&mut self) {
        self.level.push(self.open.0.into());
        self.open = (Extent::EMPTY, 0);
    }

    pub fn finish(mut self) -> Waveform {
        if self.open.1 > 0 {
            self.close_bin();
        }
        let mut level = self.level;
        let mut levels = Vec::new();
        while level.len() > REDUCTION {
            let next = level
                .chunks(REDUCTION)
                .filter_map(|bins| bins.iter().copied().reduce(Bin::merge))
                .collect();
            levels.push(std::mem::replace(&mut level, next));
        }
        levels.push(level);
        Waveform {
            levels,
            frames: self.frames,
        }
    }
}

/// Pyramide d'extrêmes : le coût d'une colonne de pixels reste borné quel que
/// soit le zoom.
pub struct Waveform {
    levels: Vec<Vec<Bin>>,
    frames: usize,
}

impl Waveform {
    /// Crête sur `frames`, à une case de [`BASE_BIN`] près. Parcourt tout.
    pub fn peak(&self, frames: Range<usize>) -> f32 {
        let bins = &self.levels[0];
        let end = frames.end.div_ceil(BASE_BIN).min(bins.len());
        let start = (frames.start / BASE_BIN).min(end);
        let extents = bins[start..end].iter().copied().map(Extent::from);
        extents.fold(0.0, |peak, extent| peak.max(extent.max).max(-extent.min))
    }

    /// Extrêmes sur `frames`, arrondi aux cases qui le recouvrent : sous
    /// [`BASE_BIN`], mieux vaut lire les échantillons. `None` hors du clip.
    pub fn extent(&self, frames: Range<usize>) -> Option<Extent> {
        let end = frames.end.min(self.frames);
        if frames.start >= end {
            return None;
        }
        let span = end - frames.start;
        let mut bin = BASE_BIN;
        let mut index = 0;
        while bin * REDUCTION <= span && index + 1 < self.levels.len() {
            bin *= REDUCTION;
            index += 1;
        }
        let level = &self.levels[index];
        level[frames.start / bin..end.div_ceil(bin).min(level.len())]
            .iter()
            .copied()
            .reduce(Bin::merge)
            .map(Extent::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(samples: &[f32], chunk: usize) -> Waveform {
        let mut builder = WaveformBuilder::new();
        for part in samples.chunks(chunk) {
            builder.push(part, part);
        }
        builder.finish()
    }

    fn close(found: Option<Extent>, min: f32, max: f32) {
        let found = found.unwrap();
        assert!((found.min - min).abs() < 1.0e-4, "{found:?}");
        assert!((found.max - max).abs() < 1.0e-4, "{found:?}");
    }

    #[test]
    fn a_single_peak_is_visible_at_every_zoom() {
        let mut samples = vec![0.1; 100_000];
        samples[54_321] = 0.9;
        samples[54_322] = -0.8;
        for chunk in [1, 100, 64, 100_000] {
            let waveform = build(&samples, chunk);
            for span in [10, 64, 300, 5_000, 40_000] {
                let range = 54_321 - span / 2..54_321 + span / 2 + 2;
                close(waveform.extent(range), -0.8, 0.9);
            }
            close(waveform.extent(0..10_000), 0.1, 0.1);
        }
    }

    #[test]
    fn ranges_are_clamped_to_the_clip() {
        let mut builder = WaveformBuilder::new();
        builder.push(&[0.5; 100], &[-3.0; 100]);
        let waveform = builder.finish();
        // Au-delà de la pleine échelle, le dessin s'arrête au bord.
        close(waveform.extent(0..1_000), -1.0, 0.5);
        close(waveform.extent(99..100), -1.0, 0.5);
        assert_eq!(waveform.extent(100..200), None);
        assert_eq!(WaveformBuilder::new().finish().extent(0..10), None);
    }
}

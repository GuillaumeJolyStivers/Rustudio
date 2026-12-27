//! Formes d'onde multi-résolution, calculées une fois au chargement.

use std::ops::Range;

use daw_core::AudioClip;

/// Échantillons par case au niveau le plus fin.
const BASE_BIN: usize = 64;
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

    fn of_samples(clip: &AudioClip, frames: Range<usize>) -> Self {
        clip.left()[frames.clone()]
            .iter()
            .chain(&clip.right()[frames])
            .fold(Self::EMPTY, |extent, &sample| {
                extent.merge(Self {
                    min: sample,
                    max: sample,
                })
            })
    }
}

/// Pyramide d'extrêmes : le coût d'une colonne de pixels reste borné quel que
/// soit le zoom.
pub struct Waveform {
    levels: Vec<Vec<Extent>>,
}

impl Waveform {
    pub fn new(clip: &AudioClip) -> Self {
        let frames = clip.frames();
        let mut level: Vec<Extent> = (0..frames)
            .step_by(BASE_BIN)
            .map(|from| Extent::of_samples(clip, from..(from + BASE_BIN).min(frames)))
            .collect();
        let mut levels = Vec::new();
        while level.len() > REDUCTION {
            let next = level
                .chunks(REDUCTION)
                .map(|bins| bins.iter().copied().fold(Extent::EMPTY, Extent::merge))
                .collect();
            levels.push(std::mem::replace(&mut level, next));
        }
        levels.push(level);
        Self { levels }
    }

    /// Extrêmes sur `frames`, arrondi aux cases qui le recouvrent. `None` hors du
    /// clip. `clip` doit être celui qui a servi à construire la pyramide.
    pub fn extent(&self, clip: &AudioClip, frames: Range<usize>) -> Option<Extent> {
        let end = frames.end.min(clip.frames());
        if frames.start >= end {
            return None;
        }
        let span = end - frames.start;
        if span < BASE_BIN {
            return Some(Extent::of_samples(clip, frames.start..end));
        }
        let mut bin = BASE_BIN;
        let mut index = 0;
        while bin * REDUCTION <= span && index + 1 < self.levels.len() {
            bin *= REDUCTION;
            index += 1;
        }
        let level = &self.levels[index];
        Some(
            level[frames.start / bin..end.div_ceil(bin).min(level.len())]
                .iter()
                .copied()
                .fold(Extent::EMPTY, Extent::merge),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_peak_is_visible_at_every_zoom() {
        let mut samples = vec![0.1; 100_000];
        samples[54_321] = 0.9;
        samples[54_322] = -0.8;
        let clip = AudioClip::mono(samples);
        let waveform = Waveform::new(&clip);
        for span in [10, 63, 64, 300, 5_000, 40_000] {
            let found = waveform
                .extent(&clip, 54_321 - span / 2..54_321 + span / 2 + 2)
                .unwrap();
            assert_eq!((found.min, found.max), (-0.8, 0.9), "zoom {span}");
        }
        assert_eq!(
            waveform.extent(&clip, 0..10_000).unwrap(),
            Extent { min: 0.1, max: 0.1 }
        );
    }

    #[test]
    fn ranges_are_clamped_to_the_clip() {
        let clip = AudioClip::stereo(vec![0.5; 100], vec![-0.5; 100]);
        let waveform = Waveform::new(&clip);
        let whole = Extent {
            min: -0.5,
            max: 0.5,
        };
        assert_eq!(waveform.extent(&clip, 0..1_000), Some(whole));
        assert_eq!(waveform.extent(&clip, 99..100), Some(whole));
        assert_eq!(waveform.extent(&clip, 100..200), None);

        let empty = AudioClip::mono(Vec::new());
        assert_eq!(Waveform::new(&empty).extent(&empty, 0..10), None);
    }
}

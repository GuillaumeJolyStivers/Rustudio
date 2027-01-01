//! Repérage des attaques d'un son, pendant son chargement.

use crate::stretch::Detector;

/// Début d'un coup ou d'une note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attack {
    /// En secondes depuis le début du son.
    pub time: f64,
    /// Niveau atteint juste après, de 0 à 1.
    pub level: f32,
}

/// Mesures de niveau qui suivent une attaque : elle est à son plus fort.
const WATCHED: usize = 6;

/// Reçoit le son par blocs et garde ses attaques.
pub struct AttackFinder {
    sample_rate: f64,
    detector: Detector,
    block: usize,
    /// Son qui ne remplit pas encore un bloc.
    pending: [Vec<f32>; 2],
    /// Échantillons déjà examinés.
    position: usize,
    watched: usize,
    found: Vec<Attack>,
}

impl AttackFinder {
    pub fn new(sample_rate: u32) -> Self {
        let detector = Detector::new(sample_rate);
        Self {
            sample_rate: f64::from(sample_rate),
            block: detector.block(),
            detector,
            pending: [Vec::new(), Vec::new()],
            position: 0,
            watched: 0,
            found: Vec::new(),
        }
    }

    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        self.pending[0].extend_from_slice(left);
        self.pending[1].extend_from_slice(right);
        let whole = self.pending[0].len() / self.block * self.block;
        for from in (0..whole).step_by(self.block) {
            let [left, right] = &self.pending;
            let blocks = [
                &left[from..from + self.block],
                &right[from..from + self.block],
            ];
            if let Some(offset) = self.detector.push(&blocks) {
                self.watched = WATCHED;
                self.found.push(Attack {
                    time: (self.position + offset) as f64 / self.sample_rate,
                    level: 0.0,
                });
            }
            if self.watched > 0
                && let Some(attack) = self.found.last_mut()
            {
                self.watched -= 1;
                let power: f32 = blocks.iter().flat_map(|b| b.iter()).map(|s| s * s).sum();
                let level = (power / (2 * self.block) as f32).sqrt();
                attack.level = attack.level.max(level);
            }
            self.position += self.block;
        }
        for pending in &mut self.pending {
            pending.drain(..whole);
        }
    }

    pub fn finish(self) -> Vec<Attack> {
        self.found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_are_found_once_whatever_the_blocks() {
        let mut sound = vec![0.0_f32; 96_000];
        let hits = [(0, 0.8_f32), (12_345, 0.4), (40_000, 0.05), (70_001, 0.9)];
        let mut seed = 7_u32;
        for (start, level) in hits {
            for index in 0..9_000 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                sound[start + index] += level * noise * (-(index as f32) / 1_500.0).exp();
            }
        }
        for size in [100, 4_096, 96_000] {
            let mut finder = AttackFinder::new(48_000);
            for block in sound.chunks(size) {
                finder.push(block, block);
            }
            let found = finder.finish();
            assert_eq!(found.len(), 4, "{found:?}");
            for (attack, (start, _)) in found.iter().zip(hits) {
                assert!((attack.time - start as f64 / 48_000.0).abs() < 0.001);
            }
            assert!(found[3].level > found[1].level && found[1].level > found[2].level);
        }
    }
}

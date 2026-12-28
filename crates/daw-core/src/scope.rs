//! Son d'une tranche envoyé à l'interface, qui en dessine le spectre.

use rtrb::{Consumer, Producer, RingBuffer};

use crate::engine::Strip;

/// Un tiers de seconde à 48 kHz. Pleine, la file perd du son : seul le dessin en pâtit.
const CAPACITY: usize = 16_384;

/// Côté audio.
pub(crate) struct Scope {
    pub strip: Option<Strip>,
    samples: Producer<f32>,
}

pub(crate) fn scope() -> (Scope, Consumer<f32>) {
    let (samples, heard) = RingBuffer::new(CAPACITY);
    let scope = Scope {
        strip: None,
        samples,
    };
    (scope, heard)
}

impl Scope {
    /// Sans attente ni allocation.
    pub fn record(&mut self, left: &[f32], right: &[f32]) {
        for (left, right) in left.iter().zip(right) {
            if self.samples.push((left + right) * 0.5).is_err() {
                return;
            }
        }
    }
}

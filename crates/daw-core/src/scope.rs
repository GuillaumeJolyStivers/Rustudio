//! Son d'une tranche, ou de la sortie, envoyé à l'interface qui le dessine.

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

/// Côté audio, pour ce que l'on entend à la sortie, en stéréo.
pub(crate) struct OutputScope {
    pub enabled: bool,
    samples: Producer<[f32; 2]>,
}

pub(crate) fn output_scope() -> (OutputScope, Consumer<[f32; 2]>) {
    let (samples, heard) = RingBuffer::new(CAPACITY);
    let scope = OutputScope {
        enabled: false,
        samples,
    };
    (scope, heard)
}

impl OutputScope {
    /// Sans attente ni allocation.
    pub fn record(&mut self, left: &[f32], right: &[f32]) {
        if !self.enabled {
            return;
        }
        for (left, right) in left.iter().zip(right) {
            if self.samples.push([*left, *right]).is_err() {
                return;
            }
        }
    }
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

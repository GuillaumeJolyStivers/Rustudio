use std::io;
use std::ops::Range;
use std::sync::Arc;

use crate::disk::{DiskClip, SampleSource};

/// Audio immuable, au taux d'échantillonnage du moteur, en mémoire ou sur le
/// disque.
///
/// Partagé par `Arc` : le thread audio ne fait que le lire.
#[derive(Debug)]
pub struct AudioClip(Content);

#[derive(Debug)]
enum Content {
    Memory {
        left: Vec<f32>,
        /// `None` pour un clip mono : le canal gauche alimente les deux côtés.
        right: Option<Vec<f32>>,
    },
    Disk(DiskClip),
}

impl AudioClip {
    pub fn mono(samples: Vec<f32>) -> Self {
        Self(Content::Memory {
            left: samples,
            right: None,
        })
    }

    /// Les deux canaux sont ramenés à la longueur du plus court.
    pub fn stereo(mut left: Vec<f32>, mut right: Vec<f32>) -> Self {
        let frames = left.len().min(right.len());
        left.truncate(frames);
        right.truncate(frames);
        Self(Content::Memory {
            left,
            right: Some(right),
        })
    }

    /// Clip lu au fur et à mesure depuis `source`, à un ou deux canaux.
    pub fn from_disk(source: Arc<dyn SampleSource>, frames: usize, channels: usize) -> Self {
        Self(Content::Disk(DiskClip::new(source, frames, channels)))
    }

    pub fn frames(&self) -> usize {
        match &self.0 {
            Content::Memory { left, .. } => left.len(),
            Content::Disk(clip) => clip.frames(),
        }
    }

    /// Canaux gauche et droit, si le clip est entièrement en mémoire.
    pub fn samples(&self) -> Option<(&[f32], &[f32])> {
        match &self.0 {
            Content::Memory { left, right } => Some((left, right.as_deref().unwrap_or(left))),
            Content::Disk(_) => None,
        }
    }

    /// Lit une partie d'un clip sur disque, limitée à sa fin. Bloquant. `None` si
    /// le clip est en mémoire.
    pub fn read_disk(&self, frames: Range<usize>) -> Option<io::Result<(Vec<f32>, Vec<f32>)>> {
        Some(self.as_disk()?.read_source(frames))
    }

    pub(crate) fn as_disk(&self) -> Option<&DiskClip> {
        match &self.0 {
            Content::Memory { .. } => None,
            Content::Disk(clip) => Some(clip),
        }
    }

    pub(crate) fn detached(&self) -> Option<Self> {
        Some(Self(Content::Disk(self.as_disk()?.detached())))
    }
}

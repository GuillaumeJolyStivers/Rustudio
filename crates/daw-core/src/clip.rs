/// Audio décodé, immuable, au taux d'échantillonnage du moteur.
///
/// Partagé par `Arc` : le thread audio ne fait que le lire.
#[derive(Debug)]
pub struct AudioClip {
    left: Vec<f32>,
    /// `None` pour un clip mono : le canal gauche alimente les deux côtés.
    right: Option<Vec<f32>>,
}

impl AudioClip {
    pub fn mono(samples: Vec<f32>) -> Self {
        Self {
            left: samples,
            right: None,
        }
    }

    /// Les deux canaux sont ramenés à la longueur du plus court.
    pub fn stereo(mut left: Vec<f32>, mut right: Vec<f32>) -> Self {
        let frames = left.len().min(right.len());
        left.truncate(frames);
        right.truncate(frames);
        Self {
            left,
            right: Some(right),
        }
    }

    pub fn frames(&self) -> usize {
        self.left.len()
    }

    pub fn left(&self) -> &[f32] {
        &self.left
    }

    pub fn right(&self) -> &[f32] {
        self.right.as_deref().unwrap_or(&self.left)
    }
}

use std::sync::Arc;

use crate::dsp::{Smoother, pan_gains};
use crate::engine::INTERNAL_BLOCK;
use crate::meter::StereoPeak;
use crate::playlist::Playlist;
use crate::transport::LoopSeam;

/// Constante de temps du lissage des gains.
pub(crate) const GAIN_SMOOTHING_SECONDS: f32 = 0.01;

/// Piste audio : un contenu, un gain, un panoramique, un
/// mute et un solo.
pub(crate) struct Track {
    playlist: Option<Arc<Playlist>>,
    gain: f32,
    pan: f32,
    muted: bool,
    soloed: bool,
    /// Une autre piste est en solo et pas celle-ci.
    silenced_by_solo: bool,
    left_gain: Smoother,
    right_gain: Smoother,
}

impl Track {
    pub fn new(sample_rate: f32) -> Self {
        let unity = Smoother::new(1.0, GAIN_SMOOTHING_SECONDS, sample_rate);
        Self {
            playlist: None,
            gain: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            silenced_by_solo: false,
            left_gain: unity.clone(),
            right_gain: unity,
        }
    }

    /// Installe un contenu et rend l'ancien à l'appelant, qui ne doit pas le
    /// détruire sur le thread audio.
    #[must_use]
    pub fn replace_playlist(&mut self, playlist: Option<Arc<Playlist>>) -> Option<Arc<Playlist>> {
        std::mem::replace(&mut self.playlist, playlist)
    }

    pub fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.gain = gain.max(0.0);
            self.update_targets();
        }
    }

    pub fn set_pan(&mut self, pan: f32) {
        if pan.is_finite() {
            self.pan = pan;
            self.update_targets();
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.update_targets();
    }

    pub fn set_soloed(&mut self, soloed: bool) {
        self.soloed = soloed;
    }

    pub fn is_soloed(&self) -> bool {
        self.soloed
    }

    /// À appeler sur toutes les pistes quand un solo change.
    pub fn apply_solo(&mut self, any_solo: bool) {
        self.silenced_by_solo = any_solo && !self.soloed;
        self.update_targets();
    }

    fn update_targets(&mut self) {
        let gain = if self.muted || self.silenced_by_solo {
            0.0
        } else {
            self.gain
        };
        let (left, right) = pan_gains(self.pan);
        self.left_gain.set_target(gain * left);
        self.right_gain.set_target(gain * right);
    }

    pub fn snap_gains(&mut self) {
        self.left_gain.snap();
        self.right_gain.snap();
    }

    pub fn playlist(&self) -> Option<&Playlist> {
        self.playlist.as_deref()
    }

    /// Première position après le contenu, 0 si la piste est vide.
    pub fn end(&self) -> u64 {
        self.playlist.as_ref().map_or(0, |playlist| playlist.end())
    }

    /// Ajoute au bus le bloc commençant à `position` (au plus `INTERNAL_BLOCK`
    /// échantillons) et renvoie les crêtes de ce que la piste a apporté.
    /// `seam` : raccord de boucle traversé par tout le bloc.
    pub fn mix_into(
        &mut self,
        position: u64,
        seam: Option<LoopSeam>,
        left: &mut [f32],
        right: &mut [f32],
    ) -> StereoPeak {
        let frames = left.len();
        let (mut own_left, mut own_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (own_left, own_right) = (&mut own_left[..frames], &mut own_right[..frames]);
        let audible = self.playlist.as_ref().is_some_and(|playlist| {
            let found = playlist.render(position, own_left, own_right);
            match seam {
                Some(seam) => found | render_seam(playlist, seam, own_left, own_right),
                None => found,
            }
        });
        if !audible {
            self.snap_gains();
            return [0.0; 2];
        }

        let mut peak = [0.0_f32; 2];
        let own = own_left.iter().zip(own_right.iter());
        for ((out_left, out_right), (own_left, own_right)) in
            left.iter_mut().zip(right.iter_mut()).zip(own)
        {
            let left = own_left * self.left_gain.next_value();
            let right = own_right * self.right_gain.next_value();
            *out_left += left;
            *out_right += right;
            peak = [peak[0].max(left.abs()), peak[1].max(right.abs())];
        }
        peak
    }
}

/// Remplace progressivement le bloc par ce qui précède le début de la boucle.
/// Renvoie vrai si un son s'y trouve. Temps réel.
fn render_seam(playlist: &Playlist, seam: LoopSeam, left: &mut [f32], right: &mut [f32]) -> bool {
    let frames = left.len();
    let (mut in_left, mut in_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
    let (in_left, in_right) = (&mut in_left[..frames], &mut in_right[..frames]);
    // Avant le début du projet, il n'y a que du silence.
    let distance = (seam.length - seam.elapsed) as u64;
    let skipped = (distance.saturating_sub(seam.target) as usize).min(frames);
    let found = playlist.render(
        (seam.target + skipped as u64).saturating_sub(distance),
        &mut in_left[skipped..],
        &mut in_right[skipped..],
    );
    let outgoing = left.iter_mut().zip(right.iter_mut());
    let incoming = in_left.iter().zip(in_right.iter());
    for (index, ((out_left, out_right), (in_left, in_right))) in outgoing.zip(incoming).enumerate()
    {
        let weight = (seam.elapsed + index + 1) as f32 / seam.length as f32;
        *out_left += (in_left - *out_left) * weight;
        *out_right += (in_right - *out_right) * weight;
    }
    found
}

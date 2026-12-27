use crate::dsp::{Smoother, pan_gains};
use crate::effects::{EffectSettings, Effects};
use crate::meter::StereoPeak;

/// Constante de temps du lissage des gains.
pub(crate) const GAIN_SMOOTHING_SECONDS: f32 = 0.01;
/// Durée pendant laquelle les effets tournent encore après la fin du son : retard,
/// résonance de l'égaliseur, retour du compresseur.
const TAIL_SECONDS: f32 = 1.0;

/// Ce qu'une tranche a produit sur un bloc.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Activity {
    /// Crêtes après réglages.
    pub peak: StereoPeak,
    /// Réduction du compresseur, en dB.
    pub reduction: f32,
}

/// Tranche de mixage : effets, puis gain, panoramique et mute. Commune aux pistes
/// et aux bus.
pub(crate) struct Channel {
    effects: Effects,
    gain: f32,
    pan: f32,
    muted: bool,
    left_gain: Smoother,
    right_gain: Smoother,
    tail_frames: usize,
    /// Échantillons à traiter encore après la fin du son.
    tail: usize,
}

impl Channel {
    pub fn new(sample_rate: f32) -> Self {
        let unity = Smoother::new(1.0, GAIN_SMOOTHING_SECONDS, sample_rate);
        Self {
            effects: Effects::new(sample_rate),
            gain: 1.0,
            pan: 0.0,
            muted: false,
            left_gain: unity.clone(),
            right_gain: unity,
            tail_frames: (TAIL_SECONDS * sample_rate) as usize,
            tail: 0,
        }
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

    fn update_targets(&mut self) {
        let gain = if self.muted { 0.0 } else { self.gain };
        let (left, right) = pan_gains(self.pan);
        self.left_gain.set_target(gain * left);
        self.right_gain.set_target(gain * right);
    }

    pub fn effects(&self) -> &EffectSettings {
        self.effects.settings()
    }

    pub fn set_effects(&mut self, settings: EffectSettings) {
        self.effects.configure(settings);
    }

    pub fn set_latency(&mut self, frames: usize) {
        self.effects.set_latency(frames);
    }

    /// Prend les réglages sans transition si rien n'est audible ici.
    pub fn settle(&mut self) {
        if self.tail == 0 {
            self.left_gain.snap();
            self.right_gain.snap();
            self.effects.reset();
        }
    }

    /// Vrai si les effets n'ont pas fini de s'éteindre.
    pub fn is_ringing(&self) -> bool {
        self.tail > 0
    }

    /// Traite un bloc sur place. `fed` : un son y entre. Renvoie `None` s'il n'y a
    /// plus rien à entendre ; le contenu des tampons n'est alors pas modifié.
    pub fn process(&mut self, fed: bool, left: &mut [f32], right: &mut [f32]) -> Option<Activity> {
        let transparent = self.effects.is_transparent();
        if fed {
            self.tail = if transparent { 0 } else { self.tail_frames };
        } else if self.tail == 0 {
            self.settle();
            return None;
        } else {
            self.tail = self.tail.saturating_sub(left.len());
        }

        let mut activity = Activity::default();
        if !transparent {
            activity.reduction = self.effects.process(left, right);
        }
        for (left, right) in left.iter_mut().zip(right) {
            *left *= self.left_gain.next_value();
            *right *= self.right_gain.next_value();
            activity.peak = [
                activity.peak[0].max(left.abs()),
                activity.peak[1].max(right.abs()),
            ];
        }
        Some(activity)
    }
}

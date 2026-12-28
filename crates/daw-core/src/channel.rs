use crate::dsp::{Smoother, pan_gains};
use crate::effects::{Delay, EffectSettings, Effects};
use crate::meter::StereoPeak;
use crate::plugin::{Events, MAX_PLUGIN_LATENCY, MAX_PLUGINS, PlayState, Plugin, is_audible};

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

/// Tranche de mixage : plugins, effets intégrés, puis gain, panoramique et mute. Commune aux pistes
/// et aux bus.
pub(crate) struct Channel {
    plugins: [Option<Box<dyn Plugin>>; MAX_PLUGINS],
    /// Aligne la tranche sur celle dont les plugins sont les plus lents.
    align: Delay,
    /// Un plugin vient de produire un son.
    sounding: bool,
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
            plugins: [const { None }; MAX_PLUGINS],
            align: Delay::new(MAX_PLUGIN_LATENCY),
            sounding: false,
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

    /// `lookahead` : anticipation de l'étage. `wait` : retard des plugins de la
    /// tranche la plus lente, moins celui de cette tranche.
    pub fn set_latency(&mut self, lookahead: usize, wait: usize) {
        self.effects.set_latency(lookahead);
        self.align.set_length(wait);
    }

    /// Installe ou retire un plugin et rend l'ancien, à ne pas détruire sur le
    /// thread audio.
    #[must_use]
    pub fn replace_plugin(
        &mut self,
        slot: usize,
        plugin: Option<Box<dyn Plugin>>,
    ) -> Option<Box<dyn Plugin>> {
        let Some(place) = self.plugins.get_mut(slot) else {
            return plugin;
        };
        self.sounding = false;
        std::mem::replace(place, plugin)
    }

    pub fn has_plugins(&self) -> bool {
        self.plugins.iter().any(Option::is_some)
    }

    /// Retard cumulé des plugins.
    pub fn plugin_latency(&self) -> usize {
        let plugins = self.plugins.iter().flatten();
        plugins.map(|plugin| plugin.latency()).sum()
    }

    /// Prend les réglages sans transition si rien n'est audible ici.
    pub fn settle(&mut self) {
        if self.tail == 0 && !self.sounding {
            self.left_gain.snap();
            self.right_gain.snap();
            self.effects.reset();
        }
    }

    /// Vrai si les effets n'ont pas fini de s'éteindre. Un plugin peut toujours
    /// produire un son, même sans entrée : il tourne en permanence.
    pub fn is_ringing(&self) -> bool {
        self.tail > 0 || self.has_plugins()
    }

    pub fn is_settled(&self) -> bool {
        self.tail == 0 && !self.sounding
    }

    /// Traite un bloc sur place. `fed` : un son y entre. Renvoie `None` s'il n'y a
    /// plus rien à entendre ; le contenu des tampons n'est alors pas modifié.
    pub fn process(
        &mut self,
        state: &PlayState,
        mut fed: bool,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Option<Activity> {
        if self.has_plugins() {
            for plugin in self.plugins.iter_mut().flatten() {
                plugin.process(state, Events::default(), left, right);
            }
            fed = is_audible(left, right);
            self.sounding = fed;
        }
        let transparent = self.effects.is_transparent() && self.align.length() == 0;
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
            self.align.process(left, right);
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

use crate::automation::{Automation, Clock, Param, ParamEvent};
use crate::dsp::{Smoother, fader_gain, pan_gains};
use crate::effects::{Delay, EffectSettings, Effects, Reduction};
use crate::meter::StereoPeak;
use crate::plugin::{Events, MAX_PLUGIN_LATENCY, MAX_PLUGINS, PlayState, Plugin, is_audible};
use crate::sidechain::Links;
use crate::space::Space;

/// Constante de temps du lissage des gains.
pub(crate) const GAIN_SMOOTHING_SECONDS: f32 = 0.01;
/// Durée pendant laquelle les effets tournent encore après la fin du son : retard,
/// résonance de l'égaliseur, retour du compresseur.
const TAIL_SECONDS: f32 = 1.0;
/// Réglages transmis à un plugin par bloc ; le reste attend le suivant.
const PARAMS_PER_BLOCK: usize = 64;

/// Ce qu'une tranche a produit sur un bloc.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Activity {
    /// Crêtes après réglages.
    pub peak: StereoPeak,
    pub reduction: Reduction,
}

/// Retard du son, depuis la timeline, à différents endroits d'une tranche.
#[derive(Clone, Copy, Default)]
pub(crate) struct Timing {
    /// À l'entrée du premier plugin.
    pub entry: usize,
    /// À l'entrée des effets intégrés, tranches alignées.
    pub effects: usize,
    /// Au volume et aux départs.
    pub output: usize,
}

/// Tranche de mixage : plugins, effets intégrés, puis gain, panoramique et mute. Commune aux pistes,
/// aux bus et au mixage général.
pub(crate) struct Channel {
    plugins: [Option<Box<dyn Plugin>>; MAX_PLUGINS],
    /// Aligne la tranche sur celle dont les plugins sont les plus lents.
    align: Delay,
    /// Un plugin vient de produire un son.
    sounding: bool,
    effects: Effects,
    /// Réglages choisis à la main. Une courbe les remplace sans les perdre.
    base_effects: EffectSettings,
    gain: f32,
    pan: f32,
    automation: Option<Box<Automation>>,
    automated_gain: Option<f32>,
    automated_pan: Option<f32>,
    params: [ParamEvent; PARAMS_PER_BLOCK],
    timing: Timing,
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
            base_effects: EffectSettings::default(),
            gain: 1.0,
            pan: 0.0,
            automation: None,
            automated_gain: None,
            automated_pan: None,
            params: [ParamEvent::default(); PARAMS_PER_BLOCK],
            timing: Timing::default(),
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
        let gain = if self.muted {
            0.0
        } else {
            self.automated_gain.unwrap_or(self.gain)
        };
        let (left, right) = pan_gains(self.automated_pan.unwrap_or(self.pan));
        self.left_gain.set_target(gain * left);
        self.right_gain.set_target(gain * right);
    }

    pub fn effects(&self) -> &EffectSettings {
        self.effects.settings()
    }

    pub fn set_effects(&mut self, settings: EffectSettings) {
        self.base_effects = settings.sanitized();
        self.apply_automation();
    }

    #[must_use]
    pub fn replace_space(&mut self, space: Option<Box<Space>>) -> Option<Box<Space>> {
        self.effects.replace_space(space)
    }

    /// Installe des courbes et rend les anciennes, à ne pas détruire sur le thread
    /// audio. Sans courbe, les réglages faits à la main reviennent.
    #[must_use]
    pub fn replace_automation(
        &mut self,
        automation: Option<Box<Automation>>,
    ) -> Option<Box<Automation>> {
        let old = std::mem::replace(&mut self.automation, automation);
        self.apply_automation();
        old
    }

    pub fn is_automated(&self) -> bool {
        self.automation.is_some()
    }

    /// Lit les courbes à cet instant.
    pub fn follow(&mut self, clock: &Clock) {
        let Some(automation) = &mut self.automation else {
            return;
        };
        let timing = self.timing;
        let mut arrivals = [timing.entry; MAX_PLUGINS];
        let mut delay = timing.entry;
        for (arrival, plugin) in arrivals.iter_mut().zip(&self.plugins) {
            *arrival = delay;
            delay += plugin.as_ref().map_or(0, |plugin| plugin.latency());
        }
        automation.follow(clock, |param| match param {
            Param::Gain | Param::Pan | Param::Send(_) => timing.output,
            Param::Effect(_) => timing.effects,
            Param::Plugin { slot, .. } => arrivals.get(slot).copied().unwrap_or(timing.entry),
            Param::Instrument { .. } => 0,
        });
        self.apply_automation();
    }

    /// Valeurs que les courbes donnent en ce moment.
    pub fn automated(&self) -> impl Iterator<Item = (Param, f64)> {
        self.automation.iter().flat_map(|curves| curves.values())
    }

    fn apply_automation(&mut self) {
        let mut effects = self.base_effects;
        let (mut gain, mut pan) = (None, None);
        for (param, value) in self.automated() {
            match param {
                Param::Gain => gain = Some(fader_gain(value as f32)),
                Param::Pan => pan = Some(value as f32),
                Param::Effect(param) => param.set(&mut effects, value as f32),
                // L'instrument et les départs appartiennent à la piste.
                Param::Plugin { .. } | Param::Instrument { .. } | Param::Send(_) => {}
            }
        }
        let effects = effects.sanitized();
        if effects != *self.effects.settings() {
            self.effects.configure(effects);
        }
        if (gain, pan) != (self.automated_gain, self.automated_pan) {
            (self.automated_gain, self.automated_pan) = (gain, pan);
            self.update_targets();
        }
    }

    /// Réglages à transmettre à l'instrument de la piste. Temps réel.
    pub fn instrument_params(&mut self) -> &[ParamEvent] {
        let count = self.automation.as_mut().map_or(0, |automation| {
            let choose = |param| match param {
                Param::Instrument { id } => Some(id),
                _ => None,
            };
            automation.changes(choose, &mut self.params)
        });
        &self.params[..count]
    }

    /// Un plugin vient de changer : il n'a encore reçu aucun réglage.
    pub fn forget_params(&mut self) {
        if let Some(automation) = &mut self.automation {
            automation.forget_sent();
        }
    }

    /// `lookahead` : anticipation de l'étage. `wait` : retard des plugins de la
    /// tranche la plus lente, moins celui de cette tranche.
    pub fn set_latency(&mut self, lookahead: usize, wait: usize, timing: Timing) {
        self.timing = timing;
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
        let old = std::mem::replace(place, plugin);
        self.forget_params();
        old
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
        if self.is_settled() {
            self.left_gain.snap();
            self.right_gain.snap();
            self.effects.reset();
        }
    }

    /// Vrai si les effets n'ont pas fini de s'éteindre. Un plugin peut toujours
    /// produire un son, même sans entrée : il tourne en permanence.
    pub fn is_ringing(&self) -> bool {
        self.tail > 0 || self.has_plugins() || self.effects.is_ringing()
    }

    pub fn is_settled(&self) -> bool {
        self.tail == 0 && !self.sounding && !self.effects.is_ringing()
    }

    /// Vrai si un écho ou la réverbération s'entend encore.
    pub fn has_echo(&self) -> bool {
        self.effects.is_ringing()
    }

    /// Traite un bloc sur place. `fed` : un son y entre. Renvoie `None` s'il n'y a
    /// plus rien à entendre ; le contenu des tampons n'est alors pas modifié.
    /// `links` : ce qui pilote la tranche, et ce qu'elle pilote.
    pub fn process(
        &mut self,
        state: &PlayState,
        mut fed: bool,
        links: Links,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Option<Activity> {
        if self.has_plugins() {
            for (rank, plugin) in self.plugins.iter_mut().enumerate() {
                let Some(plugin) = plugin else {
                    continue;
                };
                let count = self.automation.as_mut().map_or(0, |automation| {
                    let choose = |param| match param {
                        Param::Plugin { slot, id } if slot == rank => Some(id),
                        _ => None,
                    };
                    automation.changes(choose, &mut self.params)
                });
                let events = Events {
                    params: &self.params[..count],
                    ..Events::default()
                };
                plugin.process(state, events, left, right);
            }
            fed = is_audible(left, right);
            self.sounding = fed;
        }
        // Un compresseur piloté suit son pilote même quand la tranche se tait : au
        // retour du son, la réduction est déjà la bonne.
        fed |= links.key.is_some_and(|key| key.sounding);
        let transparent = self.effects.is_transparent() && self.align.length() == 0;
        if fed {
            self.tail = if transparent { 0 } else { self.tail_frames };
        } else if self.tail == 0 && !self.effects.is_ringing() {
            self.settle();
            if let Some(tap) = links.tap {
                tap.record(None);
            }
            return None;
        } else {
            self.tail = self.tail.saturating_sub(left.len());
        }

        let mut activity = Activity::default();
        if !transparent {
            self.align.process(left, right);
            activity.reduction = self.effects.process(state.tempo, links.key, left, right);
        }
        if let Some(tap) = links.tap {
            tap.record(Some((left, right)));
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

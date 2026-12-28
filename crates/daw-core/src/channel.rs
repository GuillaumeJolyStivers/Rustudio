use crate::automation::{Automation, Clock, Param, ParamEvent};
use crate::dsp::sanitize;
use crate::dsp::{Smoother, fader_gain, pan_gains};
use crate::effects::{Delay, EffectKind, EffectSettings, Effects, Order, Reduction, Step};
use crate::meter::StereoPeak;
use crate::modulation::Moment;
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
/// Fondu de part et d'autre d'un changement d'ordre.
const TURN_SECONDS: f32 = 0.005;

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
    /// À l'entrée de la tranche.
    pub entry: usize,
    /// Au volume et aux départs.
    pub output: usize,
}

/// Tranche de mixage : plugins et effets dans l'ordre choisi, puis gain, panoramique et mute. Commune aux pistes,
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
    /// Ordre en service. Il rejoint celui des réglages dans un court silence.
    order: Order,
    /// Avancée du fondu, de 0, muet, à `turn_frames`.
    turn: usize,
    turn_frames: usize,
    /// Silence restant, le temps que les retards se vident.
    hold: usize,
    sample_rate: f32,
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
        let turn_frames = (TURN_SECONDS * sample_rate).max(1.0) as usize;
        Self {
            plugins: [const { None }; MAX_PLUGINS],
            align: Delay::new(MAX_PLUGIN_LATENCY),
            sounding: false,
            effects: Effects::new(sample_rate),
            base_effects: EffectSettings::default(),
            order: Order::default(),
            turn: turn_frames,
            turn_frames,
            hold: 0,
            sample_rate,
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
        if self.is_settled() {
            self.adopt_order();
            self.end_turn();
        }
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
        let Some(mut automation) = self.automation.take() else {
            return;
        };
        let timing = self.timing;
        let mut plugins = [timing.entry; MAX_PLUGINS];
        let mut effects = [timing.entry; EffectKind::ALL.len()];
        let aligned = self.aligned_step();
        let mut delay = timing.entry;
        if aligned.is_none() {
            delay += self.align.length();
        }
        for (rank, step) in self.order.steps().iter().enumerate() {
            match *step {
                Step::Plugin(slot) => {
                    let slot = usize::from(slot);
                    plugins[slot] = delay;
                    delay += self.plugins[slot]
                        .as_ref()
                        .map_or(0, |plugin| plugin.latency());
                }
                // L'anticipation du compresseur n'est pas comptée : 5 ms, comme avant
                // l'ordre libre, pour que les anciens projets ne changent pas.
                Step::Effect(kind) => effects[kind as usize] = delay,
            }
            if aligned == Some(rank) {
                delay += self.align.length();
            }
        }
        automation.follow(clock, |param| match param {
            Param::Gain | Param::Pan | Param::Send(_) => timing.output,
            Param::Effect(param) => effects[param.kind() as usize],
            Param::Plugin { slot, .. } => plugins.get(slot).copied().unwrap_or(timing.entry),
            Param::Instrument { .. } | Param::Sound(_) => 0,
        });
        self.automation = Some(automation);
        self.apply_automation();
    }

    /// Plus grande valeur qu'une courbe donne à ce réglage.
    pub fn highest(&self, param: Param) -> Option<f64> {
        self.automation.as_ref()?.highest(param)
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
                Param::Plugin { .. }
                | Param::Instrument { .. }
                | Param::Sound(_)
                | Param::Send(_) => {}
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

    /// Étape après laquelle la tranche attend les plus lentes : son dernier plugin.
    /// `None` : dès l'entrée.
    fn aligned_step(&self) -> Option<usize> {
        self.order.steps().iter().rposition(
            |step| matches!(step, Step::Plugin(slot) if self.plugins[usize::from(*slot)].is_some()),
        )
    }

    fn adopt_order(&mut self) {
        let wanted = self.effects.settings().order;
        if self.order != wanted {
            self.order = wanted;
            // Le son en attente a suivi l'ancien ordre.
            self.align.clear();
            self.effects.clear_delay();
            self.hold = self.timing.output.saturating_sub(self.timing.entry);
        }
    }

    /// Rien ne s'entend : pas besoin de fondu.
    fn end_turn(&mut self) {
        self.turn = self.turn_frames;
        self.hold = 0;
    }

    /// Fondu autour d'un changement d'ordre.
    fn fade_turn(&mut self, left: &mut [f32], right: &mut [f32]) {
        let waiting = self.order != self.effects.settings().order;
        let closing = waiting || self.hold > 0;
        if !closing && self.turn == self.turn_frames {
            return;
        }
        for (left, right) in left.iter_mut().zip(right.iter_mut()) {
            self.turn = if closing {
                self.turn.saturating_sub(1)
            } else {
                (self.turn + 1).min(self.turn_frames)
            };
            let gain = self.turn as f32 / self.turn_frames as f32;
            *left *= gain;
            *right *= gain;
        }
        if !waiting {
            self.hold = self.hold.saturating_sub(left.len());
        }
    }

    /// Prend les réglages sans transition si rien n'est audible ici.
    pub fn settle(&mut self) {
        if self.is_settled() {
            self.left_gain.snap();
            self.right_gain.snap();
            self.effects.reset();
            self.adopt_order();
            self.end_turn();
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

    /// Instant du morceau entendu là où le son a `late` échantillons de retard.
    fn moment(&self, state: &PlayState, late: usize) -> Moment {
        let late = late as f64 / f64::from(self.sample_rate);
        let seconds = state.position as f64 / f64::from(self.sample_rate);
        let beats = state.quarters - late * f64::from(state.tempo) / 60.0;
        Moment {
            tempo: state.tempo,
            position: state.playing.then_some((beats, seconds - late)),
        }
    }

    /// Traite un bloc sur place. `fed` : un son y entre. Renvoie `None` s'il n'y a
    /// plus rien à entendre ; le contenu des tampons n'est alors pas modifié.
    /// `links` : ce qui pilote la tranche, et ce qu'elle pilote.
    pub fn process(
        &mut self,
        state: &PlayState,
        fed: bool,
        mut links: Links,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Option<Activity> {
        if self.turn == 0 {
            self.adopt_order();
        }
        // Un compresseur piloté suit son pilote même quand la tranche se tait : au
        // retour du son, la réduction est déjà la bonne.
        let led = links.key.is_some_and(|key| key.sounding);
        let resting = self.tail == 0 && !self.effects.is_ringing();
        let transparent = self.effects.is_transparent() && self.align.length() == 0;
        let aligned = self.aligned_step();
        // `live` : un son arrive à cette étape. `used` : un effet ou la sortie en a reçu.
        let (mut live, mut used) = (fed, led);
        let mut late = self.timing.entry;
        // Une seule valeur invalide resterait dans les filtres pour toujours.
        let mut checked = false;
        let mut activity = Activity::default();
        if aligned.is_none() && !transparent && (live || led || !resting) {
            clean(left, right);
            checked = true;
            self.align.process(left, right);
            late += self.align.length();
        }
        let order = self.order;
        for (rank, step) in order.steps().iter().enumerate() {
            match *step {
                Step::Plugin(slot) => {
                    let slot = usize::from(slot);
                    let Some(plugin) = &mut self.plugins[slot] else {
                        continue;
                    };
                    let count = self.automation.as_mut().map_or(0, |automation| {
                        let choose = |param| match param {
                            Param::Plugin { slot: known, id } if known == slot => Some(id),
                            _ => None,
                        };
                        automation.changes(choose, &mut self.params)
                    });
                    let events = Events {
                        params: &self.params[..count],
                        ..Events::default()
                    };
                    plugin.process(state, events, left, right);
                    late += plugin.latency();
                    live = is_audible(left, right);
                    self.sounding = live;
                    checked = false;
                }
                Step::Effect(kind) => {
                    if transparent || !(live || led || !resting) {
                        continue;
                    }
                    if !checked {
                        clean(left, right);
                        checked = true;
                    }
                    used |= live && !self.effects.is_idle(kind);
                    let moment = self.moment(state, late);
                    let reduction = self.effects.apply(kind, &moment, links.key, left, right);
                    activity.reduction.merge(reduction);
                    match kind {
                        EffectKind::Compressor => late += self.effects.latency(),
                        EffectKind::Equalizer => {
                            if let Some(scope) = &mut links.scope {
                                scope.record(left, right);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if aligned == Some(rank) && !transparent && (live || led || !resting) {
                clean(left, right);
                checked = true;
                self.align.process(left, right);
                late += self.align.length();
            }
        }
        if !checked && !transparent {
            // Le dernier mot est revenu à un plugin.
            clean(left, right);
        }
        if transparent
            && live
            && let Some(scope) = &mut links.scope
        {
            // L'égaliseur, où le son est relevé, est passé d'un trait.
            scope.record(left, right);
        }
        used |= live;
        if used {
            self.tail = if transparent { 0 } else { self.tail_frames };
        } else if resting {
            self.settle();
            if let Some(tap) = links.tap {
                tap.record(None);
            }
            return None;
        } else {
            self.tail = self.tail.saturating_sub(left.len());
        }
        if !transparent {
            self.effects.finish(left.len());
        }
        self.fade_turn(left, right);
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

fn clean(left: &mut [f32], right: &mut [f32]) {
    for sample in left.iter_mut().chain(right) {
        *sample = sanitize(*sample);
    }
}

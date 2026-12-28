//! Réglages qui suivent une courbe dessinée sur la timeline.
//!
//! Les courbes sont lues à des instants fixes de la timeline, tous les
//! [`TICK_FRAMES`] échantillons : le résultat ne dépend ni de la taille des blocs du
//! pilote ni de l'endroit où une boucle les coupe. Entre deux lectures, les lissages
//! de la tranche suppriment les marches.

use crate::effects::EffectParam;
use crate::sound::{self, Scale};

/// Écart entre deux lectures d'une courbe.
pub(crate) const TICK_FRAMES: u64 = 64;

/// Réglage qu'une courbe peut conduire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Param {
    /// Volume, en dB ; voir [`crate::dsp::fader_gain`].
    Gain,
    /// De -1 à 1.
    Pan,
    /// Départ d'une piste vers un bus, en dB.
    Send(usize),
    Effect(EffectParam),
    /// Réglage du moteur de sons d'une piste.
    Sound(sound::Param),
    /// Réglage d'un plugin de la chaîne, dans l'unité du plugin.
    Plugin {
        slot: usize,
        id: u32,
    },
    /// Réglage de l'instrument externe d'une piste.
    Instrument {
        id: u32,
    },
}

impl Param {
    /// Façon dont la valeur progresse, la même que sur son bouton.
    pub fn progress(self) -> Scale {
        match self {
            Self::Effect(param) if param.is_logarithmic() => Scale::Log,
            Self::Sound(param) => param.spec().scale,
            _ => Scale::Linear,
        }
    }
}

/// Valeur entre `from` et `to`. Une fréquence ou une durée progresse comme sur son
/// curseur.
pub fn interpolate(from: f64, to: f64, fraction: f64, progress: Scale) -> f64 {
    let straight = |from: f64, to: f64| from + (to - from) * fraction;
    match progress {
        Scale::Log if from > 0.0 && to > 0.0 => from * (to / from).powf(fraction),
        // Ces réglages partent tous de zéro.
        Scale::Power(power) if from >= 0.0 && to >= 0.0 => {
            let root = 1.0 / f64::from(power);
            straight(from.powf(root), to.powf(root)).powi(power)
        }
        _ => straight(from, to),
    }
}

/// Courbe d'un réglage : des points reliés par des droites. Avant le premier et après
/// le dernier, la valeur ne bouge plus.
#[derive(Debug, Clone, PartialEq)]
pub struct AutomationLane {
    param: Param,
    /// N'admet que des valeurs entières.
    stepped: bool,
    /// Instants en échantillons, triés.
    points: Vec<(u64, f64)>,
    /// Plus grande valeur atteinte.
    highest: f64,
}

impl AutomationLane {
    /// Les points peuvent arriver dans le désordre ; les valeurs invalides sont
    /// écartées.
    pub fn new(param: Param, stepped: bool, mut points: Vec<(u64, f64)>) -> Self {
        points.retain(|(_, value)| value.is_finite());
        // Stable : deux points au même instant font une marche, dans l'ordre donné.
        points.sort_by_key(|(time, _)| *time);
        let values = points.iter().map(|(_, value)| *value);
        Self {
            highest: values.fold(f64::NEG_INFINITY, f64::max),
            param,
            stepped,
            points,
        }
    }

    /// `None` sans aucun point. Temps réel.
    fn value_at(&self, position: u64) -> Option<f64> {
        let next = self.points.partition_point(|(time, _)| *time <= position);
        let before = next.checked_sub(1).and_then(|last| self.points.get(last));
        let value = match (before, self.points.get(next)) {
            (Some(&(start, from)), Some(&(end, to))) => {
                let fraction = (position - start) as f64 / (end - start) as f64;
                interpolate(from, to, fraction, self.param.progress())
            }
            (Some(&(_, value)), None) | (None, Some(&(_, value))) => value,
            (None, None) => return None,
        };
        Some(if self.stepped { value.round() } else { value })
    }
}

/// Position de la lecture, telle que chaque étage du mixeur l'entend.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    position: u64,
    /// Dernier saut : d'où l'on vient et où l'on est arrivé.
    origin: Origin,
}

#[derive(Clone, Copy)]
enum Origin {
    /// Départ : rien ne sonnait avant.
    Start(u64),
    /// Retour au début d'une boucle, dont la fin sonne encore dans les retards.
    Loop { from: u64, to: u64 },
}

impl Clock {
    pub fn new() -> Self {
        Self {
            position: 0,
            origin: Origin::Start(0),
        }
    }

    pub fn start(&mut self, position: u64) {
        self.position = position;
        self.origin = Origin::Start(position);
    }

    /// Passe à `position`. `end` : fin du morceau précédent. Une boucle ramène en
    /// arrière depuis cette fin.
    pub fn advance(&mut self, end: u64, position: u64) {
        self.position = position;
        if position != end {
            self.origin = Origin::Loop {
                from: end,
                to: position,
            };
        }
    }

    /// Instant de la timeline entendu là où le son arrive avec `delay` échantillons
    /// de retard.
    fn heard(&self, delay: usize) -> u64 {
        let delay = delay as u64;
        match self.origin {
            Origin::Start(start) => self.position.saturating_sub(delay).max(start),
            Origin::Loop { from, to } => {
                let since = self.position - to;
                if delay <= since {
                    self.position - delay
                } else {
                    from.saturating_sub(delay - since)
                }
            }
        }
    }
}

struct Follower {
    lane: AutomationLane,
    value: Option<f64>,
    /// Dernière valeur reçue par le plugin.
    sent: Option<f64>,
}

/// Courbes d'une tranche, et où elles en sont.
pub struct Automation {
    followers: Vec<Follower>,
}

impl std::fmt::Debug for Automation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lanes = self.followers.iter().map(|follower| &follower.lane);
        f.debug_list().entries(lanes).finish()
    }
}

impl Automation {
    pub fn new(lanes: impl IntoIterator<Item = AutomationLane>) -> Self {
        let lanes = lanes.into_iter().filter(|lane| !lane.points.is_empty());
        Self {
            followers: lanes
                .map(|lane| Follower {
                    lane,
                    value: None,
                    sent: None,
                })
                .collect(),
        }
    }

    /// Lit toutes les courbes. `delay` : retard du son à l'endroit où le réglage
    /// agit.
    pub(crate) fn follow(&mut self, clock: &Clock, delay: impl Fn(Param) -> usize) {
        for follower in &mut self.followers {
            let position = clock.heard(delay(follower.lane.param));
            follower.value = follower.lane.value_at(position);
        }
    }

    /// Valeurs lues, une par réglage.
    pub(crate) fn values(&self) -> impl Iterator<Item = (Param, f64)> {
        let followers = self.followers.iter();
        followers.filter_map(|follower| Some((follower.lane.param, follower.value?)))
    }

    /// Plus grande valeur que ce réglage atteint.
    pub(crate) fn highest(&self, param: Param) -> Option<f64> {
        let mut lanes = self.followers.iter().map(|follower| &follower.lane);
        lanes
            .find(|lane| lane.param == param)
            .map(|lane| lane.highest)
    }

    /// Le plugin vient de changer : tout est à lui redire.
    pub(crate) fn forget_sent(&mut self) {
        for follower in &mut self.followers {
            follower.sent = None;
        }
    }

    /// Range dans `events` les réglages de plugin changés que `choose` retient, et
    /// renvoie leur nombre. Sans place, le reste attend le bloc suivant.
    pub(crate) fn changes(
        &mut self,
        choose: impl Fn(Param) -> Option<u32>,
        events: &mut [ParamEvent],
    ) -> usize {
        let mut count = 0;
        for follower in &mut self.followers {
            if follower.sent != follower.value
                && let Some(value) = follower.value
                && let Some(id) = choose(follower.lane.param)
                && let Some(event) = events.get_mut(count)
            {
                *event = ParamEvent { id, value };
                follower.sent = follower.value;
                count += 1;
            }
        }
        count
    }
}

/// Réglage d'un plugin changé par une courbe, au début du bloc.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ParamEvent {
    pub id: u32,
    pub value: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lane_is_straight_between_its_points_and_flat_outside() {
        let lane = AutomationLane::new(
            Param::Gain,
            false,
            vec![
                (300, 0.0),
                (100, -6.0),
                (200, 6.0),
                (300, -3.0),
                (50, f64::NAN),
            ],
        );
        for (position, value) in [
            (0, -6.0),
            (150, 0.0),
            (200, 6.0),
            (250, 3.0),
            // Deux points au même instant : une marche.
            (300, -3.0),
            (9_000, -3.0),
        ] {
            assert_eq!(lane.value_at(position), Some(value));
        }
        let empty = AutomationLane::new(Param::Pan, false, Vec::new());
        assert_eq!(empty.value_at(0), None);
    }

    #[test]
    fn frequencies_move_by_octaves_and_choices_by_whole_steps() {
        let points = vec![(0, 100.0), (100, 1_600.0)];
        let lane = AutomationLane::new(
            Param::Effect(EffectParam::Band(3, crate::effects::BandParam::Frequency)),
            false,
            points.clone(),
        );
        assert!((lane.value_at(50).unwrap() - 400.0).abs() < 1.0e-9);
        let lane =
            AutomationLane::new(Param::Instrument { id: 1 }, true, vec![(0, 0.0), (10, 3.0)]);
        assert_eq!(lane.value_at(4), Some(1.0));
        // Une durée du moteur de sons suit la course de son bouton.
        let attack = sound::Param::Envelope(0, sound::EnvelopeParam::Attack);
        let lane = AutomationLane::new(Param::Sound(attack), false, vec![(0, 0.0), (10, 8.0)]);
        assert!((lane.value_at(5).unwrap() - 1.0).abs() < 1.0e-9);
    }

    #[test]
    fn a_delayed_stage_hears_the_end_of_the_loop_after_the_jump() {
        let mut clock = Clock::new();
        clock.start(1_000);
        assert_eq!((clock.heard(0), clock.heard(50)), (1_000, 1_000));
        clock.advance(1_064, 1_064);
        assert_eq!((clock.heard(50), clock.heard(500)), (1_014, 1_000));
        clock.advance(1_100, 200);
        assert_eq!((clock.heard(0), clock.heard(30)), (200, 1_070));
        clock.advance(264, 264);
        assert_eq!((clock.heard(64), clock.heard(70)), (200, 1_094));
    }

    #[test]
    fn a_plugin_is_told_only_what_changed() {
        let lane = |id, points| AutomationLane::new(Param::Plugin { slot: 0, id }, false, points);
        let mut automation =
            Automation::new([lane(1, vec![(0, 0.0), (100, 1.0)]), lane(2, vec![(0, 5.0)])]);
        let mut clock = Clock::new();
        let mut events = [ParamEvent::default(); 4];
        let mut changes = |automation: &mut Automation, clock: &Clock| {
            automation.follow(clock, |_| 0);
            let count = automation.changes(
                |param| match param {
                    Param::Plugin { slot: 0, id } => Some(id),
                    _ => None,
                },
                &mut events,
            );
            events[..count].to_vec()
        };
        assert_eq!(changes(&mut automation, &clock).len(), 2);
        clock.advance(50, 50);
        assert_eq!(
            changes(&mut automation, &clock),
            [ParamEvent { id: 1, value: 0.5 }]
        );
        automation.forget_sent();
        assert_eq!(changes(&mut automation, &clock).len(), 2);
    }
}

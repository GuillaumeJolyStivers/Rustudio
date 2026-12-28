//! Molette de hauteur et contrôleurs MIDI d'une piste.
//!
//! Une valeur tient jusqu'à la suivante, comme les messages d'un clavier : un geste
//! enregistré est rejoué tel quel.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

/// Demi-tons parcourus par la molette de hauteur, de chaque côté.
pub const BEND_SEMITONES: f32 = 2.0;

/// Molette de hauteur, ou contrôleur MIDI numéroté.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Controller(u8);

impl Controller {
    /// Nombre de contrôleurs distincts.
    pub const COUNT: usize = 130;
    pub const MODULATION: Self = Self(1);
    pub const VOLUME: Self = Self(7);
    pub const PAN: Self = Self(10);
    pub const EXPRESSION: Self = Self(11);
    pub const BRIGHTNESS: Self = Self(74);
    pub const PITCH_BEND: Self = Self(128);
    /// Pression des doigts sur les touches enfoncées, commune à tout le clavier.
    pub const PRESSURE: Self = Self(129);

    /// Contrôleur MIDI de ce numéro. `None` pour ceux qui n'ont pas de sens isolés :
    /// banques, réglages en plusieurs messages, et ordres d'arrêt. La pédale de
    /// maintien n'en est pas un non plus : elle prolonge déjà les notes.
    pub fn change(number: u8) -> Option<Self> {
        let special = matches!(number, 0 | 6 | 32 | 38 | 64 | 96..=101 | 120..);
        (!special).then_some(Self(number))
    }

    /// Tous les contrôleurs, y compris ceux que [`Self::change`] refuse, toujours au
    /// repos.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT as u8).map(Self)
    }

    /// Vrai pour une valeur lue dans un fichier.
    pub fn is_valid(self) -> bool {
        matches!(self, Self::PITCH_BEND | Self::PRESSURE) || Self::change(self.0).is_some()
    }

    /// Numéro MIDI ; `None` pour la molette de hauteur et la pression, qui ont leurs
    /// propres messages.
    pub fn number(self) -> Option<u8> {
        (self.0 < 128).then_some(self.0)
    }

    /// Rang, sous [`Self::COUNT`].
    pub fn index(self) -> usize {
        usize::from(self.0).min(Self::COUNT - 1)
    }

    /// Valeurs permises : autour de 0 pour la molette, à partir de 0 sinon.
    pub fn range(self) -> RangeInclusive<f32> {
        if self == Self::PITCH_BEND {
            -1.0..=1.0
        } else {
            0.0..=1.0
        }
    }

    /// Valeur au repos, celle d'un instrument qui n'a rien reçu.
    pub fn rest(self) -> f32 {
        match self {
            Self::VOLUME => 100.0 / 127.0,
            Self::PAN | Self::BRIGHTNESS => 64.0 / 127.0,
            Self::EXPRESSION => 1.0,
            _ => 0.0,
        }
    }

    /// Ramène `value` dans la plage permise ; le repos si ce n'est pas un nombre.
    pub fn clamp(self, value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(*self.range().start(), *self.range().end())
        } else {
            self.rest()
        }
    }
}

/// Valeur de chaque contrôleur, par rang.
pub type ControlValues = [f32; Controller::COUNT];

/// Tous les contrôleurs au repos.
pub fn controls_at_rest() -> ControlValues {
    std::array::from_fn(|index| Controller(index as u8).rest())
}

/// Changement placé sur la timeline, en échantillons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlPoint {
    pub time: u64,
    pub controller: Controller,
    pub value: f32,
}

/// Changement à l'intérieur d'un bloc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlEvent {
    /// Échantillons depuis le début du bloc.
    pub time: u32,
    pub controller: Controller,
    pub value: f32,
}

/// Points d'un même contrôleur, triés, un seul par instant.
#[derive(Debug, Clone)]
pub(crate) struct Lane {
    controller: Controller,
    points: Vec<(u64, f32)>,
}

/// Range les points par contrôleur. À instant égal, le dernier donné l'emporte.
pub(crate) fn lanes(mut points: Vec<ControlPoint>) -> Vec<Lane> {
    // Tri stable : l'ordre donné départage.
    points.sort_by_key(|point| (point.controller, point.time));
    let mut lanes: Vec<Lane> = Vec::new();
    for point in points {
        let value = point.controller.clamp(point.value);
        if lanes
            .last()
            .is_none_or(|lane| lane.controller != point.controller)
        {
            lanes.push(Lane {
                controller: point.controller,
                points: Vec::new(),
            });
        }
        if let Some(lane) = lanes.last_mut() {
            match lane.points.last_mut() {
                Some(last) if last.0 == point.time => last.1 = value,
                _ => lane.points.push((point.time, value)),
            }
        }
    }
    lanes
}

const MAX_EVENTS: usize = 256;

/// Décide, bloc par bloc, ce que l'instrument d'une piste doit recevoir.
///
/// La valeur due est recalculée à chaque bloc et comparée à la dernière transmise :
/// un saut, une boucle, un nouveau contenu ou un bloc trop chargé se rattrapent sans
/// cas particulier.
pub(crate) struct ControlPlayer {
    /// Dernières valeurs transmises à l'instrument.
    sent: ControlValues,
    /// Position des molettes de l'utilisateur, entendue faute de courbe.
    live: ControlValues,
    /// Bougés à la main depuis le départ : la courbe se tait jusqu'à l'arrêt.
    touched: [bool; Controller::COUNT],
    /// Faux si tout est au repos ou déjà transmis, sans courbe.
    pending: bool,
    /// Position attendue si la lecture continue sans saut.
    expected: Option<u64>,
    events: [ControlEvent; MAX_EVENTS],
}

impl ControlPlayer {
    pub fn new() -> Self {
        Self {
            sent: controls_at_rest(),
            live: controls_at_rest(),
            touched: [false; Controller::COUNT],
            pending: false,
            expected: None,
            events: [ControlEvent {
                time: 0,
                controller: Controller::PITCH_BEND,
                value: 0.0,
            }; MAX_EVENTS],
        }
    }

    /// L'instrument est neuf : il n'a encore rien reçu.
    pub fn reset(&mut self) {
        self.sent = controls_at_rest();
        self.pending = true;
    }

    /// Molette bougée par l'utilisateur.
    pub fn set(&mut self, controller: Controller, value: f32) {
        self.live[controller.index()] = controller.clamp(value);
        self.touched[controller.index()] = true;
        self.pending = true;
    }

    /// Remplace la position de toutes les molettes de l'utilisateur.
    pub fn set_all(&mut self, values: &ControlValues) {
        self.live = *values;
        self.touched = [false; Controller::COUNT];
        self.pending = true;
    }

    /// Changements du bloc, triés par temps. `timeline` : courbes et position de la
    /// lecture ; `None` si elle est muette. Temps réel.
    pub fn advance(&mut self, timeline: Option<(&[Lane], u64)>, frames: usize) -> &[ControlEvent] {
        let (lanes, position) = timeline.unwrap_or((&[], 0));
        if timeline.is_none() || self.expected != Some(position) {
            self.touched = [false; Controller::COUNT];
        }
        let end = position + frames as u64;
        self.expected = timeline.map(|_| end);
        if lanes.is_empty() && !self.pending {
            return &[];
        }

        let mut due = self.live;
        for lane in lanes.iter().filter(|lane| !self.is_touched(lane)) {
            let next = lane.points.partition_point(|(time, _)| *time <= position);
            if let Some((_, value)) = next.checked_sub(1).and_then(|last| lane.points.get(last)) {
                due[lane.controller.index()] = *value;
            }
        }
        let mut count = 0;
        for (index, value) in due.into_iter().enumerate() {
            self.push(&mut count, 0, Controller(index as u8), value);
        }
        for lane in lanes {
            if self.is_touched(lane) {
                continue;
            }
            let next = lane.points.partition_point(|(time, _)| *time <= position);
            for (time, value) in lane.points[next..]
                .iter()
                .take_while(|(time, _)| *time < end)
            {
                let time = (*time - position) as u32;
                self.push(&mut count, time, lane.controller, *value);
            }
        }
        // Avec des courbes, il faudra revenir au repos quand elles se tairont.
        self.pending = !lanes.is_empty() || count == MAX_EVENTS;
        let events = &mut self.events[..count];
        // Tri sur place, sans allocation.
        events.sort_unstable_by_key(|event| (event.time, event.controller));
        events
    }

    fn is_touched(&self, lane: &Lane) -> bool {
        self.touched[lane.controller.index()]
    }

    /// Sans place, la valeur reste due au bloc suivant.
    fn push(&mut self, count: &mut usize, time: u32, controller: Controller, value: f32) {
        let sent = &mut self.sent[controller.index()];
        if *sent != value
            && let Some(slot) = self.events.get_mut(*count)
        {
            *slot = ControlEvent {
                time,
                controller,
                value,
            };
            *sent = value;
            *count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEND: Controller = Controller::PITCH_BEND;
    const MODULATION: Controller = Controller::MODULATION;

    fn point(time: u64, controller: Controller, value: f32) -> ControlPoint {
        ControlPoint {
            time,
            controller,
            value,
        }
    }

    fn run(player: &mut ControlPlayer, lanes: &[Lane], from: u64) -> Vec<(u64, Controller, f32)> {
        let events = player.advance(Some((lanes, from)), 128).iter();
        events
            .map(|event| (from + u64::from(event.time), event.controller, event.value))
            .collect()
    }

    #[test]
    fn values_are_sent_on_their_sample_and_caught_up_after_a_jump() {
        let lanes = lanes(vec![
            point(200, BEND, 0.0),
            point(10, BEND, 0.5),
            point(20, MODULATION, 0.25),
            point(10, BEND, 1.0),
        ]);
        let mut player = ControlPlayer::new();
        assert_eq!(
            run(&mut player, &lanes, 0),
            [(10, BEND, 1.0), (20, MODULATION, 0.25)]
        );
        assert_eq!(run(&mut player, &lanes, 128), [(200, BEND, 0.0)]);
        // Retour en arrière : seule la molette a changé depuis.
        assert_eq!(run(&mut player, &lanes, 50), [(50, BEND, 1.0)]);
        // Avant tout point, et à l'arrêt : le repos.
        assert_eq!(player.advance(None, 128).len(), 2);
        assert!(player.advance(None, 128).is_empty());
    }

    #[test]
    fn the_user_takes_over_until_the_next_start() {
        let lanes = lanes(vec![point(0, BEND, 1.0), point(300, BEND, -1.0)]);
        let mut player = ControlPlayer::new();
        assert_eq!(run(&mut player, &lanes, 0), [(0, BEND, 1.0)]);
        player.set(BEND, 0.25);
        assert_eq!(run(&mut player, &lanes, 128), [(128, BEND, 0.25)]);
        assert_eq!(run(&mut player, &lanes, 256), []);
        assert_eq!(run(&mut player, &lanes, 0), [(0, BEND, 1.0)]);
        assert_eq!(player.advance(None, 128)[0].value, 0.25);
    }

    #[test]
    fn a_crowded_block_catches_up() {
        let points = (0..120_u8)
            .filter_map(Controller::change)
            .flat_map(|controller| {
                (1..10).map(move |time| point(time, controller, 0.05 * time as f32))
            })
            .collect();
        let lanes = lanes(points);
        let mut player = ControlPlayer::new();
        assert_eq!(run(&mut player, &lanes, 0).len(), MAX_EVENTS);
        run(&mut player, &lanes, 128);
        assert!(run(&mut player, &lanes, 256).is_empty());
        for lane in &lanes {
            assert_eq!(player.sent[lane.controller.index()], 0.05 * 9.0);
        }
    }

    #[test]
    fn only_continuous_controllers_are_kept() {
        for number in [0, 6, 64, 101, 120, 123, 127, 200] {
            assert_eq!(Controller::change(number), None);
        }
        assert_eq!(Controller::change(1), Some(MODULATION));
        assert!(BEND.is_valid() && !Controller(64).is_valid() && !Controller(255).is_valid());
        assert_eq!((BEND.number(), BEND.clamp(-3.0)), (None, -1.0));
    }
}

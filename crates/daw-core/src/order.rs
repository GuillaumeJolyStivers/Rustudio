//! Ordre dans lequel le son traverse les effets et les plugins d'une tranche.

use serde::{Deserialize, Serialize};

use crate::effects::EffectKind;
use crate::plugin::MAX_PLUGINS;

/// Nombre d'étapes d'une tranche, toutes présentes même coupées.
pub const STEPS: usize = EffectKind::ALL.len() + MAX_PLUGINS;

/// Étape d'une tranche.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Step {
    Effect(EffectKind),
    /// Plugin de ce rang dans la liste de la tranche. Le rang ne dit rien de l'ordre.
    Plugin(u8),
}

/// Chaque étape y figure une fois et une seule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Step>", into = "Vec<Step>")]
pub struct Order([Step; STEPS]);

impl Default for Order {
    /// Les plugins d'abord : l'ordre fixe des premières versions.
    fn default() -> Self {
        Self(std::array::from_fn(|index| {
            match index.checked_sub(MAX_PLUGINS) {
                None => Step::Plugin(index as u8),
                Some(rank) => Step::Effect(EffectKind::ALL[rank]),
            }
        }))
    }
}

impl From<Vec<Step>> for Order {
    /// Écarte ce qui est inconnu ou en double. Ce qui manque se place après ce qui le
    /// précède d'habitude.
    fn from(saved: Vec<Step>) -> Self {
        let usual = Self::default().0;
        let mut steps: Vec<Step> = Vec::with_capacity(STEPS);
        for step in saved {
            if usual.contains(&step) && !steps.contains(&step) {
                steps.push(step);
            }
        }
        for (rank, step) in usual.iter().enumerate() {
            if !steps.contains(step) {
                let before = rank.checked_sub(1).map(|before| usual[before]);
                let place = before.and_then(|before| steps.iter().position(|s| *s == before));
                steps.insert(place.map_or(0, |place| place + 1), *step);
            }
        }
        Self(std::array::from_fn(|index| steps[index]))
    }
}

impl From<Order> for Vec<Step> {
    fn from(order: Order) -> Self {
        order.0.to_vec()
    }
}

impl Order {
    pub fn steps(&self) -> &[Step; STEPS] {
        &self.0
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn rank(&self, step: Step) -> Option<usize> {
        self.0.iter().position(|known| *known == step)
    }

    /// Place `step` juste avant `next`, ou à la fin.
    pub fn move_before(&mut self, step: Step, next: Option<Step>) {
        let Some(from) = self.rank(step) else {
            return;
        };
        let to = match next {
            Some(next) if next == step => return,
            Some(next) => match self.rank(next) {
                Some(to) => to,
                None => return,
            },
            None => STEPS,
        };
        if from < to {
            self.0[from..to].rotate_left(1);
        } else {
            self.0[to..=from].rotate_right(1);
        }
    }

    /// Un plugin s'ajoute au bout de la liste : il passe juste après le précédent, ou en
    /// tête s'il est le premier.
    pub fn add_plugin(&mut self, slot: usize) {
        let before = slot.checked_sub(1);
        let before = before.and_then(|before| self.rank(Step::Plugin(before as u8)));
        let next = self.0.get(before.map_or(0, |rank| rank + 1)).copied();
        self.move_before(Step::Plugin(slot as u8), next);
    }

    /// Le plugin `slot` quitte la liste : les suivants changent de rang, pas de place.
    pub fn remove_plugin(&mut self, slot: usize) {
        let slot = slot as u8;
        let last = MAX_PLUGINS as u8 - 1;
        for step in &mut self.0 {
            if let Step::Plugin(rank) = step {
                *rank = match (*rank).cmp(&slot) {
                    std::cmp::Ordering::Less => *rank,
                    std::cmp::Ordering::Equal => last,
                    std::cmp::Ordering::Greater => *rank - 1,
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: Step = Step::Effect(EffectKind::Gate);
    const REVERB: Step = Step::Effect(EffectKind::Reverb);

    #[test]
    fn steps_move_and_none_is_ever_lost() {
        let mut order = Order::default();
        order.move_before(REVERB, Some(Step::Plugin(0)));
        assert_eq!(order.rank(REVERB), Some(0));
        order.move_before(Step::Plugin(0), None);
        assert_eq!(order.steps()[STEPS - 1], Step::Plugin(0));
        order.move_before(GATE, Some(GATE));
        order.move_before(GATE, Some(Step::Plugin(99)));
        order.move_before(Step::Plugin(99), None);
        for step in Order::default().steps() {
            assert!(order.rank(*step).is_some());
        }
        order.move_before(REVERB, None);
        order.move_before(Step::Plugin(0), Some(Step::Plugin(1)));
        assert!(order.is_default());
    }

    #[test]
    fn plugins_keep_their_place_when_one_leaves() {
        let mut order = Order::default();
        order.move_before(Step::Plugin(2), None);
        order.remove_plugin(0);
        assert_eq!(order.steps()[STEPS - 1], Step::Plugin(1));
        // Le suivant se range derrière le dernier, où qu'il soit.
        order.add_plugin(2);
        assert_eq!(
            order.steps()[STEPS - 2..],
            [Step::Plugin(1), Step::Plugin(2)]
        );
    }

    #[test]
    fn the_order_is_saved_only_when_it_was_chosen() {
        let mut settings = crate::effects::EffectSettings::default();
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(!saved.contains("order"));
        settings.order.move_before(REVERB, Some(Step::Plugin(1)));
        let saved = serde_json::to_string(&settings).unwrap();
        let read: crate::effects::EffectSettings = serde_json::from_str(&saved).unwrap();
        assert_eq!(read, settings);
    }

    #[test]
    fn a_damaged_list_is_completed() {
        assert!(Order::from(vec![]).is_default());
        let order = Order::from(vec![REVERB, Step::Plugin(200), GATE, REVERB]);
        for step in Order::default().steps() {
            assert!(order.rank(*step).is_some());
        }
        assert!(order.rank(REVERB) < order.rank(GATE));
    }
}

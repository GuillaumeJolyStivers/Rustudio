//! Chemins des bus : chacun va au mixage général ou dans un autre bus, et peut envoyer
//! une copie de son son ailleurs.
//!
//! Un bus se calcule après ceux qui l'alimentent : son étage est la longueur de la plus
//! longue chaîne qui y mène. Les bus d'un étage ont le même retard ; un son qui saute des
//! étages attend le leur, pour rester aligné.

use crate::channel::GAIN_SMOOTHING_SECONDS;
use crate::dsp::Smoother;
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES};
use crate::plugin::is_audible;
use crate::track::{Mix, Outputs};

/// Nombre de bus qui peuvent se suivre.
pub const MAX_BUS_CHAIN: usize = 4;

/// Étage et ordre de calcul de chaque bus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Plan {
    levels: [u8; MAX_BUSES],
    order: [u8; MAX_BUSES],
    /// Bus acceptés à l'entrée de chacun, un par bit.
    feeds: [u16; MAX_BUSES],
}

impl Plan {
    const DIRECT: Self = {
        let mut order = [0; MAX_BUSES];
        let mut index = 0;
        while index < MAX_BUSES {
            order[index] = index as u8;
            index += 1;
        }
        Self {
            levels: [0; MAX_BUSES],
            order,
            feeds: [0; MAX_BUSES],
        }
    };

    /// Range les bus. Un chemin qui ferme un cercle, ou une chaîne trop longue, est
    /// refusé. Travail borné, sans allocation.
    fn new(linked: impl Fn(usize, usize) -> bool) -> Self {
        let mut plan = Self::DIRECT;
        for from in 0..MAX_BUSES {
            for to in 0..MAX_BUSES {
                if from == to || !linked(from, to) {
                    continue;
                }
                plan.feeds[to] |= 1 << from;
                match levels(&plan.feeds) {
                    Some(levels) => plan.levels = levels,
                    None => plan.feeds[to] &= !(1 << from),
                }
            }
        }
        let mut rank = 0;
        for level in 0..MAX_BUS_CHAIN {
            for bus in 0..MAX_BUSES {
                if plan.level(bus) == level {
                    plan.order[rank] = bus as u8;
                    rank += 1;
                }
            }
        }
        plan
    }

    pub fn level(&self, bus: usize) -> usize {
        usize::from(self.levels[bus])
    }

    #[cfg(test)]
    fn at(&self, rank: usize) -> usize {
        usize::from(self.order[rank])
    }

    /// Bus de chaque étage, dans l'ordre : ceux d'un étage ne dépendent pas l'un de
    /// l'autre.
    pub fn stages(&self) -> impl Iterator<Item = &[u8]> {
        let level = |bus: &u8| self.levels[usize::from(*bus)];
        self.order.chunk_by(move |a, b| level(a) == level(b))
    }

    pub fn same_levels(&self, other: &Self) -> bool {
        self.levels == other.levels
    }

    fn accepts(&self, from: usize, to: usize) -> bool {
        self.feeds[to] & (1 << from) != 0
    }
}

/// Vrai si tous ces chemins, donnés par le bus de départ puis celui d'arrivée, peuvent
/// exister ensemble : aucun cercle, et pas plus de [`MAX_BUS_CHAIN`] bus à la suite.
pub fn bus_links_fit(linked: impl Fn(usize, usize) -> bool) -> bool {
    let feeds = std::array::from_fn(|to| {
        let from = (0..MAX_BUSES).filter(|from| linked(*from, to));
        from.fold(0, |feeds, from| feeds | 1 << from)
    });
    levels(&feeds).is_some()
}

/// Étage de chaque bus. `None` : un cercle, ou une chaîne trop longue.
fn levels(feeds: &[u16; MAX_BUSES]) -> Option<[u8; MAX_BUSES]> {
    let mut levels = [0; MAX_BUSES];
    let mut placed = 0_u16;
    for level in 0..MAX_BUS_CHAIN {
        let before = placed;
        for (bus, feeds) in feeds.iter().enumerate() {
            if before & (1 << bus) == 0 && feeds & !before == 0 {
                levels[bus] = level as u8;
                placed |= 1 << bus;
            }
        }
    }
    (placed == u16::MAX).then_some(levels)
}

/// Sortie et départs d'un bus.
struct Route {
    output: Option<usize>,
    sends: [f32; MAX_BUSES],
    to_master: Smoother,
    to_buses: [Smoother; MAX_BUSES],
}

/// Son arrivé en avance dans une tranche : écrit à la place où il sera attendu.
struct Waiting {
    ring: Box<[[f32; 2]]>,
    at: usize,
    /// Échantillons à lire avant que tout soit sorti.
    pending: usize,
}

impl Waiting {
    fn new(capacity: usize) -> Self {
        Self {
            ring: vec![[0.0; 2]; capacity + INTERNAL_BLOCK].into_boxed_slice(),
            at: 0,
            pending: 0,
        }
    }

    fn add(&mut self, wait: usize, sound: impl ExactSizeIterator<Item = [f32; 2]>) {
        let length = self.ring.len();
        self.pending = self.pending.max(wait + sound.len());
        let mut at = (self.at + wait) % length;
        for [left, right] in sound {
            let slot = &mut self.ring[at];
            slot[0] += left;
            slot[1] += right;
            at = if at + 1 == length { 0 } else { at + 1 };
        }
    }

    fn take(&mut self, frames: usize, mix: &mut Mix) {
        if self.pending == 0 {
            return;
        }
        self.pending = self.pending.saturating_sub(frames);
        let output = mix.left[..frames].iter_mut().zip(&mut mix.right[..frames]);
        for (left, right) in output {
            let sound = std::mem::take(&mut self.ring[self.at]);
            *left += sound[0];
            *right += sound[1];
            self.at = if self.at + 1 == self.ring.len() {
                0
            } else {
                self.at + 1
            };
        }
        mix.fed |= is_audible(&mix.left[..frames], &mix.right[..frames]);
    }

    fn clear(&mut self) {
        if self.pending > 0 {
            self.ring.fill([0.0; 2]);
            self.pending = 0;
        }
    }
}

pub(crate) struct BusRoutes {
    routes: Box<[Route]>,
    plan: Plan,
    /// Retard de chaque étage.
    latencies: [usize; MAX_BUS_CHAIN],
    /// Un par bus, puis le mixage général.
    waiting: Box<[Waiting]>,
}

impl BusRoutes {
    /// `stage` : plus long retard d'un étage.
    pub fn new(sample_rate: f32, stage: usize) -> Self {
        let level = |value| Smoother::new(value, GAIN_SMOOTHING_SECONDS, sample_rate);
        let route = |_| Route {
            output: None,
            sends: [0.0; MAX_BUSES],
            to_master: level(1.0),
            to_buses: std::array::from_fn(|_| level(0.0)),
        };
        Self {
            routes: (0..MAX_BUSES).map(route).collect(),
            plan: Plan::DIRECT,
            latencies: [0; MAX_BUS_CHAIN],
            waiting: (0..=MAX_BUSES)
                .map(|_| Waiting::new((MAX_BUS_CHAIN - 1) * stage))
                .collect(),
        }
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Ce que deviendrait le plan si la sortie ou un départ de `bus` changeait.
    fn plan_with(&self, bus: usize, changed: impl Fn(usize, bool) -> bool) -> Plan {
        Plan::new(|from, to| {
            let route = &self.routes[from];
            let linked = route.output == Some(to) || route.sends[to] > 0.0;
            if from == bus {
                changed(to, linked)
            } else {
                linked
            }
        })
    }

    pub fn plan_with_output(&self, bus: usize, output: Option<usize>) -> Plan {
        self.plan_with(bus, |to, _| {
            output == Some(to) || self.routes[bus].sends[to] > 0.0
        })
    }

    pub fn plan_with_send(&self, bus: usize, target: usize, gain: f32) -> Plan {
        self.plan_with(bus, |to, linked| {
            if to == target {
                gain > 0.0 || self.routes[bus].output == Some(to)
            } else {
                linked
            }
        })
    }

    /// Un bus inconnu équivaut au mixage général.
    pub fn set_output(&mut self, bus: usize, output: Option<usize>) {
        if bus < MAX_BUSES {
            let output = output.filter(|output| *output < MAX_BUSES);
            self.plan = self.plan_with_output(bus, output);
            self.routes[bus].output = output;
            self.update_targets();
        }
    }

    pub fn set_send(&mut self, bus: usize, to: usize, gain: f32) {
        if bus < MAX_BUSES && to < MAX_BUSES && gain.is_finite() {
            self.plan = self.plan_with_send(bus, to, gain);
            self.routes[bus].sends[to] = gain.max(0.0);
            self.update_targets();
        }
    }

    fn update_targets(&mut self) {
        for (from, route) in self.routes.iter_mut().enumerate() {
            let accepted = |to: usize| self.plan.accepts(from, to);
            let main = route.output.filter(|to| accepted(*to));
            // Une sortie refusée se fait quand même entendre.
            let level = if main.is_none() { 1.0 } else { 0.0 };
            route.to_master.set_target(level);
            for (to, level) in route.to_buses.iter_mut().enumerate() {
                let output = if main == Some(to) { 1.0 } else { 0.0 };
                let send = if accepted(to) { route.sends[to] } else { 0.0 };
                level.set_target(output + send);
            }
        }
    }

    pub fn set_latencies(&mut self, latencies: [usize; MAX_BUS_CHAIN]) {
        if latencies != self.latencies {
            self.latencies = latencies;
            self.waiting.iter_mut().for_each(Waiting::clear);
        }
    }

    pub fn is_ringing(&self) -> bool {
        self.waiting.iter().any(|waiting| waiting.pending > 0)
    }

    /// Le son des pistes arrive en même temps partout : celui des bus d'un étage plus
    /// lointain attend.
    pub fn delay_tracks(&mut self, buses: &mut [Mix; MAX_BUSES], frames: usize) {
        for (bus, mix) in buses.iter_mut().enumerate() {
            let wait = self.latencies[..self.plan.level(bus)].iter().sum();
            if wait > 0 && mix.fed {
                let sound = mix.left[..frames].iter().zip(&mix.right[..frames]);
                self.waiting[bus].add(wait, sound.map(|(left, right)| [*left, *right]));
                *mix = Mix::SILENCE;
            }
        }
    }

    /// Ajoute à l'entrée d'un bus ce qui y attendait.
    pub fn collect(&mut self, bus: usize, frames: usize, mix: &mut Mix) {
        self.waiting[bus].take(frames, mix);
    }

    pub fn collect_master(&mut self, frames: usize, mix: &mut Mix) {
        self.waiting[MAX_BUSES].take(frames, mix);
    }

    /// Envoie le son que `bus` vient de produire. Temps réel.
    pub fn send(&mut self, bus: usize, left: &[f32], right: &[f32], outputs: &mut Outputs) {
        let route = &mut self.routes[bus];
        let level = self.plan.level(bus);
        for (to, gain) in route.to_buses.iter_mut().enumerate() {
            if gain.is_at(0.0) {
                continue;
            }
            let target = self.plan.level(to);
            if target <= level {
                // Un ancien chemin qui remonte : déjà calculé.
                gain.snap();
                continue;
            }
            let wait = self.latencies[level + 1..target].iter().sum();
            let mix = &mut outputs.buses[to];
            deliver(&mut self.waiting[to], wait, mix, left, right, gain);
        }
        let wait = self.latencies[level + 1..].iter().sum();
        let (waiting, mix) = (&mut self.waiting[MAX_BUSES], &mut outputs.master);
        deliver(waiting, wait, mix, left, right, &mut route.to_master);
    }

    /// Prend les niveaux sans transition : ce bus est silencieux.
    pub fn settle(&mut self, bus: usize) {
        let route = &mut self.routes[bus];
        route.to_master.snap();
        route.to_buses.iter_mut().for_each(Smoother::snap);
    }
}

fn deliver(
    waiting: &mut Waiting,
    wait: usize,
    mix: &mut Mix,
    left: &[f32],
    right: &[f32],
    gain: &mut Smoother,
) {
    if wait == 0 {
        mix.add(left, right, gain);
    } else if !gain.is_at(0.0) {
        let sound = left.iter().zip(right).map(|(left, right)| {
            let gain = gain.next_value();
            [left * gain, right * gain]
        });
        waiting.add(wait, sound);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bus_comes_after_those_that_feed_it() {
        // 3 → 1 → 0, et 3 → 0 directement ; 2 seul.
        let links = [(3, 1), (1, 0), (3, 0)];
        let plan = Plan::new(|from, to| links.contains(&(from, to)));
        assert_eq!([0, 1, 2, 3].map(|bus| plan.level(bus)), [2, 1, 0, 0]);
        let place = |bus| (0..MAX_BUSES).position(|rank| plan.at(rank) == bus);
        assert!(place(3) < place(1) && place(1) < place(0));
        assert_eq!(Plan::new(|_, _| false), Plan::DIRECT);
    }

    #[test]
    fn circles_and_long_chains_are_refused() {
        let circle = [(0, 1), (1, 2), (2, 0)];
        let plan = Plan::new(|from, to| circle.contains(&(from, to)) || from == to);
        assert!(plan.accepts(0, 1) && plan.accepts(1, 2));
        assert!(!plan.accepts(2, 0) && !plan.accepts(5, 5));
        // Une chaîne de tous les bus s'arrête au quatrième.
        let plan = Plan::new(|from, to| to == from + 1);
        assert!(plan.accepts(2, 3) && !plan.accepts(3, 4) && plan.accepts(4, 5));
        // Tous vers tous : rien ne boucle, et le plan reste complet.
        let plan = Plan::new(|_, _| true);
        let mut order = plan.order;
        order.sort_unstable();
        assert_eq!(order, Plan::DIRECT.order);
    }
}

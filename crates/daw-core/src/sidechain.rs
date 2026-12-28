//! Compresseurs pilotés par une autre piste.
//!
//! Une piste qui en pilote une autre doit être calculée avant elle. Les bus et le
//! mixage général viennent toujours après toutes les pistes ; pour eux, le son du
//! pilote est retardé d'autant que le leur.

use crate::effects::Delay;
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES, MAX_TRACKS};
use crate::plugin::is_audible;
use crate::scope::Scope;

/// Rang du mixage général après les bus.
pub(crate) const MASTER: usize = MAX_BUSES;

/// Son d'un pilote sur un morceau de bloc.
#[derive(Clone, Copy)]
pub(crate) struct Key<'a> {
    pub left: &'a [f32],
    pub right: &'a [f32],
    pub sounding: bool,
}

/// Copie de ce que produit une piste, après ses effets et avant son volume : une
/// piste muette pilote encore.
pub(crate) struct Tap {
    left: [f32; INTERNAL_BLOCK],
    right: [f32; INTERNAL_BLOCK],
    sounding: bool,
}

impl Tap {
    const SILENCE: Self = Self {
        left: [0.0; INTERNAL_BLOCK],
        right: [0.0; INTERNAL_BLOCK],
        sounding: false,
    };

    /// `None` : la piste est silencieuse.
    pub fn record(&mut self, sound: Option<(&[f32], &[f32])>) {
        match sound {
            Some((left, right)) => {
                self.left[..left.len()].copy_from_slice(left);
                self.right[..right.len()].copy_from_slice(right);
            }
            None => {
                self.left.fill(0.0);
                self.right.fill(0.0);
            }
        }
        self.sounding = sound.is_some();
    }

    fn key(&self, frames: usize) -> Key<'_> {
        Key {
            left: &self.left[..frames],
            right: &self.right[..frames],
            sounding: self.sounding,
        }
    }
}

/// Ce qu'une tranche échange avec les autres.
#[derive(Default)]
pub(crate) struct Links<'a> {
    pub key: Option<Key<'a>>,
    pub tap: Option<&'a mut Tap>,
    /// Où copier le son qui sort de l'égaliseur.
    pub scope: Option<&'a mut Scope>,
}

/// Pilote d'un bus ou du mixage général.
struct Late {
    driver: Option<usize>,
    delay: Delay,
    delayed: Tap,
}

pub(crate) struct Sidechains {
    /// Rangs des pistes, chacune après son pilote.
    order: Box<[u8]>,
    drivers: Box<[Option<u8>]>,
    /// Pistes dont le son sert à une autre tranche.
    driving: Box<[bool]>,
    taps: Box<[Tap]>,
    /// Bus, puis mixage général.
    late: Box<[Late]>,
}

impl Sidechains {
    /// `stage` : plus long retard d'un étage du mixeur.
    pub fn new(stage: usize) -> Self {
        let late = (0..=MASTER).map(|rank| Late {
            driver: None,
            delay: Delay::new(if rank == MASTER { 2 * stage } else { stage }),
            delayed: Tap::SILENCE,
        });
        Self {
            order: (0..MAX_TRACKS).map(|track| track as u8).collect(),
            drivers: vec![None; MAX_TRACKS].into_boxed_slice(),
            driving: vec![false; MAX_TRACKS].into_boxed_slice(),
            taps: (0..MAX_TRACKS).map(|_| Tap::SILENCE).collect(),
            late: late.collect(),
        }
    }

    /// Relit qui pilote qui et range les pistes. Un cercle est coupé : la piste où il
    /// se referme suit alors son propre son. Temps réel.
    pub fn connect(
        &mut self,
        track: impl Fn(usize) -> Option<usize>,
        late: impl Fn(usize) -> Option<usize>,
    ) {
        let known = |driver: &usize| *driver < MAX_TRACKS;
        for (index, driver) in self.drivers.iter_mut().enumerate() {
            *driver = track(index).filter(known).map(|driver| driver as u8);
        }
        let (mut placed, mut climbed) = ([false; MAX_TRACKS], [false; MAX_TRACKS]);
        let mut chain = [0_u8; MAX_TRACKS];
        let mut count = 0;
        for start in 0..MAX_TRACKS {
            // Remonte de pilote en pilote, puis range dans l'autre sens.
            let mut depth = 0;
            let mut next = Some(start as u8);
            while let Some(at) = next.map(usize::from).filter(|at| !placed[*at]) {
                if climbed[at] {
                    self.drivers[usize::from(chain[depth - 1])] = None;
                    break;
                }
                climbed[at] = true;
                chain[depth] = at as u8;
                depth += 1;
                next = self.drivers[at];
            }
            for track in chain[..depth].iter().rev() {
                placed[usize::from(*track)] = true;
                self.order[count] = *track;
                count += 1;
            }
        }
        for (rank, slot) in self.late.iter_mut().enumerate() {
            let driver = late(rank).filter(known);
            if driver != slot.driver {
                slot.driver = driver;
                slot.delay.clear();
            }
        }
        self.driving.fill(false);
        let late = self.late.iter().filter_map(|slot| slot.driver);
        for driver in self
            .drivers
            .iter()
            .flatten()
            .map(|driver| usize::from(*driver))
            .chain(late)
        {
            self.driving[driver] = true;
        }
        for (tap, driving) in self.taps.iter_mut().zip(&self.driving) {
            if !driving && tap.sounding {
                tap.record(None);
            }
        }
    }

    /// Aligne les pilotes des bus et du mixage général sur ces retards.
    pub fn set_latency(&mut self, buses: usize, master: usize) {
        for (rank, slot) in self.late.iter_mut().enumerate() {
            let length = if rank == MASTER {
                buses + master
            } else {
                buses
            };
            slot.delay.set_length(length);
        }
    }

    /// Piste à calculer en `rank`-ième.
    pub fn at(&self, rank: usize) -> usize {
        usize::from(self.order[rank])
    }

    /// Son du pilote de cette piste, déjà calculé, et place où laisser le sien.
    pub fn track(&mut self, track: usize, frames: usize) -> Links<'_> {
        let driving = self.driving[track];
        match self.drivers[track].map(usize::from) {
            Some(driver) => {
                let Ok([own, driver]) = self.taps.get_disjoint_mut([track, driver]) else {
                    return Links::default();
                };
                Links {
                    key: Some(driver.key(frames)),
                    tap: driving.then_some(own),
                    scope: None,
                }
            }
            None => Links {
                key: None,
                tap: driving.then(|| &mut self.taps[track]),
                scope: None,
            },
        }
    }

    /// Son du pilote d'un bus ou du mixage général, à son retard. À appeler une fois
    /// par morceau.
    pub fn late(&mut self, rank: usize, frames: usize) -> Links<'_> {
        let slot = &mut self.late[rank];
        let Some(driver) = slot.driver else {
            return Links::default();
        };
        let source = self.taps[driver].key(frames);
        slot.delayed.record(Some((source.left, source.right)));
        let (left, right) = (&mut slot.delayed.left, &mut slot.delayed.right);
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        slot.delay.process(left, right);
        slot.delayed.sounding = is_audible(left, right);
        Links {
            key: Some(slot.delayed.key(frames)),
            tap: None,
            scope: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_comes_first_and_a_circle_is_cut() {
        let mut chains = Sidechains::new(16);
        // 0 suit 3, qui suit 5 ; 7 et 8 se suivent l'une l'autre ; 9 se suit.
        let drivers = |track| match track {
            0 => Some(3),
            3 => Some(5),
            7 => Some(8),
            8 => Some(7),
            9 => Some(9),
            10 => Some(4_000),
            _ => None,
        };
        chains.connect(drivers, |rank| (rank == MASTER).then_some(6));
        let place = |track: u8| chains.order.iter().position(|t| *t == track).unwrap();
        assert!(place(5) < place(3) && place(3) < place(0));
        assert_eq!(chains.drivers[0], Some(3));
        assert_eq!(
            (chains.drivers[7], chains.drivers[8]),
            (Some(8), None),
            "le cercle est coupé à un seul endroit"
        );
        assert!(place(8) < place(7));
        assert_eq!((chains.drivers[9], chains.drivers[10]), (None, None));
        let mut order = chains.order.to_vec();
        order.sort_unstable();
        assert!(order.iter().copied().eq(0..MAX_TRACKS as u8));
        let driving: Vec<_> = (0..MAX_TRACKS).filter(|t| chains.driving[*t]).collect();
        assert_eq!(driving, [3, 5, 6, 8]);

        // Sans pilote, l'ordre des pistes revient.
        chains.connect(|_| None, |_| None);
        assert!(chains.order.iter().copied().eq(0..MAX_TRACKS as u8));
    }
}

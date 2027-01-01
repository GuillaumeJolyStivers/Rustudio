//! Compresseurs pilotés par une autre piste.
//!
//! Une piste qui en pilote une autre doit être calculée avant elle. Les bus et le
//! mixage général viennent toujours après toutes les pistes ; pour eux, le son du
//! pilote est retardé d'autant que le leur.

use crate::buses::MAX_BUS_CHAIN;
use crate::effects::Delay;
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES, MAX_TRACKS};
use crate::plugin::is_audible;
use crate::scope::Scope;
use crate::team::Cells;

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
    /// Nombre de pilotes à la suite avant chaque piste.
    depths: Box<[u8]>,
    drivers: Box<[Option<u8>]>,
    /// Pistes dont le son sert à une autre tranche.
    driving: Box<[bool]>,
    taps: Box<[Tap]>,
    /// Bus, puis mixage général.
    late: Box<[Late]>,
}

impl Sidechains {
    /// `stage` : plus long retard d'un étage du mixeur ; il y a ceux des bus et celui du
    /// mixage général.
    pub fn new(stage: usize) -> Self {
        let late = (0..=MASTER).map(|rank| Late {
            driver: None,
            delay: Delay::new((MAX_BUS_CHAIN + usize::from(rank == MASTER)) * stage),
            delayed: Tap::SILENCE,
        });
        Self {
            depths: vec![0; MAX_TRACKS].into_boxed_slice(),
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
                let track = usize::from(*track);
                placed[track] = true;
                let driver = self.drivers[track].map(usize::from);
                self.depths[track] = driver.map_or(0, |driver| self.depths[driver] + 1);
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
    pub fn set_latency(&mut self, length: impl Fn(usize) -> usize) {
        for (rank, slot) in self.late.iter_mut().enumerate() {
            slot.delay.set_length(length(rank));
        }
    }

    /// Une piste se calcule après toutes celles d'une profondeur moindre.
    pub fn depths(&self) -> &[u8] {
        &self.depths
    }

    /// Liens des pistes, à donner à des threads différents.
    pub fn tracks(&mut self) -> TrackLinks<'_> {
        TrackLinks {
            drivers: &self.drivers,
            driving: &self.driving,
            taps: Cells::new(&mut self.taps),
        }
    }

    /// Retarde le son des pilotes des bus et du mixage général. À appeler une fois par
    /// morceau, après les pistes.
    pub fn delay(&mut self, frames: usize) {
        for slot in &mut self.late {
            let Some(driver) = slot.driver else {
                continue;
            };
            let source = self.taps[driver].key(frames);
            slot.delayed.record(Some((source.left, source.right)));
            let (left, right) = (&mut slot.delayed.left, &mut slot.delayed.right);
            let (left, right) = (&mut left[..frames], &mut right[..frames]);
            slot.delay.process(left, right);
            slot.delayed.sounding = is_audible(left, right);
        }
    }

    /// Son du pilote d'un bus ou du mixage général, à son retard.
    pub fn late(&self, rank: usize, frames: usize) -> Links<'_> {
        let slot = &self.late[rank];
        Links {
            key: slot.driver.map(|_| slot.delayed.key(frames)),
            tap: None,
            scope: None,
        }
    }
}

/// Ce que les pistes s'échangent pendant qu'elles se calculent.
pub(crate) struct TrackLinks<'a> {
    drivers: &'a [Option<u8>],
    driving: &'a [bool],
    taps: Cells<'a, Tap>,
}

impl TrackLinks<'_> {
    /// Son du pilote de cette piste, déjà calculé, et place où laisser le sien.
    ///
    /// # Safety
    /// Un seul appelant par piste à la fois, et toutes les pistes moins profondes sont
    /// finies.
    pub unsafe fn of(&self, track: usize, frames: usize) -> Links<'_> {
        let driver = self.drivers[track].map(usize::from);
        Links {
            // SAFETY: le pilote est moins profond, donc fini : plus personne n'y écrit.
            key: driver.map(|driver| unsafe { self.taps.read(driver) }.key(frames)),
            // SAFETY: seule cette piste écrit ici, et qui la suit attend qu'elle ait fini.
            tap: self.driving[track].then(|| unsafe { self.taps.get(track) }),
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
        assert_eq!([5, 3, 0].map(|track| chains.depths[track]), [0, 1, 2]);
        assert_eq!(chains.drivers[0], Some(3));
        assert_eq!(
            (chains.drivers[7], chains.drivers[8]),
            (Some(8), None),
            "le cercle est coupé à un seul endroit"
        );
        assert_eq!([8, 7].map(|track| chains.depths[track]), [0, 1]);
        assert_eq!((chains.drivers[9], chains.drivers[10]), (None, None));
        let driving: Vec<_> = (0..MAX_TRACKS).filter(|t| chains.driving[*t]).collect();
        assert_eq!(driving, [3, 5, 6, 8]);

        // Sans pilote, toutes se calculent ensemble.
        chains.connect(|_| None, |_| None);
        assert!(chains.depths.iter().all(|depth| *depth == 0));
    }
}

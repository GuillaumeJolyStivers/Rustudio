//! Threads qui aident le thread audio.
//!
//! Le thread audio distribue des tâches numérotées, en prend lui-même, puis attend les
//! dernières. Il n'attend jamais qu'un aide se réveille : seulement la fin d'une tâche
//! déjà commencée. Ni verrou ni allocation ; le seul appel système est le réveil d'un
//! aide endormi, qui ne bloque pas.

use std::cell::UnsafeCell;
use std::hint::spin_loop;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::dsp::DenormalGuard;

/// Un aide reste éveillé ce temps après sa dernière tâche : la suivante vient souvent
/// dans le même bloc.
const AWAKE: Duration = Duration::from_micros(150);
/// Linux arrête un thread prioritaire qui ne dort jamais.
const LONGEST_RUN: Duration = Duration::from_millis(50);
/// Essais avant de laisser la place à un autre thread.
const SPINS: u32 = 2_000;
const MOST: usize = 7;

/// Threads à créer pour aider le thread audio.
#[derive(Clone, Copy)]
pub struct Helpers {
    pub count: usize,
    /// Appelée sur chaque aide, avec son travail : de quoi régler sa priorité avant.
    pub start: fn(&mut dyn FnMut()),
}

impl Helpers {
    pub const NONE: Self = Self {
        count: 0,
        start: |work| work(),
    };

    /// Autant que la machine le permet, sans prendre tous ses cœurs.
    pub fn available(start: fn(&mut dyn FnMut())) -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
        Self {
            count: (cores - cores / 4 - 1).min(MOST),
            start,
        }
    }
}

type Work = dyn Fn(usize) + Sync;

struct Shared {
    /// Numéro de la série sur 32 bits, nombre de tâches et prochaine tâche sur 16.
    state: AtomicU64,
    /// Écrit par le thread audio entre deux séries, quand aucune tâche n'est en cours ;
    /// lu par qui vient d'obtenir une tâche de la série.
    work: UnsafeCell<Option<&'static Work>>,
    /// Tâches pas encore finies.
    remaining: AtomicUsize,
    /// Aides invités à cette série.
    invited: AtomicUsize,
    asleep: Box<[AtomicBool]>,
    failed: AtomicBool,
    stopped: AtomicBool,
}

// SAFETY: `work` est le seul champ non synchronisé. L'écriture précède la publication de
// la série dans `state`, et aucune lecture n'a lieu hors d'une tâche obtenue, que le
// thread audio attend avant d'écrire à nouveau.
unsafe impl Sync for Shared {}

fn has_tasks(state: u64) -> bool {
    state & 0xFFFF < (state >> 16) & 0xFFFF
}

/// Compte une tâche comme finie, même si elle a paniqué.
struct Finish<'a>(&'a Shared);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.failed.store(true, Ordering::Relaxed);
        }
        self.0.remaining.fetch_sub(1, Ordering::Release);
    }
}

impl Shared {
    /// Obtient une tâche, que personne d'autre n'aura.
    fn claim(&self) -> Option<usize> {
        let mut state = self.state.load(Ordering::Acquire);
        while has_tasks(state) {
            let taken = self.state.compare_exchange_weak(
                state,
                state + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            match taken {
                Ok(_) => return Some((state & 0xFFFF) as usize),
                Err(now) => state = now,
            }
        }
        None
    }

    fn work(&self) {
        while let Some(task) = self.claim() {
            let _finish = Finish(self);
            // SAFETY: la tâche obtenue n'est pas finie, donc la série non plus : `work`
            // est celui de cette série et n'est pas réécrit.
            if let Some(work) = unsafe { *self.work.get() } {
                work(task);
            }
        }
    }

    fn is_wanted(&self, rank: usize) -> bool {
        has_tasks(self.state.load(Ordering::SeqCst)) && rank < self.invited.load(Ordering::Relaxed)
    }

    /// Travail d'un aide, jusqu'à l'arrêt.
    fn help(&self, rank: usize) {
        let mut rested = Instant::now();
        while !self.stopped.load(Ordering::Acquire) {
            if self.is_wanted(rank) {
                let _denormals = DenormalGuard::new();
                self.work();
            }
            let free = Instant::now();
            if free - rested > LONGEST_RUN {
                std::thread::sleep(Duration::from_micros(50));
                rested = Instant::now();
            }
            while !self.is_wanted(rank) && !self.stopped.load(Ordering::Relaxed) {
                if free.elapsed() < AWAKE {
                    spin_loop();
                    continue;
                }
                // Annoncé avant de regarder une dernière fois : soit l'aide voit la
                // série, soit le thread audio le voit endormi.
                self.asleep[rank].store(true, Ordering::SeqCst);
                if !self.is_wanted(rank) && !self.stopped.load(Ordering::SeqCst) {
                    std::thread::park();
                }
                self.asleep[rank].store(false, Ordering::SeqCst);
                rested = Instant::now();
            }
        }
    }
}

/// Attend la fin de la série, même si une tâche du thread audio a paniqué.
struct Join<'a>(&'a Shared);

impl Drop for Join<'_> {
    fn drop(&mut self) {
        // Vide, sauf après une panique.
        while self.0.claim().is_some() {
            self.0.remaining.fetch_sub(1, Ordering::Release);
        }
        let mut spins = 0;
        while self.0.remaining.load(Ordering::Acquire) > 0 {
            if spins < SPINS {
                spins += 1;
                spin_loop();
            } else {
                // L'aide a pu perdre son cœur.
                std::thread::yield_now();
            }
        }
    }
}

pub(crate) struct Team {
    shared: Arc<Shared>,
    helpers: Vec<JoinHandle<()>>,
}

impl Team {
    pub fn new(helpers: Helpers) -> Self {
        let shared = Arc::new(Shared {
            state: AtomicU64::new(0),
            work: UnsafeCell::new(None),
            remaining: AtomicUsize::new(0),
            invited: AtomicUsize::new(0),
            asleep: (0..helpers.count).map(|_| AtomicBool::new(false)).collect(),
            failed: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        let spawn = |rank| {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("rustudio-audio".to_owned())
                .spawn(move || (helpers.start)(&mut || shared.help(rank)))
                .ok()
        };
        // Un thread refusé par le système manque, rien de plus.
        let helpers = (0..helpers.count).map_while(spawn).collect();
        Self { shared, helpers }
    }

    /// Threads disponibles, l'appelant compris.
    pub fn size(&self) -> usize {
        self.helpers.len() + 1
    }

    /// Fait les tâches `0..count`, chacune une fois, sur `threads` threads au plus. Rend
    /// la main quand toutes sont finies. Temps réel.
    pub fn run(&mut self, threads: usize, count: usize, work: &(dyn Fn(usize) + Sync)) {
        let invited = threads.min(self.size()).min(count).saturating_sub(1);
        if invited == 0 || count > 0xFFFF {
            (0..count).for_each(work);
            return;
        }
        let shared = &*self.shared;
        // SAFETY: seule la durée de vie change. `Join` attend la fin de toutes les tâches
        // avant que `run` ne rende la main, et `work` n'est lu que pendant une tâche.
        let work = unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static Work>(work) };
        // SAFETY: la série précédente est finie, donc plus personne ne lit `work`.
        unsafe { *shared.work.get() = Some(work) };
        shared.remaining.store(count, Ordering::Relaxed);
        shared.invited.store(invited, Ordering::Relaxed);
        let series = (shared.state.load(Ordering::Relaxed) >> 32).wrapping_add(1);
        let state = series << 32 | (count as u64) << 16;
        shared.state.store(state, Ordering::SeqCst);
        {
            let _join = Join(shared);
            for (helper, asleep) in self.helpers.iter().zip(&shared.asleep).take(invited) {
                if asleep.load(Ordering::SeqCst) && asleep.swap(false, Ordering::SeqCst) {
                    helper.thread().unpark();
                }
            }
            shared.work();
        }
        assert!(
            !shared.failed.load(Ordering::Relaxed),
            "un thread audio a paniqué"
        );
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        for helper in self.helpers.drain(..) {
            helper.thread().unpark();
            // Sa panique a déjà été signalée.
            let _ = helper.join();
        }
    }
}

/// Éléments confiés à des tâches différentes.
pub(crate) struct Cells<'a, T> {
    start: *mut T,
    len: usize,
    borrowed: PhantomData<&'a mut [T]>,
}

// SAFETY: un `Cells` partagé ne donne que des `&mut T` distincts (`get`), ce que permet
// `T: Send`, ou des `&T` (`read`) qui exigent `T: Sync`.
unsafe impl<T: Send> Sync for Cells<'_, T> {}

impl<'a, T> Cells<'a, T> {
    pub fn new(items: &'a mut [T]) -> Self {
        Self {
            start: items.as_mut_ptr(),
            len: items.len(),
            borrowed: PhantomData,
        }
    }

    /// # Safety
    /// Aucune autre référence au même élément ne doit exister pendant celle-ci.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get(&self, index: usize) -> &mut T {
        assert!(index < self.len);
        // SAFETY: l'index est dans la tranche empruntée ; l'appelant garantit l'unicité.
        unsafe { &mut *self.start.add(index) }
    }

    /// # Safety
    /// Aucun `get` du même élément ne doit être en cours.
    pub unsafe fn read(&self, index: usize) -> &T
    where
        T: Sync,
    {
        assert!(index < self.len);
        // SAFETY: l'index est dans la tranche empruntée ; l'appelant exclut l'écriture.
        unsafe { &*self.start.add(index) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    const THREE: Helpers = Helpers {
        count: 3,
        ..Helpers::NONE
    };

    #[test]
    fn every_task_is_done_once() {
        let mut team = Team::new(THREE);
        let mut done = vec![0_u32; 100];
        for round in 1..=20_000 {
            let count = round % 101;
            let cells = Cells::new(&mut done);
            // SAFETY: chaque tâche a son élément.
            team.run(round % 5, count, &|task| unsafe { *cells.get(task) += 1 });
            if round % 4_000 == 0 {
                // Le temps que les aides s'endorment.
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        for (task, done) in done.iter().enumerate() {
            let expected = (1..=20_000).filter(|round| round % 101 > task).count();
            assert_eq!(*done as usize, expected);
        }
    }

    #[test]
    fn the_work_is_shared() {
        let mut team = Team::new(THREE);
        let (slow, caller) = (AtomicUsize::new(0), std::thread::current().id());
        team.run(4, 8, &|_| {
            if std::thread::current().id() != caller {
                slow.fetch_add(1, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(20));
        });
        assert!(slow.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn a_panic_is_reported_without_hanging() {
        for failing in 0..8 {
            let mut team = Team::new(THREE);
            let failed = catch_unwind(AssertUnwindSafe(|| {
                team.run(4, 8, &|task| {
                    std::thread::sleep(Duration::from_millis(1));
                    assert!(task != failing);
                });
            }));
            assert!(failed.is_err());
        }
    }
}

//! Temps de calcul de chaque tranche, et répartition qui en découle.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::engine::{MAX_BUSES, MAX_TRACKS, Strip};

const STRIPS: usize = MAX_TRACKS + MAX_BUSES + 1;
/// Lissage de ce qui est affiché.
const SMOOTHING_SECONDS: f32 = 0.3;
/// Un passage chargé garde ses threads au moins ce temps.
const HOLD_SECONDS: f32 = 1.0;
/// Part du temps réel confiée à un thread avant d'en appeler un autre. En dessous, le
/// réveil coûterait plus que le travail.
const SHARE: f32 = 0.1;

fn rank(strip: Strip) -> usize {
    match strip {
        Strip::Track(track) => track.min(STRIPS - 1),
        Strip::Bus(bus) => (MAX_TRACKS + bus).min(STRIPS - 1),
        Strip::Master => STRIPS - 1,
    }
}

/// Parts du temps réel, lues par l'interface.
pub(crate) struct Loads {
    total: AtomicU32,
    /// Blocs calculés moins vite qu'ils ne se jouent.
    late: AtomicU32,
    strips: [AtomicU32; STRIPS],
}

impl Loads {
    pub const fn new() -> Self {
        Self {
            total: AtomicU32::new(0),
            late: AtomicU32::new(0),
            strips: [const { AtomicU32::new(0) }; STRIPS],
        }
    }

    pub fn total(&self) -> f32 {
        f32::from_bits(self.total.load(Ordering::Relaxed))
    }

    pub fn late(&self) -> u32 {
        self.late.load(Ordering::Relaxed)
    }

    pub fn strip(&self, strip: Strip) -> f32 {
        f32::from_bits(self.strips[rank(strip)].load(Ordering::Relaxed))
    }
}

/// Mesures du thread audio et de ses aides.
pub(crate) struct Stopwatch {
    /// Nanosecondes passées dans chaque tranche depuis le dernier relevé.
    spent: Box<[AtomicU32]>,
    smoothed: Box<[f32]>,
    total: f32,
    /// Travail récent de toutes les tranches ensemble.
    work: f32,
    /// Pistes dans l'ordre de calcul : les pilotes d'abord, puis les plus lourdes.
    order: Box<[u8]>,
    /// Profondeur de chaque piste derrière ses pilotes.
    depths: Box<[u8]>,
}

impl Stopwatch {
    pub fn new() -> Self {
        Self {
            spent: (0..STRIPS).map(|_| AtomicU32::new(0)).collect(),
            smoothed: vec![0.0; STRIPS].into_boxed_slice(),
            total: 0.0,
            work: 0.0,
            order: (0..MAX_TRACKS).map(|track| track as u8).collect(),
            depths: vec![0; MAX_TRACKS].into_boxed_slice(),
        }
    }

    pub fn measure<T>(&self, strip: Strip, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = work();
        let spent = u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX);
        self.spent[rank(strip)].fetch_add(spent, Ordering::Relaxed);
        result
    }

    /// Threads utiles pour le travail actuel.
    pub fn threads(&self) -> usize {
        (self.work / SHARE).ceil().max(1.0) as usize
    }

    /// La lecture démarre : rien ne dit encore si le projet est lourd, autant le supposer.
    pub fn expect_work(&mut self) {
        self.work = self.work.max(1.0);
    }

    /// Tient compte, en cours d'appel, d'un passage devenu plus lourd. `seconds` : son déjà
    /// rendu par cet appel.
    pub fn update(&mut self, seconds: f32) {
        if seconds > 0.0 {
            let spent = self.spent.iter().map(|spent| spent.load(Ordering::Relaxed));
            let spent: f32 = spent.map(|spent| spent as f32).sum();
            self.work = self.work.max(spent * 1.0e-9 / seconds);
        }
    }

    /// Range les pistes. Une piste lourde prise en dernier ferait attendre tout le monde.
    pub fn arrange(&mut self, depths: &[u8]) {
        self.depths.copy_from_slice(depths);
        let smoothed = &self.smoothed;
        self.order.sort_unstable_by(|a, b| {
            let (a, b) = (usize::from(*a), usize::from(*b));
            let depth = depths[a].cmp(&depths[b]);
            depth.then_with(|| smoothed[b].total_cmp(&smoothed[a]))
        });
    }

    /// Pistes qui peuvent se calculer ensemble, groupe après groupe.
    pub fn waves(&self) -> impl Iterator<Item = &[u8]> {
        let depth = |track: &u8| self.depths[usize::from(*track)];
        self.order.chunk_by(move |a, b| depth(a) == depth(b))
    }

    /// Fin d'un appel du thread audio, qui a rendu `seconds` de son en `spent`.
    pub fn publish(&mut self, seconds: f32, spent: Duration, loads: &Loads) {
        if seconds <= 0.0 {
            return;
        }
        let pace = seconds / (SMOOTHING_SECONDS + seconds);
        let mut work = 0.0;
        for ((spent, smoothed), shown) in
            self.spent.iter().zip(&mut self.smoothed).zip(&loads.strips)
        {
            let share = spent.swap(0, Ordering::Relaxed) as f32 * 1.0e-9 / seconds;
            work += share;
            *smoothed += (share - *smoothed) * pace;
            shown.store(smoothed.to_bits(), Ordering::Relaxed);
        }
        let hold = (1.0 - seconds / HOLD_SECONDS).max(0.0);
        self.work = work.max(self.work * hold);
        // Monte aussitôt : c'est le pire bloc qui coupe le son.
        let share = spent.as_secs_f32() / seconds;
        if share > 1.0 {
            loads.late.fetch_add(1, Ordering::Relaxed);
        }
        self.total = share.max(self.total + (share - self.total) * pace);
        loads.total.store(self.total.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_tracks_come_first_after_their_drivers() {
        let (mut watch, loads) = (Stopwatch::new(), Loads::new());
        for (track, spent) in [(3, 400_000), (5, 900_000), (7, 100_000)] {
            watch.spent[track].store(spent, Ordering::Relaxed);
        }
        assert_eq!(watch.threads(), 1);
        watch.update(0.01);
        assert_eq!(watch.threads(), 2);
        watch.publish(0.01, Duration::from_millis(1), &loads);
        assert_eq!(watch.threads(), 2);
        assert!((loads.total() - 0.1).abs() < 1.0e-6);
        assert!(loads.strip(Strip::Track(5)) > loads.strip(Strip::Track(3)));
        let mut depths = [0; MAX_TRACKS];
        depths[5] = 1;
        watch.arrange(&depths);
        let waves: Vec<_> = watch.waves().collect();
        assert_eq!(waves.len(), 2);
        assert_eq!(
            (waves[0].len(), &waves[0][..2]),
            (MAX_TRACKS - 1, &[3, 7][..])
        );
        assert_eq!(waves[1], [5]);
        assert_eq!(loads.late(), 0);
        watch.publish(0.01, Duration::from_millis(11), &loads);
        assert_eq!(loads.late(), 1);
        for _ in 0..1_000 {
            watch.publish(0.01, Duration::ZERO, &loads);
        }
        assert_eq!(watch.threads(), 1);
        assert!(loads.total() < 0.001);
    }
}

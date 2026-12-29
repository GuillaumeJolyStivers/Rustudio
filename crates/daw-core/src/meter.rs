use rtrb::Producer;

use crate::channel::Activity;
use crate::effects::Reduction;
use crate::engine::{MAX_BUSES, MAX_TRACKS, Strip};
use crate::true_peak::TruePeakMeter;

/// Crêtes gauche/droite.
pub type StereoPeak = [f32; 2];

fn merge_peak(peak: &mut StereoPeak, other: StereoPeak) {
    for (peak, other) in peak.iter_mut().zip(other) {
        *peak = peak.max(other);
    }
}

/// Crêtes maximales depuis le relevé précédent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterFrame {
    /// Sortie générale, avant écrêtage : au-delà de 1.0, la sortie sature.
    pub master: StereoPeak,
    /// Crête vraie de la sortie, entre les échantillons.
    pub true_peak: f32,
    /// Chaque piste après ses réglages (gain, panoramique, mute, solo), avant le
    /// volume général.
    pub tracks: [StereoPeak; MAX_TRACKS],
    /// De même pour les bus.
    pub buses: [StereoPeak; MAX_BUSES],
    /// Réductions maximales des effets, en dB.
    pub track_reductions: [Reduction; MAX_TRACKS],
    pub bus_reductions: [Reduction; MAX_BUSES],
    pub master_reduction: Reduction,
    /// De même pour le limiteur.
    pub limiter: f32,
}

impl Default for MeterFrame {
    fn default() -> Self {
        Self {
            master: [0.0; 2],
            true_peak: 0.0,
            tracks: [[0.0; 2]; MAX_TRACKS],
            buses: [[0.0; 2]; MAX_BUSES],
            track_reductions: [Reduction::default(); MAX_TRACKS],
            bus_reductions: [Reduction::default(); MAX_BUSES],
            master_reduction: Reduction::default(),
            limiter: 0.0,
        }
    }
}

impl MeterFrame {
    pub fn merge(&mut self, other: MeterFrame) {
        merge_peak(&mut self.master, other.master);
        self.true_peak = self.true_peak.max(other.true_peak);
        self.limiter = self.limiter.max(other.limiter);
        let peaks = self.tracks.iter_mut().chain(&mut self.buses);
        for (peak, other) in peaks.zip(other.tracks.into_iter().chain(other.buses)) {
            merge_peak(peak, other);
        }
        let reductions = self
            .track_reductions
            .iter_mut()
            .chain(&mut self.bus_reductions);
        let others = other
            .track_reductions
            .into_iter()
            .chain(other.bus_reductions);
        for (reduction, other) in reductions.zip(others) {
            reduction.merge(other);
        }
        self.master_reduction.merge(other.master_reduction);
    }
}

/// Côté audio des vumètres : accumule les crêtes et les publie à cadence fixe.
pub(crate) struct MeterTap {
    producer: Producer<MeterFrame>,
    pending: MeterFrame,
    true_peak: TruePeakMeter,
    frames_until_publish: usize,
    interval: usize,
}

impl MeterTap {
    pub fn new(producer: Producer<MeterFrame>, interval: usize) -> Self {
        let interval = interval.max(1);
        Self {
            producer,
            pending: MeterFrame::default(),
            true_peak: TruePeakMeter::default(),
            frames_until_publish: interval,
            interval,
        }
    }

    pub fn observe(&mut self, strip: Strip, activity: Activity) {
        let pending = &mut self.pending;
        let (peak, reduction) = match strip {
            Strip::Track(index) => (
                pending.tracks.get_mut(index),
                pending.track_reductions.get_mut(index),
            ),
            Strip::Bus(index) => (
                pending.buses.get_mut(index),
                pending.bus_reductions.get_mut(index),
            ),
            // Sa crête est mesurée à la sortie.
            Strip::Master => (None, Some(&mut pending.master_reduction)),
        };
        if let Some(peak) = peak {
            merge_peak(peak, activity.peak);
        }
        if let Some(reduction) = reduction {
            reduction.merge(activity.reduction);
        }
    }

    pub fn observe_limiter(&mut self, reduction: f32) {
        self.pending.limiter = self.pending.limiter.max(reduction);
    }

    /// Mesure la sortie du bloc et publie le relevé si l'échéance est atteinte.
    /// À appeler en dernier, après les pistes du même bloc.
    pub fn observe_master(&mut self, left: &[f32], right: &[f32]) {
        let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        merge_peak(&mut self.pending.master, [peak(left), peak(right)]);
        self.true_peak.push(left, right);
        self.pending.true_peak = self.pending.true_peak.max(self.true_peak.take());

        self.frames_until_publish = self.frames_until_publish.saturating_sub(left.len());
        // File pleine (UI figée ou réduite) : on garde l'accumulation en attente,
        // aucune crête n'est perdue et rien ne bloque.
        if self.frames_until_publish == 0 && self.producer.push(self.pending).is_ok() {
            self.pending = MeterFrame::default();
            self.frames_until_publish = self.interval;
        }
    }
}

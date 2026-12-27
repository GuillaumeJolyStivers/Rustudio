use rtrb::Producer;

use crate::engine::MAX_TRACKS;

/// Crêtes gauche/droite.
pub type StereoPeak = [f32; 2];

fn merge_peak(peak: &mut StereoPeak, other: StereoPeak) {
    for (peak, other) in peak.iter_mut().zip(other) {
        *peak = peak.max(other);
    }
}

/// Crêtes maximales depuis le relevé précédent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterFrame {
    /// Sortie générale, avant écrêtage : au-delà de 1.0, la sortie sature.
    pub master: StereoPeak,
    /// Chaque piste après ses réglages (gain, panoramique, mute, solo), avant le
    /// volume général.
    pub tracks: [StereoPeak; MAX_TRACKS],
}

impl MeterFrame {
    pub fn merge(&mut self, other: MeterFrame) {
        merge_peak(&mut self.master, other.master);
        for (peak, other) in self.tracks.iter_mut().zip(other.tracks) {
            merge_peak(peak, other);
        }
    }
}

/// Côté audio des vumètres : accumule les crêtes et les publie à cadence fixe.
pub(crate) struct MeterTap {
    producer: Producer<MeterFrame>,
    pending: MeterFrame,
    frames_until_publish: usize,
    interval: usize,
}

impl MeterTap {
    pub fn new(producer: Producer<MeterFrame>, interval: usize) -> Self {
        let interval = interval.max(1);
        Self {
            producer,
            pending: MeterFrame::default(),
            frames_until_publish: interval,
            interval,
        }
    }

    pub fn observe_track(&mut self, track: usize, peak: StereoPeak) {
        if let Some(pending) = self.pending.tracks.get_mut(track) {
            merge_peak(pending, peak);
        }
    }

    /// Mesure la sortie du bloc et publie le relevé si l'échéance est atteinte.
    /// À appeler en dernier, après les pistes du même bloc.
    pub fn observe_master(&mut self, left: &[f32], right: &[f32]) {
        let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        merge_peak(&mut self.pending.master, [peak(left), peak(right)]);

        self.frames_until_publish = self.frames_until_publish.saturating_sub(left.len());
        // File pleine (UI figée ou réduite) : on garde l'accumulation en attente,
        // aucune crête n'est perdue et rien ne bloque.
        if self.frames_until_publish == 0 && self.producer.push(self.pending).is_ok() {
            self.pending = MeterFrame::default();
            self.frames_until_publish = self.interval;
        }
    }
}

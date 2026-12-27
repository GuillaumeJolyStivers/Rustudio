pub const DEFAULT_TEMPO: f32 = 120.0;
pub const MIN_TEMPO: f32 = 20.0;
pub const MAX_TEMPO: f32 = 400.0;

const BEATS_PER_BAR: u64 = 4;

/// Position musicale en 4/4, numérotée à partir de 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MusicalPosition {
    pub bar: u64,
    pub beat: u64,
}

impl MusicalPosition {
    pub fn from_seconds(seconds: f64, tempo: f32) -> Self {
        let beats = (seconds * f64::from(tempo) / 60.0) as u64;
        Self {
            bar: beats / BEATS_PER_BAR + 1,
            beat: beats % BEATS_PER_BAR + 1,
        }
    }
}

/// État du transport, possédé par le thread audio.
///
/// Un fondu court accompagne chaque départ, arrêt et saut pour éviter les clics.
/// `ducked` demande le silence avant une opération qui romprait la continuité du
/// signal, sans quitter l'état « lecture ».
pub(crate) struct Transport {
    playing: bool,
    ducked: bool,
    playhead: u64,
    tempo: f32,
    fade_position: usize,
    fade_length: usize,
}

impl Transport {
    pub fn new(fade_length: usize) -> Self {
        Self {
            playing: false,
            ducked: false,
            playhead: 0,
            tempo: DEFAULT_TEMPO,
            fade_position: 0,
            fade_length: fade_length.max(1),
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn playhead(&self) -> u64 {
        self.playhead
    }

    pub fn tempo(&self) -> f32 {
        self.tempo
    }

    pub fn set_tempo(&mut self, tempo: f32) {
        if tempo.is_finite() {
            self.tempo = tempo.clamp(MIN_TEMPO, MAX_TEMPO);
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn seek(&mut self, frame: u64) {
        self.playhead = frame;
    }

    pub fn set_ducked(&mut self, ducked: bool) {
        self.ducked = ducked;
    }

    pub fn is_silent(&self) -> bool {
        self.fade_position == 0
    }

    fn is_fading_in(&self) -> bool {
        self.playing && !self.ducked
    }

    /// Nombre d'échantillons audibles dans un bloc de `frames` : le bloc entier
    /// en lecture, seulement la fin du fondu lors d'un arrêt.
    pub fn audible_frames(&self, frames: usize) -> usize {
        if self.is_fading_in() {
            frames
        } else {
            frames.min(self.fade_position)
        }
    }

    #[inline]
    pub fn next_fade_gain(&mut self) -> f32 {
        if self.is_fading_in() {
            self.fade_position = (self.fade_position + 1).min(self.fade_length);
        } else {
            self.fade_position = self.fade_position.saturating_sub(1);
        }
        self.fade_position as f32 / self.fade_length as f32
    }

    /// Avance la tête de lecture et s'arrête à la fin du contenu.
    pub fn advance(&mut self, frames: usize, content_end: u64) {
        self.playhead = self.playhead.saturating_add(frames as u64);
        if self.playing && self.playhead >= content_end {
            self.playhead = content_end;
            self.playing = false;
            self.fade_position = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn musical_position_counts_from_one() {
        let at = |seconds| MusicalPosition::from_seconds(seconds, 120.0);
        assert_eq!(at(0.0), MusicalPosition { bar: 1, beat: 1 });
        assert_eq!(at(1.5), MusicalPosition { bar: 1, beat: 4 });
        assert_eq!(at(2.0), MusicalPosition { bar: 2, beat: 1 });
    }
}

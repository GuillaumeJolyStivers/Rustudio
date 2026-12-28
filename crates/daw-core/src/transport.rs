use std::ops::Range;

pub const DEFAULT_TEMPO: f32 = 120.0;
pub const MIN_TEMPO: f32 = 20.0;
pub const MAX_TEMPO: f32 = 400.0;

/// Plus long décompte, en temps.
const MAX_COUNT_IN: u32 = 64;
pub(crate) const BEATS_PER_BAR: u64 = 4;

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

/// Raccord d'une boucle : pendant les derniers échantillons avant la fin, ce qui
/// précède le début de la boucle entre en fondu à la place de la fin. Le premier
/// temps garde ainsi son attaque et la durée de la boucle est exacte.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LoopSeam {
    /// Échantillons déjà écoulés dans le raccord.
    pub elapsed: usize,
    pub length: usize,
    /// Début de la boucle, qui suit exactement la fin du raccord.
    pub target: u64,
}

/// Ce que la lecture parcourra dans les `frames` prochains échantillons, avec le
/// délai avant chaque partie. La seconde, vide sans boucle proche, est le début de
/// la boucle et ce qui le précède, entendu pendant le raccord.
pub(crate) fn upcoming(
    playhead: u64,
    loop_range: Option<&Range<u64>>,
    frames: u64,
    seam: u64,
) -> [(Range<u64>, u64); 2] {
    let reach = playhead.saturating_add(frames);
    let Some(range) = loop_range.filter(|range| playhead < range.end) else {
        return [(playhead..reach, 0), (0..0, 0)];
    };
    let first = playhead..reach.min(range.end);
    if reach <= range.end.saturating_sub(seam) {
        return [(first, 0), (0..0, 0)];
    }
    let wrapped = reach.saturating_sub(range.end);
    let second = range.start.saturating_sub(seam)..(range.start + wrapped).min(range.end);
    let delay = (range.end - playhead).saturating_sub(seam);
    [(first, 0), (second, delay)]
}

/// Décompte avant le départ : la tête de lecture attend, seul le métronome sonne.
#[derive(Default)]
struct CountIn {
    length: u64,
    remaining: u64,
}

/// État du transport, possédé par le thread audio.
///
/// Un fondu court accompagne chaque départ, arrêt et saut pour éviter les clics.
/// `ducked` demande le silence avant une opération qui romprait la continuité du
/// signal, sans quitter l'état « lecture ».
pub(crate) struct Transport {
    playing: bool,
    ducked: bool,
    /// Les données à venir ne sont pas encore arrivées du disque.
    starved: bool,
    playhead: u64,
    tempo: f32,
    loop_range: Option<Range<u64>>,
    /// Enregistrement : ni boucle, ni arrêt à la fin du contenu.
    recording: bool,
    count_in: CountIn,
    fade_position: usize,
    fade_length: usize,
}

impl Transport {
    pub fn new(fade_length: usize) -> Self {
        Self {
            playing: false,
            ducked: false,
            starved: false,
            playhead: 0,
            tempo: DEFAULT_TEMPO,
            loop_range: None,
            recording: false,
            count_in: CountIn::default(),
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
        self.count_in = CountIn::default();
    }

    pub fn seek(&mut self, frame: u64) {
        self.playhead = frame;
    }

    pub fn set_loop(&mut self, range: Option<Range<u64>>) {
        self.loop_range = range;
    }

    /// Fera attendre le prochain départ pendant `beats` temps.
    pub fn count_in(&mut self, beats: u32, sample_rate: u32) {
        let seconds = 60.0 * f64::from(beats.min(MAX_COUNT_IN)) / f64::from(self.tempo);
        let length = (seconds * f64::from(sample_rate)).round() as u64;
        self.count_in = CountIn {
            length,
            remaining: length,
        };
    }

    /// Échantillons restant à compter ; 0 hors d'un décompte.
    pub fn counting(&self) -> u64 {
        if self.playing {
            self.count_in.remaining
        } else {
            0
        }
    }

    /// Avance le décompte d'au plus `frames`. Renvoie le nombre d'échantillons
    /// comptés et leur place pour le métronome : la mesure qui suit la tête de
    /// lecture, dont les temps tombent comme ceux d'avant.
    pub fn count(&mut self, frames: usize) -> (usize, u64) {
        let counted = self.counting().min(frames as u64);
        let position = self.playhead + self.count_in.length - self.count_in.remaining;
        self.count_in.remaining -= counted;
        (counted as usize, position)
    }

    pub fn set_recording(&mut self, recording: bool) {
        self.recording = recording;
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Fin de la boucle, 0 sans boucle.
    pub fn loop_end(&self) -> u64 {
        self.loop_range.as_ref().map_or(0, |range| range.end)
    }

    /// Boucle devant ou sous la tête de lecture ; au-delà, la lecture continue.
    fn upcoming_loop(&self) -> Option<&Range<u64>> {
        self.loop_range
            .as_ref()
            .filter(|range| !self.recording && self.playhead < range.end)
    }

    fn seam_length(&self, range: &Range<u64>) -> u64 {
        (self.fade_length as u64).min(range.end - range.start)
    }

    /// Découpe un bloc de `frames` : longueur du premier morceau d'un seul
    /// tenant, et raccord éventuel qu'il traverse.
    pub fn next_segment(&self, frames: usize) -> (usize, Option<LoopSeam>) {
        let Some(range) = self.upcoming_loop() else {
            return (frames, None);
        };
        let length = self.seam_length(range);
        let seam_start = range.end - length;
        let limit = |distance: u64| distance.min(frames as u64) as usize;
        if self.playhead < seam_start {
            return (limit(seam_start - self.playhead), None);
        }
        let seam = LoopSeam {
            elapsed: (self.playhead - seam_start) as usize,
            length: length as usize,
            target: range.start,
        };
        (limit(range.end - self.playhead), Some(seam))
    }

    pub fn is_in_seam(&self) -> bool {
        self.next_segment(1).1.is_some()
    }

    pub fn set_ducked(&mut self, ducked: bool) {
        self.ducked = ducked;
    }

    /// S'éteint en fondu puis attend sur place, sans quitter l'état « lecture ».
    pub fn set_starved(&mut self, starved: bool) {
        self.starved = starved;
    }

    pub fn is_starved(&self) -> bool {
        self.starved
    }

    /// Ce que le prochain bloc de `frames`, fondu d'arrêt compris, pourra lire.
    pub fn needed(&self, frames: usize) -> [Range<u64>; 2] {
        let loop_range = self.upcoming_loop();
        let seam = loop_range.map_or(0, |range| self.seam_length(range));
        let frames = (frames + self.fade_length) as u64;
        upcoming(self.playhead, loop_range, frames, seam).map(|(range, _)| range)
    }

    pub fn is_silent(&self) -> bool {
        self.fade_position == 0
    }

    fn is_fading_in(&self) -> bool {
        self.playing && !self.ducked && !self.starved && self.counting() == 0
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

    /// Avance d'un morceau donné par `next_segment`. Revient au début de la
    /// boucle, ou s'arrête à la fin du contenu.
    pub fn advance(&mut self, frames: usize, content_end: u64) {
        let position = self.playhead.saturating_add(frames as u64);
        if let Some(range) = self.upcoming_loop() {
            self.playhead = if position >= range.end {
                range.start
            } else {
                position
            };
            return;
        }
        self.playhead = position;
        if self.playing && !self.recording && position >= content_end {
            self.playhead = content_end.max(self.loop_end());
            self.playing = false;
            self.fade_position = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upcoming_follows_the_loop() {
        let ranges = |playhead, frames| upcoming(playhead, Some(&(100..500)), frames, 10);
        assert_eq!(upcoming(5, None, 50, 10), [(5..55, 0), (0..0, 0)]);
        assert_eq!(ranges(200, 290), [(200..490, 0), (0..0, 0)]);
        assert_eq!(ranges(200, 295), [(200..495, 0), (90..100, 290)]);
        assert_eq!(ranges(450, 100), [(450..500, 0), (90..150, 40)]);
        assert_eq!(ranges(450, 9_000), [(450..500, 0), (90..500, 40)]);
        assert_eq!(ranges(600, 50), [(600..650, 0), (0..0, 0)]);
    }

    #[test]
    fn musical_position_counts_from_one() {
        let at = |seconds| MusicalPosition::from_seconds(seconds, 120.0);
        assert_eq!(at(0.0), MusicalPosition { bar: 1, beat: 1 });
        assert_eq!(at(1.5), MusicalPosition { bar: 1, beat: 4 });
        assert_eq!(at(2.0), MusicalPosition { bar: 2, beat: 1 });
    }
}

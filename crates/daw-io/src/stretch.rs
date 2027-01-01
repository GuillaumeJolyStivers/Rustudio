//! Étirement d'un son sans changer sa hauteur, et l'inverse. Lent : réservé aux threads
//! de travail, jamais au callback audio.
//!
//! Le son est découpé en fenêtres qui se recouvrent, relues plus ou moins vite, et dont
//! les phases sont recalées pour que chaque partiel reste continu. Autour d'une attaque,
//! le son est recopié tel quel : elle garde son mordant et tombe exactement à sa place.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::tuning::Tuning;
use crate::warp::{MIN_WARP_GAP, Warp};

pub const MIN_STRETCH: f64 = 0.25;
pub const MAX_STRETCH: f64 = 4.0;
/// Transposition extrême, dans les deux sens.
pub const MAX_SEMITONES: f64 = 12.0;

/// Fenêtres qui se recouvrent en chaque point.
const OVERLAP: usize = 4;
/// Somme des carrés de ces fenêtres de Hann.
const WINDOW_GAIN: f32 = 1.5;
/// Durée visée d'une fenêtre, arrondie à la puissance de deux suivante.
const WINDOW_SECONDS: f64 = 0.08;
/// Sans attaque, le trajet est fixé par morceaux de cette durée.
const PIECE_SECONDS: f64 = 1.0;
/// Attente avant de fixer un tel morceau : une attaque toute proche passe devant.
const PATIENCE_SECONDS: f64 = 0.25;
/// Part d'un intervalle recopiée telle quelle après une attaque, et avant la suivante.
const COPIED_PART: f64 = 0.35;

/// Durée et hauteur d'un son, assez arrondies pour servir de clé.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shape {
    /// Durée obtenue pour une durée d'un million.
    stretch: u32,
    /// Centièmes de demi-ton.
    cents: i32,
    /// Retourné en dernier : les attaques ont été étirées à l'endroit.
    reversed: bool,
    /// La durée s'applique après lui.
    warp: Warp,
    /// Notes corrigées en premier, à leur place dans le fichier.
    tuning: Tuning,
}

impl Default for Shape {
    fn default() -> Self {
        Self::new(1.0, 0.0)
    }
}

impl Shape {
    /// `stretch` : durée obtenue sur durée d'origine.
    pub fn new(stretch: f64, semitones: f64) -> Self {
        let stretch = stretch.clamp(MIN_STRETCH, MAX_STRETCH);
        let semitones = semitones.clamp(-MAX_SEMITONES, MAX_SEMITONES);
        Self {
            stretch: (stretch * 1.0e6).round() as u32,
            cents: (semitones * 100.0).round() as i32,
            reversed: false,
            warp: Warp::default(),
            tuning: Tuning::default(),
        }
    }

    /// Le même son, lu à l'envers ou non.
    pub fn reversed(self, reversed: bool) -> Self {
        Self { reversed, ..self }
    }

    /// Le même son, étiré entre ces points.
    pub fn with_warp(self, warp: Warp) -> Self {
        Self { warp, ..self }
    }

    /// Le même son, ces notes corrigées.
    pub fn with_tuning(self, tuning: Tuning) -> Self {
        Self { tuning, ..self }
    }

    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    pub fn is_reversed(&self) -> bool {
        self.reversed
    }

    /// Durée obtenue pour un son de `seconds`.
    pub fn lasting(&self, seconds: f64) -> f64 {
        self.warp.place(seconds) * self.stretch()
    }

    pub fn stretch(&self) -> f64 {
        f64::from(self.stretch) / 1.0e6
    }

    /// Rapport des fréquences obtenues et d'origine.
    pub fn pitch(&self) -> f64 {
        (f64::from(self.cents) / 1200.0).exp2()
    }

    /// Vrai si le son reste tel quel.
    pub fn is_plain(&self) -> bool {
        !self.reversed && self.tuning.is_empty() && self.keeps_time()
    }

    /// Vrai si ni la durée ni la hauteur ne changent.
    pub(crate) fn keeps_time(&self) -> bool {
        self.stretch == 1_000_000 && self.cents == 0 && self.warp.is_empty()
    }
}

/// Instant de l'entrée dont la place en sortie est fixée.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    input: f64,
    output: f64,
    /// Attaque à recopier telle quelle.
    onset: bool,
}

/// Cherche les attaques : une montée brusque du niveau, dans le grave ou dans l'aigu.
pub(crate) struct Detector {
    /// Échantillons par mesure de niveau.
    block: usize,
    /// Niveaux récents : son entier et aigus.
    history: VecDeque<[f32; 2]>,
    /// Mesures à ignorer après une attaque.
    rest: usize,
    /// Prochain échantillon à examiner.
    position: usize,
    last: [f32; 2],
}

impl Detector {
    const HISTORY: usize = 8;
    /// Montée qui fait une attaque, en puissance : 7 dB.
    const RISE: f32 = 5.0;
    /// Puissance moyenne en dessous de laquelle rien ne compte : -60 dB.
    const FLOOR: f32 = 1.0e-6;

    pub fn block(&self) -> usize {
        self.block
    }

    pub fn new(sample_rate: u32) -> Self {
        Self {
            block: (sample_rate as usize / 200).max(1),
            history: VecDeque::with_capacity(Self::HISTORY + 1),
            rest: 0,
            position: 0,
            last: [0.0; 2],
        }
    }

    /// Examine un bloc de chaque canal. Renvoie le rang dans ce bloc de l'attaque qui y
    /// commence.
    pub fn push(&mut self, channels: &[&[f32]]) -> Option<usize> {
        let first = self.last;
        let mut level = [0.0_f32; 2];
        let mut count = 0;
        for (samples, last) in channels.iter().zip(&mut self.last) {
            for sample in *samples {
                let change = sample - *last;
                *last = *sample;
                level[0] += sample * sample;
                level[1] += change * change;
            }
            count += samples.len();
        }
        let level = level.map(|sum| sum / count.max(1) as f32);
        let known = self.history.len().max(1) as f32;
        let bounds = [0, 1].map(|band| {
            let before = self.history.iter().map(|old| old[band]).sum::<f32>() / known;
            (before * Self::RISE).max(Self::FLOOR)
        });
        let rises = level[0] > bounds[0] || level[1] > bounds[1];
        self.history.push_back(level);
        if self.history.len() > Self::HISTORY {
            self.history.pop_front();
        }
        self.position += self.block;
        if self.rest > 0 {
            self.rest -= 1;
            return None;
        }
        rises.then(|| {
            self.rest = Self::HISTORY;
            Self::locate(channels, first, bounds)
        })
    }

    /// Premier échantillon de la montée : une fraction de milliseconde s'entend quand
    /// deux pistes jouent le même coup.
    fn locate(channels: &[&[f32]], first: [f32; 2], bounds: [f32; 2]) -> usize {
        let rise = |(samples, mut last): (&&[f32], f32)| {
            samples.iter().position(|sample| {
                let change = sample - last;
                last = *sample;
                sample * sample > bounds[0] || change * change > bounds[1]
            })
        };
        channels
            .iter()
            .zip(first)
            .filter_map(rise)
            .min()
            .unwrap_or(0)
    }
}

struct Transform {
    forward: Arc<dyn RealToComplex<f32>>,
    backward: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    frame: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl Transform {
    fn new(size: usize) -> Self {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(size);
        let backward = planner.plan_fft_inverse(size);
        let length = forward.get_scratch_len().max(backward.get_scratch_len());
        let phase = |index: usize| TAU * index as f32 / size as f32;
        Self {
            window: (0..size).map(|i| 0.5 - 0.5 * phase(i).cos()).collect(),
            frame: vec![0.0; size],
            scratch: vec![Complex32::default(); length],
            forward,
            backward,
        }
    }

    /// Spectre de la fenêtre centrée sur `center`. Hors du son, du silence.
    fn analyse(&mut self, input: &Input, channel: usize, center: i64, spectrum: &mut [Complex32]) {
        let first = center - self.window.len() as i64 / 2;
        let samples = &input.channels[channel];
        for (index, (sample, window)) in self.frame.iter_mut().zip(&self.window).enumerate() {
            let at = first + index as i64 - input.base as i64;
            let found = usize::try_from(at).ok().and_then(|at| samples.get(at));
            *sample = found.map_or(0.0, |found| found * window);
        }
        let length = self.forward.get_scratch_len();
        // Les longueurs sont celles du plan : aucune erreur possible.
        let _ = self.forward.process_with_scratch(
            &mut self.frame,
            spectrum,
            &mut self.scratch[..length],
        );
    }

    /// Ajoute à `output` le son de ce spectre, qui est détruit.
    fn add(&mut self, spectrum: &mut [Complex32], output: &mut VecDeque<f32>) {
        // Un son réel n'a pas de partie imaginaire à ces deux bouts.
        for edge in [0, spectrum.len() - 1] {
            spectrum[edge].im = 0.0;
        }
        let length = self.backward.get_scratch_len();
        let _ = self.backward.process_with_scratch(
            spectrum,
            &mut self.frame,
            &mut self.scratch[..length],
        );
        let gain = 1.0 / (self.frame.len() as f32 * WINDOW_GAIN);
        for ((output, sample), window) in output.iter_mut().zip(&self.frame).zip(&self.window) {
            *output += sample * window * gain;
        }
    }
}

/// Partie de l'entrée encore utile.
struct Input {
    channels: Vec<Vec<f32>>,
    /// Rang de son premier échantillon.
    base: usize,
}

impl Input {
    fn end(&self) -> usize {
        self.base + self.channels[0].len()
    }

    fn forget_before(&mut self, position: usize) {
        let count = position.saturating_sub(self.base);
        // Par gros morceaux : chacun déplace tout le reste.
        if count > 65_536 {
            let count = count.min(self.channels[0].len());
            for channel in &mut self.channels {
                channel.drain(..count);
            }
            self.base += count;
        }
    }
}

/// Étire un son reçu par blocs. Le résultat dure exactement `ratio` fois l'entrée, à
/// l'arrondi près ; avec des points d'ancrage, chacun tombe aussi à sa place.
pub(crate) struct Stretcher {
    ratio: f64,
    /// Points imposés, avant `ratio`.
    warp: Warp,
    sample_rate: f64,
    /// Rang du prochain point imposé à fixer.
    next: usize,
    /// Dernier point imposé fixé.
    imposed: f64,
    /// Une attaque plus proche d'un point imposé que cela est la même.
    gap: f64,
    size: usize,
    hop: usize,
    transform: Transform,
    input: Input,
    /// Longueur totale de l'entrée, une fois connue.
    length: Option<usize>,
    detector: Detector,
    anchors: VecDeque<Anchor>,
    piece: f64,
    patience: f64,
    /// Rang de la prochaine fenêtre de sortie. Celles qui précèdent le début du son le
    /// recouvrent aussi.
    frame: i64,
    /// Centre de la fenêtre précédente dans l'entrée.
    previous: Option<i64>,
    /// Attaque déjà recalée, par sa place en entrée.
    aligned: f64,
    /// Rotation appliquée à chaque fréquence.
    turns: Vec<Complex32>,
    /// Par canal : spectre lu, spectre lu un pas plus tôt, dernier spectre écrit.
    spectra: Vec<[Vec<Complex32>; 3]>,
    energy: Vec<f32>,
    /// Énergie avant et après une attaque.
    around: [Vec<f32>; 2],
    /// Sortie en cours d'addition, depuis `written`.
    output: Vec<VecDeque<f32>>,
    /// Rang du premier échantillon de `output` ; négatif avant le début du son.
    written: i64,
}

impl Stretcher {
    /// Pour ce son ; `pitch` : allongement de plus, avant une relecture plus rapide.
    pub fn of_shape(shape: &Shape, sample_rate: u32, channels: usize) -> Self {
        Self {
            warp: shape.warp.clone(),
            ..Self::new(shape.stretch() * shape.pitch(), sample_rate, channels)
        }
    }

    fn new(ratio: f64, sample_rate: u32, channels: usize) -> Self {
        let rate = f64::from(sample_rate);
        let size = ((rate * WINDOW_SECONDS) as usize)
            .next_power_of_two()
            .max(256);
        let bins = size / 2 + 1;
        let spectrum = || vec![Complex32::default(); bins];
        Self {
            ratio,
            warp: Warp::default(),
            sample_rate: rate,
            next: 0,
            imposed: f64::NEG_INFINITY,
            gap: rate * MIN_WARP_GAP * 0.9,
            size,
            hop: size / OVERLAP,
            transform: Transform::new(size),
            input: Input {
                channels: vec![Vec::new(); channels],
                base: 0,
            },
            length: None,
            detector: Detector::new(sample_rate),
            anchors: VecDeque::from([Anchor {
                input: 0.0,
                output: 0.0,
                onset: true,
            }]),
            piece: rate * PIECE_SECONDS,
            patience: rate * PATIENCE_SECONDS,
            frame: 1 - OVERLAP as i64 / 2,
            previous: None,
            aligned: 0.0,
            turns: vec![Complex32::new(1.0, 0.0); bins],
            spectra: (0..channels)
                .map(|_| [spectrum(), spectrum(), spectrum()])
                .collect(),
            energy: vec![0.0; bins],
            around: [vec![0.0; bins], vec![0.0; bins]],
            output: vec![VecDeque::from(vec![0.0; size]); channels],
            written: (1 - OVERLAP as i64 / 2) * (size / OVERLAP) as i64 - size as i64 / 2,
        }
    }

    /// Reçoit la suite du son et ajoute à `ready` ce qui est définitif.
    pub fn push(&mut self, channels: &[&[f32]], ready: &mut [Vec<f32>]) {
        for (kept, channel) in self.input.channels.iter_mut().zip(channels) {
            kept.extend_from_slice(channel);
        }
        self.detect();
        self.run(ready);
    }

    /// Termine le son.
    pub fn finish(&mut self, ready: &mut [Vec<f32>]) {
        let length = self.input.end();
        self.length = Some(length);
        self.impose(length as f64 - self.gap);
        self.anchors.push_back(Anchor {
            input: length as f64,
            output: self.total(length) as f64,
            onset: false,
        });
        self.run(ready);
    }

    fn total(&self, length: usize) -> usize {
        self.place(length as f64).round() as usize
    }

    /// Place en sortie d'un instant de l'entrée.
    fn place(&self, input: f64) -> f64 {
        self.warp.place(input / self.sample_rate) * self.sample_rate * self.ratio
    }

    fn fix(&mut self, input: f64, onset: bool) {
        let output = self.place(input);
        self.anchors.push_back(Anchor {
            input,
            output,
            onset,
        });
    }

    fn next_point(&self) -> Option<f64> {
        let point = self.warp.points().nth(self.next)?;
        Some(point[0] * self.sample_rate)
    }

    /// Fixe les points imposés qui précèdent `limit`.
    fn impose(&mut self, limit: f64) {
        while let Some(input) = self.next_point()
            && input < limit
        {
            self.next += 1;
            self.imposed = input;
            self.fix(input, true);
        }
    }

    /// Vrai si un point imposé est déjà là, ou juste après.
    fn is_imposed(&self, input: f64) -> bool {
        let next = self.next_point();
        input - self.imposed < self.gap || next.is_some_and(|next| next - input < self.gap)
    }

    /// Cherche les attaques et fixe le trajet jusqu'à elles.
    fn detect(&mut self) {
        let block = self.detector.block;
        while self.detector.position + block <= self.input.end() {
            let position = self.detector.position;
            let from = position - self.input.base;
            let blocks = self.input.channels.iter();
            let blocks: Vec<_> = blocks.map(|channel| &channel[from..from + block]).collect();
            let onset = self.detector.push(&blocks);
            let onset = onset
                .filter(|_| position > 0)
                .map(|offset| (position + offset) as f64);
            // Un point imposé attend l'attaque qui le précéderait encore.
            self.impose(onset.unwrap_or(position as f64) - self.gap);
            let last = self.anchors.back().map_or(0.0, |anchor| anchor.input);
            let elapsed = position as f64 - last;
            if let Some(onset) = onset
                && !self.is_imposed(onset)
            {
                self.fix(onset, true);
            } else if elapsed >= self.piece + self.patience {
                self.fix(last + self.piece, false);
            }
        }
    }

    /// Place dans l'entrée de l'instant `output` de la sortie, et l'attaque recopiée là.
    fn source(&self, output: f64) -> Option<(f64, Option<f64>)> {
        if output < 0.0 {
            return Some((output, None));
        }
        let after = self
            .anchors
            .iter()
            .position(|anchor| anchor.output > output);
        let Some(after) = after else {
            // Après la fin du son.
            let end = self.length.and(self.anchors.back())?;
            return Some((end.input + output - end.output, None));
        };
        let (from, to) = (self.anchors[after.max(1) - 1], self.anchors[after]);
        let gaps = [to.input - from.input, to.output - from.output];
        // Une attaque seule dans l'intervalle prend la part de l'autre.
        let part = if from.onset && to.onset {
            COPIED_PART
        } else {
            2.0 * COPIED_PART
        };
        let most = (gaps[0].min(gaps[1]) * part).min(self.size as f64 / 2.0);
        let copied = |anchor: Anchor| if anchor.onset { most } else { 0.0 };
        let (head, tail) = (copied(from), copied(to));
        let (past, left) = (output - from.output, to.output - output);
        Some(if past <= head {
            (from.input + past, from.onset.then_some(from.input))
        } else if left <= tail {
            (to.input - left, to.onset.then_some(to.input))
        } else {
            let speed = (gaps[0] - head - tail) / (gaps[1] - head - tail);
            (from.input + head + (past - head) * speed, None)
        })
    }

    /// Calcule toutes les fenêtres possibles.
    fn run(&mut self, ready: &mut [Vec<f32>]) {
        loop {
            let time = self.frame * self.hop as i64;
            let total = self.length.map(|length| self.total(length));
            if total.is_some_and(|total| self.written >= total as i64) {
                return;
            }
            let Some((center, onset)) = self.source(time as f64) else {
                return;
            };
            let center = center.round() as i64;
            let known = self.input.end() as i64;
            // Après une attaque, il faut aussi voir ce qui la suit.
            let seen = onset.map_or(0, |onset| onset as i64 + self.size as i64);
            if self.length.is_none() && known < seen.max(center + self.size as i64) {
                return;
            }
            self.synthesize(center, onset);
            self.frame += 1;
            self.emit(total, ready);
            // Les repères déjà passés, et l'entrée que plus personne ne lira.
            while self.anchors.len() > 2 && self.anchors[1].output <= time as f64 {
                self.anchors.pop_front();
            }
            let oldest = center - 2 * self.size as i64;
            let oldest = usize::try_from(oldest).unwrap_or(0);
            self.input.forget_before(oldest.min(self.detector.position));
        }
    }

    /// Lit la fenêtre centrée sur `center` et l'ajoute à la sortie.
    fn synthesize(&mut self, center: i64, onset: Option<f64>) {
        for (channel, [read, _, _]) in self.spectra.iter_mut().enumerate() {
            self.transform.analyse(&self.input, channel, center, read);
        }
        let hop = self.hop as i64;
        let fresh = onset.filter(|onset| *onset > self.aligned);
        match self.previous {
            None => {}
            // Lu à la vitesse normale : le son se recopie, rien à recaler.
            Some(previous)
                if previous + hop == center && (fresh.is_none() || self.is_untouched()) => {}
            Some(_) => {
                for (channel, [_, before, _]) in self.spectra.iter_mut().enumerate() {
                    self.transform
                        .analyse(&self.input, channel, center - hop, before);
                }
                if let Some(onset) = fresh {
                    self.aligned = onset;
                    self.compare(onset as i64);
                }
                self.realign(fresh.is_some());
            }
        }
        self.previous = Some(center);
        for ([read, scratch, wrote], output) in self.spectra.iter_mut().zip(&mut self.output) {
            for ((wrote, read), turn) in wrote.iter_mut().zip(&*read).zip(&self.turns) {
                *wrote = read * turn;
            }
            scratch.copy_from_slice(wrote);
            self.transform.add(scratch, output);
        }
    }

    fn is_untouched(&self) -> bool {
        let one = Complex32::new(1.0, 0.0);
        self.turns.iter().all(|turn| *turn == one)
    }

    /// Mesure l'énergie juste avant et juste après une attaque.
    fn compare(&mut self, onset: i64) {
        let half = self.size as i64 / 2;
        for (energy, center) in self.around.iter_mut().zip([onset - half, onset + half]) {
            energy.fill(0.0);
            for (channel, [_, scratch, _]) in self.spectra.iter_mut().enumerate() {
                self.transform
                    .analyse(&self.input, channel, center, scratch);
                for (energy, bin) in energy.iter_mut().zip(&*scratch) {
                    *energy += bin.norm_sqr();
                }
            }
        }
    }

    /// Choisit la rotation de chaque fréquence pour que la sortie prolonge la fenêtre
    /// précédente. Autour d'un pic, toutes tournent ensemble : c'est ce qui évite le son
    /// creux de l'étirement classique. Les canaux aussi : la stéréo ne bouge pas.
    fn realign(&mut self, attack: bool) {
        for bin in 0..self.energy.len() {
            let mut turn = Complex32::default();
            let mut energy = 0.0;
            for [read, before, wrote] in &self.spectra {
                turn += wrote[bin] * before[bin].conj();
                energy += read[bin].norm_sqr();
            }
            let size = turn.norm();
            self.turns[bin] = if size > f32::MIN_POSITIVE {
                turn / size
            } else {
                Complex32::new(1.0, 0.0)
            };
            self.energy[bin] = energy;
        }
        let energy = &self.energy;
        let is_peak = |bin: usize| {
            let around = &energy[bin.saturating_sub(2)..(bin + 3).min(energy.len())];
            around.iter().all(|other| *other <= energy[bin])
        };
        let mut from = 0;
        let mut peak = (0..energy.len()).find(|bin| is_peak(*bin)).unwrap_or(0);
        while from < energy.len() {
            let next = (peak + 1..energy.len()).find(|bin| is_peak(*bin));
            // La frontière est au plus creux entre deux pics.
            let to = next.map_or(energy.len(), |next| {
                let between = (peak + 1..=next).min_by(|a, b| energy[*a].total_cmp(&energy[*b]));
                between.unwrap_or(next)
            });
            let sum = |energy: &[f32]| energy[from..to].iter().sum::<f32>();
            // Une fréquence qui apparaît avec l'attaque prend la phase d'origine ; une
            // note déjà tenue continue.
            let turn = if attack && sum(&self.around[1]) > 2.0 * sum(&self.around[0]) {
                Complex32::new(1.0, 0.0)
            } else {
                self.turns[peak]
            };
            self.turns[from..to].fill(turn);
            from = to;
            peak = next.unwrap_or(peak);
        }
    }

    /// Sort ce qu'aucune fenêtre ne changera plus.
    fn emit(&mut self, total: Option<usize>, ready: &mut [Vec<f32>]) {
        let end = total.map_or(i64::MAX, |total| total as i64);
        for (output, ready) in self.output.iter_mut().zip(ready) {
            for (index, sample) in (self.written..).zip(output.drain(..self.hop)) {
                if (0..end).contains(&index) {
                    ready.push(sample);
                }
            }
            output.extend(std::iter::repeat_n(0.0, self.hop));
        }
        self.written += self.hop as i64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn stretch(ratio: f64, channels: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
        let mut stretcher = Stretcher::new(ratio, RATE, channels.len());
        let mut ready = vec![Vec::new(); channels.len()];
        let length = channels[0].len();
        for from in (0..length).step_by(block) {
            let blocks: Vec<_> = channels
                .iter()
                .map(|channel| &channel[from..(from + block).min(length)])
                .collect();
            stretcher.push(&blocks, &mut ready);
        }
        stretcher.finish(&mut ready);
        ready
    }

    fn sine(frequency: f32, seconds: f32) -> Vec<f32> {
        let step = TAU * frequency / RATE as f32;
        let frames = (seconds * RATE as f32) as usize;
        // Modulo un tour : la précision tient dans la durée.
        let turns = (0..frames).map(|frame| f64::from(step) * frame as f64);
        turns.map(|phase| 0.5 * phase.sin() as f32).collect()
    }

    /// Bruit qui s'éteint vite, comme une caisse claire.
    fn drum(at: &[usize], length: usize) -> Vec<f32> {
        let mut sound = vec![0.0; length];
        let mut seed = 1_u32;
        for start in at {
            for (index, sample) in sound[*start..].iter_mut().take(6_000).enumerate() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                *sample += 0.8 * noise * (-(index as f32) / 900.0).exp();
            }
        }
        sound
    }

    /// Fréquence d'après les passages par zéro.
    fn frequency(sound: &[f32]) -> f32 {
        let rises: Vec<f32> = sound
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
            .map(|(index, pair)| index as f32 - pair[0] / (pair[1] - pair[0]))
            .collect();
        (rises.len() - 1) as f32 * RATE as f32 / (rises[rises.len() - 1] - rises[0])
    }

    fn largest_step(sound: &[f32]) -> f32 {
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    }

    #[test]
    fn a_held_note_keeps_its_pitch_and_level() {
        let note = sine(440.0, 3.0);
        for ratio in [0.25, 0.75, 1.3, 2.0, 4.0] {
            let result = &stretch(ratio, std::slice::from_ref(&note), 1_000)[0];
            assert_eq!(result.len(), (note.len() as f64 * ratio).round() as usize);
            let middle = &result[6_000..result.len() - 6_000];
            assert!((frequency(middle) - 440.0).abs() < 0.5, "{ratio}");
            let step = largest_step(middle);
            assert!(step < 0.032, "x{ratio} : saut de {step}");
            for part in middle.as_chunks::<2_400>().0 {
                let peak = part.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
                assert!((peak - 0.5).abs() < 0.05, "x{ratio} : crête de {peak}");
            }
        }
    }

    #[test]
    fn drums_land_on_the_new_grid_with_their_attack() {
        // Des doubles croches à 90 BPM, amenées à 120.
        let step = 8_000;
        let hits: Vec<_> = (0..16).map(|hit| hit * step).collect();
        let sound = drum(&hits, 16 * step);
        for ratio in [0.75, 1.5] {
            let result = &stretch(ratio, std::slice::from_ref(&sound), 4_096)[0];
            for hit in &hits {
                let place = (*hit as f64 * ratio).round() as usize;
                // Les premières millisecondes sont celles d'origine, à la même place.
                let original = &sound[*hit..hit + 480];
                let heard = &result[place..place + 480];
                let error: f32 = original
                    .iter()
                    .zip(heard)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum();
                let power: f32 = original.iter().map(|sample| sample.powi(2)).sum();
                assert!(error < 0.05 * power, "x{ratio}, {hit} : {}", error / power);
                // Et rien ne l'annonce.
                if place > 0 {
                    let before = &result[place - 480..place - 96];
                    let peak = before.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
                    assert!(peak < 0.08, "x{ratio}, {hit} : {peak} avant l'attaque");
                }
            }
        }
    }

    #[test]
    fn a_note_under_drums_stays_continuous() {
        let hits: Vec<_> = (1..8).map(|hit| hit * 24_000).collect();
        let drums = drum(&hits, 8 * 24_000);
        let note = sine(220.0, 4.0);
        let both: Vec<_> = drums.iter().zip(&note).map(|(a, b)| a + b).collect();
        let result = &stretch(1.25, &[both], 4_096)[0];
        // Loin des coups, la note seule, à son niveau.
        for hit in hits {
            let quiet = hit * 5 / 4 + 15_000;
            let part = &result[quiet..quiet + 6_000];
            assert!((frequency(part) - 220.0).abs() < 2.0);
            let peak = part.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
            assert!((peak - 0.5).abs() < 0.08, "{peak}");
        }
    }

    #[test]
    fn nothing_changes_at_normal_speed() {
        let sound = [drum(&[3_000, 20_000, 41_000], 60_000), sine(300.0, 1.25)];
        let result = stretch(1.0, &sound, 777);
        for (before, after) in sound.iter().zip(&result) {
            assert_eq!(before.len(), after.len());
            for (before, after) in before.iter().zip(after) {
                assert!((before - after).abs() < 1.0e-4, "{before} {after}");
            }
        }
    }

    #[test]
    fn channels_stay_together_and_blocks_do_not_matter() {
        let left = sine(500.0, 2.0);
        let right: Vec<f32> = left.iter().map(|sample| -0.5 * sample).collect();
        let sound = [left, right];
        let result = stretch(1.7, &sound, 512);
        for (left, right) in result[0].iter().zip(&result[1]) {
            assert!((right + 0.5 * left).abs() < 1.0e-4);
        }
        assert_eq!(result, stretch(1.7, &sound, 30_000));
    }

    #[test]
    fn short_and_silent_sounds_are_fine() {
        for length in [0, 1, 100, 5_000] {
            let result = stretch(1.5, &[vec![0.0; length]], 64);
            assert_eq!(result[0].len(), (length as f64 * 1.5).round() as usize);
            assert!(result[0].iter().all(|sample| *sample == 0.0));
        }
    }

    #[test]
    fn hits_go_where_they_are_sent_without_doubling() {
        // Joués à la main : en avance ou en retard sur une grille de 12 000.
        let drift = [0, 700, -900, 400, 1_200, -300, -1_100, 0];
        let played: Vec<usize> = (0..8)
            .map(|hit| (12_000 * hit as i64 + 6_000 + drift[hit]) as usize)
            .collect();
        let sound = drum(&played, 104_000);
        let seconds = |frames: usize| frames as f64 / f64::from(RATE);
        let mut points: Vec<[f64; 2]> = (0..8)
            .map(|hit| [seconds(played[hit]), seconds(12_000 * hit + 6_000)])
            .collect();
        points.push([seconds(103_000); 2]);
        for (ratio, rate) in [(1.0, 1.0), (1.25, 1.25)] {
            let shape = Shape::new(ratio, 0.0).with_warp(Warp::new(&points));
            let mut stretcher = Stretcher::of_shape(&shape, RATE, 1);
            let mut ready = vec![Vec::new()];
            for block in sound.chunks(4_096) {
                stretcher.push(&[block], &mut ready);
            }
            stretcher.finish(&mut ready);
            assert_eq!(ready[0].len(), (104_000.0 * rate) as usize);
            let mut finder = crate::AttackFinder::new(RATE);
            finder.push(&ready[0], &ready[0]);
            let found = finder.finish();
            assert_eq!(found.len(), 8, "{found:?}");
            for (hit, attack) in found.iter().enumerate() {
                let wanted = seconds(12_000 * hit + 6_000) * rate;
                assert!((attack.time - wanted).abs() < 0.001, "{hit} : {attack:?}");
            }
        }
    }

    #[test]
    fn shapes_are_rounded_and_bounded() {
        assert!(Shape::new(1.000_000_1, 0.001).is_plain());
        assert_eq!(Shape::new(90.0 / 120.0, 0.0).stretch(), 0.75);
        assert_eq!(Shape::new(9.0, 0.0).stretch(), MAX_STRETCH);
        assert_eq!(Shape::new(1.0, 12.0).pitch(), 2.0);
    }
}

//! Sources d'un son : ondes et tables, FM, corde pincée, son enregistré et bruit. Temps
//! réel : ni allocation, ni verrou.

use std::f32::consts::TAU;

use crate::dsp::pan_gains;
use crate::synth::MAX_PITCH;

use super::settings::{
    GlobalParam, MAX_LINKS, MAX_VOICES, OPERATORS, Param, Shape, SourceKind, SourceParam,
};
use super::table::{Table, Wave};
use super::{Sound, clip_samples};

/// Les mouvements sont calculés à ce pas, et les niveaux glissent d'un pas à l'autre.
pub(super) const TICK: usize = 16;
pub(super) type Stereo = [[f32; TICK]; 2];

/// Un tour, dans l'unité des phases.
const TURN: f32 = 4_294_967_296.0;
/// Modulation d'un opérateur à plein niveau, en radians.
const OPERATOR_DEPTH: f32 = 10.0;
const MAX_GRAINS: usize = 16;
/// Note la plus grave d'une corde.
const LOWEST_HZ: f32 = 16.0;

/// Hasard reproductible : la même note au même endroit donne le même son.
#[derive(Clone, Copy)]
pub(super) struct Random(u32);

impl Random {
    pub fn new(seed: u64) -> Self {
        let mixed = (seed ^ (seed >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Self((mixed >> 32) as u32 | 1)
    }

    fn bits(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// Entre -1 et 1.
    #[inline]
    pub fn signed(&mut self) -> f32 {
        self.bits() as i32 as f32 / (TURN / 2.0)
    }

    /// Entre 0 et 1.
    pub fn positive(&mut self) -> f32 {
        (self.bits() >> 8) as f32 / (1 << 24) as f32
    }
}

/// Valeur qui rejoint sa cible en ligne droite, le temps d'un pas.
#[derive(Clone, Copy, Default)]
pub(super) struct Ramp {
    value: f32,
    step: f32,
}

impl Ramp {
    fn snap(&mut self, value: f32) {
        *self = Self { value, step: 0.0 };
    }

    pub fn aim(&mut self, target: f32) {
        self.step = (target - self.value) / TICK as f32;
    }

    /// Vrai si elle vaut ou va valoir autre chose que zéro.
    pub fn is_on(&self) -> bool {
        self.value != 0.0 || self.step != 0.0
    }

    pub fn set(&mut self, target: f32, fresh: bool) {
        if fresh {
            self.snap(target);
        } else {
            self.aim(target);
        }
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        self.value += self.step;
        self.value
    }
}

/// Réglages du moment pour une voix : ceux du son, et ceux que ses liaisons déplacent.
pub(super) struct Live<'a> {
    pub base: &'a [f32; Param::COUNT],
    pub sound: &'a Sound,
    pub moved: &'a [f32; MAX_LINKS],
}

impl Live<'_> {
    #[inline]
    pub fn get(&self, param: Param) -> f32 {
        let index = param.index();
        match self.sound.slot(index) {
            Some(slot) => self.moved[slot],
            None => self.base[index],
        }
    }

    pub fn global(&self, param: GlobalParam) -> f32 {
        self.get(Param::Global(param))
    }
}

/// Sinus d'une phase en tours, un tour valant 2^32.
#[inline(always)]
pub(super) fn sine(phase: u32) -> f32 {
    // Demi-tours de -1 à 1, repliés sur la partie montante.
    let x = phase as i32 as f32 * (2.0 / TURN);
    let x = if x.abs() > 0.5 { x.signum() - x } else { x };
    let y = x * x;
    x * (std::f32::consts::PI
        + y * (-5.167_712_8 + y * (2.550_164 + y * (-0.599_264_5 + y * 0.082_145_9))))
}

/// Écart de phase, en tours, dans l'unité des phases.
#[inline(always)]
fn turns(value: f32) -> u32 {
    (value * TURN) as i64 as u32
}

/// Pas de phase d'une fréquence en tours par échantillon.
fn step(speed: f32) -> u32 {
    turns(speed.clamp(0.0, 0.5))
}

/// Montages des opérateurs : modulateurs de chacun, puis ceux qu'on entend.
const ALGORITHMS: [([u8; OPERATORS], u8); 8] = [
    ([0, 0b0001, 0b0010, 0b0100], 0b1000),
    ([0, 0, 0b0011, 0b0100], 0b1000),
    ([0, 0, 0b0010, 0b0101], 0b1000),
    ([0, 0b0001, 0, 0b0110], 0b1000),
    ([0, 0b0001, 0, 0b0100], 0b1010),
    ([0, 0b0001, 0b0001, 0b0001], 0b1110),
    ([0, 0b0001, 0, 0], 0b1110),
    ([0, 0, 0, 0], 0b1111),
];

const RATIOS: [SourceParam; OPERATORS] = [
    SourceParam::Ratio1,
    SourceParam::Ratio2,
    SourceParam::Ratio3,
    SourceParam::Ratio4,
];
const LEVELS: [SourceParam; OPERATORS] = [
    SourceParam::Operator1,
    SourceParam::Operator2,
    SourceParam::Operator3,
    SourceParam::Operator4,
];

#[derive(Clone, Copy, Default)]
struct Grain {
    /// Place dans le son et avance, en échantillons.
    place: f64,
    step: f64,
    age: f32,
    /// Inverse de sa durée ; 0 : libre.
    rate: f32,
}

/// Chemin de lecture d'un son enregistré.
#[derive(Clone, Copy, Default)]
struct Tape {
    place: f64,
    step: f64,
    /// Échantillons avant le prochain grain.
    wait: f32,
    interval: f32,
    rate: f32,
    scatter: f64,
    /// Avance du point où naissent les grains.
    travel: f64,
    gain: f32,
    ended: bool,
    grains: [Grain; MAX_GRAINS],
}

#[derive(Clone, Copy, Default)]
struct Cord {
    write: usize,
    delay: Ramp,
    gain: f32,
    side: f32,
    past: [f32; 2],
}

/// État d'une source dans une voix.
#[derive(Clone, Copy, Default)]
pub(super) struct Source {
    /// Aucun pas n'a encore été calculé.
    fresh: bool,
    levels: [Ramp; 2],
    count: usize,
    phases: [u32; MAX_VOICES],
    steps: [u32; MAX_VOICES],
    gains: [[f32; 2]; MAX_VOICES],
    /// Version de la table.
    level: usize,
    position: Ramp,
    warp: Ramp,
    /// Ondes de départ du glissement, dans la table et dans ses déformations.
    frame: usize,
    dose: usize,
    pulse: Ramp,
    depth: Ramp,
    modulator: u32,
    modulator_step: u32,
    /// Avance de phase, en tours, qui fait partir l'onde de zéro malgré la modulation.
    lead: f32,
    operator_levels: [Ramp; OPERATORS],
    operator_phases: [[u32; OPERATORS]; MAX_VOICES],
    operator_steps: [[u32; OPERATORS]; MAX_VOICES],
    feedback: Ramp,
    echoes: [[f32; 2]; MAX_VOICES],
    cord: Cord,
    tape: Tape,
    /// Filtre du bruit.
    dark: [f32; 2],
    color: f32,
    spread: f32,
}

/// Points de mémoire d'une corde.
pub(super) fn cord_length(rate: f32) -> usize {
    ((rate / LOWEST_HZ) as usize + 8).next_power_of_two()
}

/// Place dans un groupe d'ondes : la première de deux voisines, et la cible ramenée entre
/// elles. Un grand saut prend quelques pas de plus, sans jamais claquer.
fn between(ramp: &mut Ramp, target: f32, count: usize, fresh: bool) -> usize {
    let last = count.saturating_sub(2);
    if fresh {
        ramp.snap(target);
    }
    // Une rampe arrondie s'arrête parfois juste avant une onde, et y resterait.
    let near = ramp.value.round();
    if (ramp.value - near).abs() < 1.0e-4 {
        ramp.value = near;
    }
    let mut first = (ramp.value.max(0.0) as usize).min(last);
    if target < ramp.value && ramp.value <= first as f32 && first > 0 {
        first -= 1;
    }
    ramp.aim(target.clamp(first as f32, first as f32 + 1.0));
    first
}

impl Source {
    /// Prépare une nouvelle note.
    pub fn start(&mut self) {
        *self = Self {
            fresh: true,
            ..Self::default()
        };
    }

    /// Repince la corde ou relance l'enregistrement, sans toucher aux ondes.
    pub fn strike(&mut self) {
        self.cord = Cord::default();
        self.tape = Tape::default();
    }

    /// Calcule le prochain pas. `pitch` : hauteur de la note, en demi-tons.
    pub fn tick(
        &mut self,
        live: &Live,
        rank: usize,
        pitch: f32,
        rate: f32,
        cord: &mut [f32],
        random: &mut Random,
    ) {
        let get = |param| live.get(Param::Source(rank as u8, param));
        let kind = live.sound.kind(rank);
        let fresh = std::mem::take(&mut self.fresh);
        let (left, right) = pan_gains(get(SourceParam::Pan));
        let level = get(SourceParam::Level);
        self.levels[0].set(level * left, fresh);
        self.levels[1].set(level * right, fresh);
        let pitch = pitch + get(SourceParam::Pitch) + get(SourceParam::Fine) / 100.0;
        let speed = 440.0 * ((pitch - 69.0) / 12.0).exp2() / rate;
        match kind {
            SourceKind::Off => {}
            SourceKind::Wave(_) | SourceKind::Table { .. } => {
                self.superpose(&get, speed, fresh, random);
                let depth = get(SourceParam::FmDepth) / TAU;
                self.depth.set(depth, fresh);
                if fresh {
                    self.lead = depth;
                }
                let ratio = get(SourceParam::FmRatio);
                self.modulator_step = step(speed * ratio);
                let highest = self.steps[..self.count].iter().max().copied();
                let highest = highest.unwrap_or(0) as f32 / TURN;
                // La modulation porte la fréquence plus haut par instants.
                let reach = 1.0 + get(SourceParam::FmDepth) * ratio;
                let Some(table) = live.sound.table(rank) else {
                    return;
                };
                self.level = table.level(highest * reach);
                if let SourceKind::Wave(shape) = kind {
                    self.frame = Table::shape_frame(shape);
                    self.pulse.set(get(SourceParam::PulseWidth), fresh);
                } else {
                    let position = get(SourceParam::Position) * (table.frames - 1) as f32;
                    self.frame = between(&mut self.position, position, table.frames, fresh);
                    let warp = get(SourceParam::Warp) * (table.warps - 1) as f32;
                    self.dose = between(&mut self.warp, warp, table.warps, fresh);
                }
            }
            SourceKind::Fm { .. } => {
                self.superpose(&get, speed, fresh, random);
                self.feedback
                    .set(get(SourceParam::Feedback) / TAU * 4.0, fresh);
                for operator in 0..OPERATORS {
                    let ratio = get(RATIOS[operator]);
                    let top = self.steps[..self.count].iter().max().copied().unwrap_or(0);
                    // Au-delà de ce que le son peut porter, l'opérateur se tait.
                    let audible = top as f32 * ratio <= TURN / 2.0;
                    let level = if audible { get(LEVELS[operator]) } else { 0.0 };
                    self.operator_levels[operator].set(level, fresh);
                    for voice in 0..self.count {
                        self.operator_steps[voice][operator] =
                            (self.steps[voice] as f32 * ratio) as i64 as u32;
                    }
                }
            }
            SourceKind::String => {
                let period = (1.0 / speed.max(1.0e-6)).clamp(4.0, cord.len() as f32 - 8.0);
                // Le filtre de la boucle retarde d'un échantillon.
                let first = self.cord.write == 0;
                self.cord.delay.set(period - 1.0, first);
                self.cord.gain = (-6.907_755 * period / (get(SourceParam::Ring) * rate)).exp();
                self.cord.side = 0.25 * get(SourceParam::Damping);
                if first {
                    let bright = get(SourceParam::Bright);
                    self.pluck(cord, period, bright, get(SourceParam::Pluck), random);
                }
            }
            SourceKind::Sample { grains, root, .. } => {
                let Some((left, _)) = clip_samples(live.sound.clip(rank)) else {
                    return;
                };
                let length = left.len() as f64;
                let tape = &mut self.tape;
                let root = f32::from(root.min(MAX_PITCH));
                tape.step = f64::from((pitch - root) / 12.0).exp2();
                if tape.rate == 0.0 {
                    tape.place = f64::from(get(SourceParam::Start)) * length;
                }
                let duration = get(SourceParam::GrainSize) / 1_000.0;
                let density = get(SourceParam::Density);
                tape.rate = 1.0 / (duration * rate).max(1.0);
                tape.interval = rate / density;
                tape.scatter = f64::from(get(SourceParam::Scatter)) * length;
                tape.travel = f64::from(get(SourceParam::Speed));
                let overlap = (duration * density).clamp(1.0, MAX_GRAINS as f32);
                tape.gain = if grains { 1.0 / overlap.sqrt() } else { 1.0 };
            }
            SourceKind::Noise => {
                self.color = get(SourceParam::Color);
                self.spread = get(SourceParam::Width);
            }
        }
    }

    /// Répartit les voix superposées en hauteur et dans la largeur.
    fn superpose(
        &mut self,
        get: &impl Fn(SourceParam) -> f32,
        speed: f32,
        fresh: bool,
        random: &mut Random,
    ) {
        let count = (get(SourceParam::Voices).round() as usize).clamp(1, MAX_VOICES);
        let hazard = get(SourceParam::Random);
        for voice in if fresh { 0 } else { self.count }..count {
            self.phases[voice] = turns(random.positive() * hazard);
            for phase in &mut self.operator_phases[voice] {
                *phase = turns(random.positive() * hazard);
            }
            self.echoes[voice] = [0.0; 2];
        }
        self.count = count;
        let (spread, width) = (get(SourceParam::Spread), get(SourceParam::Width));
        let gain = 1.0 / (count as f32).sqrt();
        for voice in 0..count {
            if count == 1 {
                self.steps[0] = step(speed);
                self.gains[0] = [1.0; 2];
                break;
            }
            let place = 2.0 * voice as f32 / (count - 1) as f32 - 1.0;
            self.steps[voice] = step(speed * (place * spread / 1_200.0).exp2());
            // Alternées, sinon les voix graves iraient toutes du même côté.
            let side = if voice % 2 == 0 { place } else { -place };
            let (left, right) = pan_gains(side * width);
            self.gains[voice] = [gain * left, gain * right];
        }
    }

    /// Remplit la corde d'un bruit bref, creusé selon l'endroit pincé.
    fn pluck(
        &mut self,
        cord: &mut [f32],
        period: f32,
        bright: f32,
        place: f32,
        random: &mut Random,
    ) {
        let length = (period.ceil() as usize + 3).min(cord.len() - 1);
        let hardness = 0.03 + 0.97 * bright * bright;
        let mut soft = 0.0;
        for value in &mut cord[..length] {
            soft += (random.signed() - soft) * hardness;
            *value = soft;
        }
        // De la fin vers le début, pour lire l'original.
        let comb = ((period * place) as usize).max(1);
        for index in (comb..length).rev() {
            cord[index] -= 0.9 * cord[index - comb];
        }
        let mean = cord[..length].iter().sum::<f32>() / length as f32;
        let mut peak = 1.0e-6_f32;
        for value in &mut cord[..length] {
            *value -= mean;
            peak = peak.max(value.abs());
        }
        for value in &mut cord[..length] {
            *value /= peak;
        }
        cord[length..].fill(0.0);
        self.cord.write = length;
        self.cord.past = [0.0; 2];
    }

    /// Ajoute `frames` échantillons à `output`, à partir de `from`.
    pub fn render(
        &mut self,
        sound: &Sound,
        rank: usize,
        cord: &mut [f32],
        random: &mut Random,
        (from, frames): (usize, usize),
        output: &mut Stereo,
    ) {
        let mut wet = [[0.0; TICK]; 2];
        match sound.kind(rank) {
            SourceKind::Off => return,
            SourceKind::Wave(shape) => {
                if let Some(table) = sound.table(rank) {
                    self.waves(table, Some(shape), frames, &mut wet);
                }
            }
            SourceKind::Table { .. } => {
                if let Some(table) = sound.table(rank) {
                    self.waves(table, None, frames, &mut wet);
                }
            }
            SourceKind::Fm { algorithm } => self.operators(algorithm, frames, &mut wet),
            SourceKind::String => self.string(cord, frames, &mut wet),
            SourceKind::Sample { grains, looped, .. } => {
                if let Some(clip) = clip_samples(sound.clip(rank)) {
                    if grains {
                        self.grains(clip, looped, random, frames, &mut wet);
                    } else {
                        self.sample(clip, looped, frames, &mut wet);
                    }
                }
            }
            SourceKind::Noise => self.noise(random, frames, &mut wet),
        }
        for ((output, wet), level) in output.iter_mut().zip(&wet).zip(&mut self.levels) {
            for (output, wet) in output[from..from + frames].iter_mut().zip(wet) {
                *output += wet * level.next();
            }
        }
    }

    fn waves(&mut self, table: &Table, shape: Option<Shape>, frames: usize, wet: &mut Stereo) {
        // Commune à toutes les voix : la modulation interne et les glissements.
        let mut shifts = [0_u32; TICK];
        if self.depth.is_on() {
            for shift in &mut shifts[..frames] {
                // La fréquence suit un sinus, donc la phase un cosinus.
                let cosine = sine(self.modulator.wrapping_add(1 << 30));
                *shift = turns(self.lead - cosine * self.depth.next());
                self.modulator = self.modulator.wrapping_add(self.modulator_step);
            }
        }
        let wave = |frame, dose| table.wave(self.level, frame, dose);
        let (mut parts, mut doses) = ([0.0; TICK], [0.0; TICK]);
        let mut widths = [0_u32; TICK];
        match shape {
            Some(Shape::Pulse) => {
                for width in &mut widths[..frames] {
                    *width = turns(self.pulse.next());
                }
            }
            Some(_) => {}
            None => {
                for (part, dose) in parts.iter_mut().zip(&mut doses).take(frames) {
                    *part = self.position.next() - self.frame as f32;
                    *dose = self.warp.next() - self.dose as f32;
                }
            }
        }
        for voice in 0..self.count {
            let (step, [left, right]) = (self.steps[voice], self.gains[voice]);
            let turning = Turning {
                phase: self.phases[voice],
                step,
                shifts: &shifts[..frames],
                gains: [left, right],
            };
            self.phases[voice] = match shape {
                Some(Shape::Pulse) => {
                    let saw = wave(self.frame, 0);
                    // Haute dès le départ, sur la largeur voulue : deux dents de scie dont
                    // les sauts sont aux deux bords.
                    turning.add(wet, |index, phase| {
                        let half = phase.wrapping_add(1 << 31);
                        saw.read(half.wrapping_sub(widths[index])) - saw.read(half)
                    })
                }
                Some(_) => {
                    let wave = wave(self.frame, 0);
                    turning.add(wet, |_, phase| wave.read(phase))
                }
                None if table.warps == 1 => {
                    let (a, b) = (wave(self.frame, 0), wave(self.frame + 1, 0));
                    turning.add(wet, |index, phase| mix(a, b, parts[index], phase))
                }
                None => {
                    let (a, b) = (wave(self.frame, self.dose), wave(self.frame + 1, self.dose));
                    let (c, d) = (
                        wave(self.frame, self.dose + 1),
                        wave(self.frame + 1, self.dose + 1),
                    );
                    turning.add(wet, |index, phase| {
                        let first = mix(a, b, parts[index], phase);
                        first + (mix(c, d, parts[index], phase) - first) * doses[index]
                    })
                }
            };
        }
    }

    fn operators(&mut self, algorithm: u8, frames: usize, wet: &mut Stereo) {
        let (wiring, heard) = ALGORITHMS[usize::from(algorithm) % ALGORITHMS.len()];
        let mut levels = [[0.0; OPERATORS]; TICK];
        let mut feedback = [0.0; TICK];
        for (levels, feedback) in levels.iter_mut().zip(&mut feedback).take(frames) {
            *levels = std::array::from_fn(|operator| self.operator_levels[operator].next());
            *feedback = self.feedback.next();
        }
        for voice in 0..self.count {
            let phases = &mut self.operator_phases[voice];
            let steps = self.operator_steps[voice];
            let echoes = &mut self.echoes[voice];
            let [left, right] = self.gains[voice];
            for index in 0..frames {
                let mut values = [0.0; OPERATORS];
                let mut sum = 0.0;
                for operator in 0..OPERATORS {
                    let mut shift = 0.0;
                    for (other, value) in values[..operator].iter().enumerate() {
                        if wiring[operator] & (1 << other) != 0 {
                            shift += value * (OPERATOR_DEPTH / TAU);
                        }
                    }
                    if operator == 0 {
                        // Moyenne de deux échantillons : le retour reste stable.
                        shift = (echoes[0] + echoes[1]) * 0.5 * feedback[index];
                    }
                    let raw = sine(phases[operator].wrapping_add(turns(shift)));
                    phases[operator] = phases[operator].wrapping_add(steps[operator]);
                    if operator == 0 {
                        *echoes = [raw, echoes[0]];
                    }
                    values[operator] = raw * levels[index][operator];
                    if heard & (1 << operator) != 0 {
                        sum += values[operator];
                    }
                }
                wet[0][index] += sum * left;
                wet[1][index] += sum * right;
            }
        }
    }

    fn string(&mut self, memory: &mut [f32], frames: usize, wet: &mut Stereo) {
        let mask = memory.len() - 1;
        let cord = &mut self.cord;
        for index in 0..frames {
            let delay = cord.delay.next();
            let whole = delay as usize;
            let part = delay - whole as f32;
            let at = |back: usize| memory[cord.write.wrapping_sub(back) & mask];
            let (after, here) = (at(whole.max(1) - 1), at(whole));
            let (before, older) = (at(whole + 1), at(whole + 2));
            // Interpolation cubique, qui garde les aigus.
            let c1 = 0.5 * (before - after);
            let c2 = after - 2.5 * here + 2.0 * before - 0.5 * older;
            let c3 = 0.5 * (older - after) + 1.5 * (here - before);
            let value = ((c3 * part + c2) * part + c1) * part + here;
            let [last, previous] = cord.past;
            let softened = last + cord.side * (value - 2.0 * last + previous);
            cord.past = [value, last];
            memory[cord.write & mask] = (softened * cord.gain).clamp(-4.0, 4.0);
            // Ne repasse jamais par 0, qui veut dire : pas encore pincée.
            cord.write = (cord.write + 1) & (2 * mask + 1);
            if cord.write == 0 {
                cord.write = mask + 1;
            }
            wet[0][index] = value;
            wet[1][index] = value;
        }
    }

    fn sample(
        &mut self,
        (left, right): (&[f32], &[f32]),
        looped: bool,
        frames: usize,
        wet: &mut Stereo,
    ) {
        let length = left.len() as f64;
        let tape = &mut self.tape;
        for index in 0..frames {
            if tape.ended {
                return;
            }
            wet[0][index] = read(left, tape.place);
            wet[1][index] = read(right, tape.place);
            tape.place += tape.step;
            if tape.place >= length {
                if looped {
                    tape.place %= length;
                } else {
                    tape.ended = true;
                }
            }
        }
    }

    fn grains(
        &mut self,
        (left, right): (&[f32], &[f32]),
        looped: bool,
        random: &mut Random,
        frames: usize,
        wet: &mut Stereo,
    ) {
        let length = left.len() as f64;
        let tape = &mut self.tape;
        for index in 0..frames {
            tape.wait -= 1.0;
            if tape.wait <= 0.0 && !tape.ended {
                tape.wait += tape.interval;
                let place = tape.place + f64::from(random.signed()) * tape.scatter;
                if let Some(grain) = tape.grains.iter_mut().find(|grain| grain.rate == 0.0) {
                    *grain = Grain {
                        place: place.rem_euclid(length),
                        step: tape.step,
                        age: 0.0,
                        rate: tape.rate,
                    };
                }
            }
            tape.place += tape.travel;
            if !(0.0..length).contains(&tape.place) {
                tape.ended |= !looped;
                tape.place = tape.place.rem_euclid(length);
            }
            for grain in tape.grains.iter_mut().filter(|grain| grain.rate > 0.0) {
                let arch = 4.0 * grain.age * (1.0 - grain.age);
                let gain = arch * arch * tape.gain;
                wet[0][index] += read(left, grain.place) * gain;
                wet[1][index] += read(right, grain.place) * gain;
                grain.place += grain.step;
                grain.age += grain.rate;
                if grain.age >= 1.0 || grain.place >= length {
                    grain.rate = 0.0;
                }
            }
        }
    }

    fn noise(&mut self, random: &mut Random, frames: usize, wet: &mut Stereo) {
        let [left, right] = wet;
        for (left, right) in left.iter_mut().zip(right).take(frames) {
            let common = random.signed();
            let apart = random.signed();
            let sides = [common, common + (apart - common) * self.spread];
            for ((white, dark), output) in sides.into_iter().zip(&mut self.dark).zip([left, right])
            {
                *dark += (white - *dark) * 0.06;
                *output = if self.color < 0.0 {
                    // Le grave seul est bien plus faible : on le relève d'autant.
                    white + (*dark * 4.0 - white) * -self.color
                } else {
                    white - *dark * self.color
                };
            }
        }
    }
}

/// Une voix superposée en train de tourner.
struct Turning<'a> {
    phase: u32,
    step: u32,
    shifts: &'a [u32],
    gains: [f32; 2],
}

impl Turning<'_> {
    /// Ajoute l'onde à `wet` et renvoie la phase atteinte.
    #[inline(always)]
    fn add(self, wet: &mut Stereo, read: impl Fn(usize, u32) -> f32) -> u32 {
        let mut phase = self.phase;
        let [left, right] = wet;
        let output = left.iter_mut().zip(right.iter_mut());
        for (index, ((left, right), shift)) in output.zip(self.shifts).enumerate() {
            let value = read(index, phase.wrapping_add(*shift));
            *left += value * self.gains[0];
            *right += value * self.gains[1];
            phase = phase.wrapping_add(self.step);
        }
        phase
    }
}

#[inline(always)]
fn mix(a: Wave, b: Wave, part: f32, phase: u32) -> f32 {
    let first = a.read(phase);
    first + (b.read(phase) - first) * part
}

/// Lecture entre deux échantillons, silence au-delà des bords.
#[inline]
fn read(samples: &[f32], place: f64) -> f32 {
    let index = place as usize;
    let part = (place - index as f64) as f32;
    let at = |index: usize| samples.get(index).copied().unwrap_or(0.0);
    let here = at(index);
    let before = index.checked_sub(1).map_or(0.0, at);
    let (next, after) = (at(index + 1), at(index + 2));
    let c1 = 0.5 * (next - before);
    let c2 = before - 2.5 * here + 2.0 * next - 0.5 * after;
    let c3 = 0.5 * (after - before) + 1.5 * (here - next);
    ((c3 * part + c2) * part + c1) * part + here
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_swept_from_end_to_end() {
        for ticks in [3, 40, 700, 1_501, 20_000] {
            let mut ramp = Ramp::default();
            let mut sweep = |target: f32, fresh| {
                let first = between(&mut ramp, target, 8, fresh);
                (0..TICK).for_each(|_| {
                    ramp.next();
                });
                assert!((first as f32 - 1.0e-3..first as f32 + 1.001).contains(&ramp.value));
                ramp.value
            };
            sweep(0.0, true);
            for (from, to) in [(0.0, 7.0), (7.0, 0.0)] {
                let mut value = from;
                for tick in 0..ticks + 10 {
                    let part = (tick as f32 / ticks as f32).min(1.0);
                    value = sweep(from + (to - from) * part, false);
                }
                assert!((value - to).abs() < 1.0e-3, "{ticks} : {value}");
            }
        }
    }

    #[test]
    fn the_quick_sine_is_a_sine() {
        for index in 0..1_000 {
            let x = index as f64 / 1_000.0;
            let quick = f64::from(sine((x * f64::from(TURN)) as u32));
            let error = quick - (x * std::f64::consts::TAU).sin();
            assert!(error.abs() < 2.0e-5, "{x} : {error}");
        }
    }

    #[test]
    fn a_glide_between_waves_never_jumps() {
        let mut ramp = Ramp::default();
        between(&mut ramp, 0.0, 8, true);
        let mut last = 0.0;
        // Un aller et un retour d'un bout à l'autre de la table.
        for target in [7.0_f32; 20].into_iter().chain([0.0; 20]) {
            let first = between(&mut ramp, target, 8, false);
            for _ in 0..TICK {
                let value = ramp.next();
                assert!((value - last).abs() < 0.07);
                assert!((-0.001..=1.001).contains(&(value - first as f32)));
                last = value;
            }
        }
        assert!(last.abs() < 1.0e-3);
    }
}

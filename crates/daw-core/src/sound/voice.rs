//! Une note en train de sonner. Temps réel : ni allocation, ni verrou.

use std::f32::consts::{PI, SQRT_2};

use super::Sound;
use super::settings::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoShape, MAX_LINKS, Motion, Param, SOURCES, SourceKind,
};
use super::source::{Live, Ramp, Random, Source, Stereo, TICK, sine};

/// Niveau d'une note à pleine force.
const LEVEL: f32 = 0.25;
/// Extinction d'une voix reprise par une autre note.
const CUT_SECONDS: f32 = 0.004;
/// Courbure des enveloppes à fond de course, en constantes de temps.
const CURVE: f32 = 8.0;

/// Ce qui est commun à toutes les voix pendant un bloc.
pub(super) struct Scene<'a> {
    pub sound: &'a Sound,
    /// Course et valeur de chaque réglage.
    pub courses: &'a [f32; Param::COUNT],
    pub base: &'a [f32; Param::COUNT],
    pub rate: f32,
    pub tempo: f32,
    /// Facteur de fréquence de la molette de hauteur, par échantillon.
    pub bend: &'a [f32],
    /// Molettes et pression, par échantillon.
    pub hands: &'a [[f32; 3]],
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Idle,
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy, Default)]
struct Envelope {
    stage: Stage,
    level: f32,
    /// Niveau au début de l'étape, et avancement de 0 à 1.
    from: f32,
    progress: f32,
}

/// Part du chemin parcourue à cet avancement. `curve` : constantes de temps, 0 pour une
/// droite.
fn travelled(progress: f32, curve: f32) -> f32 {
    if curve.abs() < 0.01 {
        progress
    } else {
        (1.0 - (-curve * progress).exp()) / (1.0 - (-curve).exp())
    }
}

impl Envelope {
    /// Éteinte, ou retombée à rien sous une touche encore tenue.
    fn is_over(&self) -> bool {
        self.stage == Stage::Idle || (self.stage == Stage::Sustain && self.level < 1.0e-5)
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.from = self.level;
        self.progress = 0.0;
    }

    /// Avance d'un pas de `elapsed` millisecondes.
    fn advance(
        &mut self,
        get: impl Fn(EnvelopeParam) -> f32,
        released: bool,
        whole: bool,
        elapsed: f32,
    ) -> f32 {
        let waits = matches!(
            self.stage,
            Stage::Delay | Stage::Attack | Stage::Hold | Stage::Decay
        );
        if released && !matches!(self.stage, Stage::Release | Stage::Idle) && !(whole && waits) {
            self.enter(Stage::Release);
        }
        let mut left = elapsed;
        // Au plus une fois chaque étape : une étape sans durée ne prend aucun temps.
        for _ in 0..5 {
            let (length, next) = match self.stage {
                Stage::Idle => return 0.0,
                Stage::Sustain => {
                    self.level = get(EnvelopeParam::Sustain);
                    return self.level;
                }
                Stage::Delay => (get(EnvelopeParam::Delay), Stage::Attack),
                Stage::Attack => (get(EnvelopeParam::Attack), Stage::Hold),
                Stage::Hold => (get(EnvelopeParam::Hold), Stage::Decay),
                Stage::Decay => (get(EnvelopeParam::Decay), Stage::Sustain),
                Stage::Release => (get(EnvelopeParam::Release), Stage::Idle),
            };
            let rest = (1.0 - self.progress) * length;
            let ends = rest <= left;
            self.progress = if ends {
                left -= rest;
                1.0
            } else {
                self.progress + left / length
            };
            let curve = |param| get(param) * CURVE;
            self.level = match self.stage {
                Stage::Attack => {
                    let part = travelled(self.progress, curve(EnvelopeParam::AttackCurve));
                    self.from + (1.0 - self.from) * part
                }
                Stage::Hold => 1.0,
                Stage::Decay => {
                    let part = travelled(self.progress, curve(EnvelopeParam::Curve));
                    1.0 + (get(EnvelopeParam::Sustain) - 1.0) * part
                }
                Stage::Release => {
                    self.from * (1.0 - travelled(self.progress, curve(EnvelopeParam::Curve)))
                }
                _ => self.level,
            };
            if !ends {
                break;
            }
            self.enter(next);
        }
        self.level
    }
}

#[derive(Clone, Copy, Default)]
struct Lfo {
    /// Tours parcourus.
    turns: f64,
    seed: u64,
}

impl Lfo {
    fn value(&self, shape: LfoShape, phase: f32) -> f32 {
        let turns = self.turns + f64::from(phase);
        let cycle = turns.floor();
        let phase = (turns - cycle) as f32;
        let drawn = |ahead: i64| Random::new(self.seed ^ (cycle as i64 + ahead) as u64).signed();
        match shape {
            LfoShape::Sine => sine((f64::from(phase) * 4_294_967_296.0) as u32),
            LfoShape::Triangle => 1.0 - 4.0 * ((phase + 0.25).fract() - 0.5).abs(),
            LfoShape::RampUp => 2.0 * phase - 1.0,
            LfoShape::RampDown => 1.0 - 2.0 * phase,
            LfoShape::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            LfoShape::Steps => drawn(0),
            LfoShape::Drift => {
                let smooth = phase * phase * (3.0 - 2.0 * phase);
                drawn(0) + (drawn(1) - drawn(0)) * smooth
            }
        }
    }
}

/// Filtre à variables d'état, stéréo, un ou deux étages.
#[derive(Clone, Copy, Default)]
struct Filter {
    a: [f32; 3],
    /// Amortissement de chaque étage.
    damping: [f32; 2],
    b: [f32; 3],
    drive: f32,
    states: [[[f32; 2]; 2]; 2],
}

impl Filter {
    fn tune(&mut self, kind: FilterKind, cutoff: f32, resonance: f32, drive: f32, rate: f32) {
        let g = (PI * (cutoff / rate).min(0.45)).tan();
        let design = |k: f32| {
            let a1 = 1.0 / (1.0 + g * (g + k));
            [a1, g * a1, g * g * a1]
        };
        // À quatre pôles, la résonance ne tient que dans le second étage.
        let steep = matches!(kind, FilterKind::Low24 | FilterKind::High24);
        self.damping = if steep {
            [1.847_759, 0.765_367 / (resonance * SQRT_2)]
        } else {
            [1.0 / resonance, 1.0]
        };
        self.a = design(self.damping[0]);
        self.b = design(self.damping[1]);
        self.drive = drive;
    }

    fn run(&mut self, kind: FilterKind, input: &Stereo, frames: usize, output: &mut Stereo) {
        if kind == FilterKind::Off {
            *output = *input;
            return;
        }
        let steep = matches!(kind, FilterKind::Low24 | FilterKind::High24);
        let push = 1.0 + 15.0 * self.drive * self.drive;
        let back = 1.0 / push.sqrt();
        for side in 0..2 {
            for (input, output) in input[side][..frames].iter().zip(&mut output[side]) {
                let mut value = *input;
                if self.drive > 0.0 {
                    value = saturate(value * push) * back;
                }
                let k = self.damping[0];
                value = stage(kind, self.a, k, value, &mut self.states[0][side]);
                if steep {
                    let k = self.damping[1];
                    value = stage(kind, self.b, k, value, &mut self.states[1][side]);
                }
                *output = value;
            }
        }
    }
}

/// Approche de la tangente hyperbolique, bornée à 1.
#[inline]
fn saturate(value: f32) -> f32 {
    let x = value.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

#[inline(always)]
fn stage(
    kind: FilterKind,
    [a1, a2, a3]: [f32; 3],
    k: f32,
    input: f32,
    state: &mut [f32; 2],
) -> f32 {
    let [first, second] = *state;
    let v3 = input - second;
    let band = a1 * first + a2 * v3;
    let low = second + a2 * first + a3 * v3;
    *state = [2.0 * band - first, 2.0 * low - second];
    match kind {
        FilterKind::Off => input,
        FilterKind::Low12 | FilterKind::Low24 => low,
        FilterKind::High12 | FilterKind::High24 => input - k * band - low,
        FilterKind::Band => k * band,
        FilterKind::Notch => input - k * band,
    }
}

/// Départ d'une note.
#[derive(Clone, Copy)]
pub(super) struct Start {
    pub pitch: u8,
    pub velocity: f32,
    /// Échantillons avant le relâchement.
    pub held: u64,
    /// Jouée à la main, hors de la timeline.
    pub live: bool,
    pub seed: u64,
    /// Instant du morceau, en noires et en secondes.
    pub moment: (f64, f64),
    pub order: u64,
    /// Hauteur d'où glisser.
    pub from: Option<f32>,
}

#[derive(Clone, Copy)]
pub(super) struct Voice {
    pub live: bool,
    pub pitch: u8,
    pub held: u64,
    pub order: u64,
    /// Hauteur entendue, qui glisse vers `pitch`.
    pub key: f32,
    glide: f32,
    velocity: f32,
    hazard: f32,
    sounding: bool,
    /// Aucun pas n'a encore été calculé.
    fresh: bool,
    released: bool,
    /// Éteinte de force : ce qui reste du fondu.
    cut: Option<f32>,
    /// Échantillons écoulés, et restant avant le prochain pas.
    age: u64,
    left: usize,
    gains: [Ramp; 2],
    mix: Ramp,
    envelopes: [Envelope; ENVELOPES],
    lfos: [Lfo; LFOS],
    moved: [f32; MAX_LINKS],
    sources: [Source; SOURCES],
    sub: u32,
    sub_step: u32,
    extras: [Ramp; 2],
    filters: [Filter; FILTERS],
    bits: f32,
    random: Random,
}

impl Voice {
    pub fn new() -> Self {
        Self {
            live: false,
            pitch: 0,
            held: 0,
            order: 0,
            key: 0.0,
            glide: 0.0,
            velocity: 0.0,
            hazard: 0.0,
            sounding: false,
            fresh: true,
            released: false,
            cut: None,
            age: 0,
            left: 0,
            gains: [Ramp::default(); 2],
            mix: Ramp::default(),
            envelopes: Default::default(),
            lfos: Default::default(),
            moved: [0.0; MAX_LINKS],
            sources: Default::default(),
            sub: 0,
            sub_step: 0,
            extras: Default::default(),
            filters: Default::default(),
            bits: 16.0,
            random: Random::new(0),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.sounding
    }

    pub fn is_cut(&self) -> bool {
        self.cut.is_some()
    }

    pub fn is_released(&self) -> bool {
        self.released
    }

    pub fn level(&self) -> f32 {
        self.envelopes[0].level
    }

    pub fn silence(&mut self) {
        self.sounding = false;
    }

    /// Relâche la touche. Une frappe brève dure au moins un pas.
    pub fn release(&mut self) {
        self.held = self.held.min(1);
    }

    pub fn cut(&mut self) {
        if self.sounding && self.cut.is_none() {
            self.cut = Some(1.0);
        }
    }

    pub fn start(&mut self, scene: &Scene, start: Start) {
        let mut random = Random::new(start.seed);
        *self = Self {
            live: start.live,
            held: start.held.max(1),
            order: start.order,
            hazard: random.signed(),
            sounding: true,
            random,
            ..Self::new()
        };
        self.key = start.from.unwrap_or(f32::from(start.pitch));
        self.aim(scene, start.pitch, start.velocity);
        let settings = &scene.sound.settings;
        for (rank, lfo) in self.lfos.iter_mut().enumerate() {
            let settings = settings.lfos[rank];
            // Toutes les notes d'une oscillation libre partagent le même hasard.
            lfo.seed = if settings.free {
                rank as u64
            } else {
                u64::from(self.random.positive().to_bits())
            };
            if settings.free {
                let (beats, seconds) = start.moment;
                lfo.turns = match settings.beats {
                    Some(length) => beats / f64::from(length),
                    None => {
                        let rate = scene.base[Param::Lfo(rank as u8, LfoParam::Rate).index()];
                        seconds * f64::from(rate)
                    }
                };
            }
        }
        for envelope in &mut self.envelopes {
            envelope.enter(Stage::Delay);
        }
        for source in &mut self.sources {
            source.start();
        }
    }

    /// Relance les enveloppes sans couper le son : jeu à une voix.
    pub fn restart(&mut self) {
        self.released = false;
        self.age = 0;
        for envelope in &mut self.envelopes {
            envelope.enter(Stage::Delay);
        }
        for source in &mut self.sources {
            source.strike();
        }
    }

    /// Change de note, en glissant.
    pub fn aim(&mut self, scene: &Scene, pitch: u8, velocity: f32) {
        self.pitch = pitch;
        self.velocity = velocity.clamp(0.0, 1.0);
        let glide = scene.base[Param::Global(GlobalParam::Glide).index()];
        let steps = (glide / 1_000.0 * scene.rate / TICK as f32).max(1.0);
        self.glide = (f32::from(pitch) - self.key).abs() / steps;
    }

    /// Réglages déplacés par ces mouvements.
    fn move_params(&mut self, scene: &Scene, motions: &[f32; Motion::COUNT]) {
        let sound = scene.sound;
        let mut courses = [0.0; MAX_LINKS];
        for (course, index) in courses.iter_mut().zip(&sound.targets) {
            *course = scene.courses[*index];
        }
        for wire in &sound.wires {
            let dose = wire.via.map_or(1.0, |via| motions[via]);
            courses[wire.slot] += wire.amount * motions[wire.from] * dose;
        }
        for ((moved, course), index) in self.moved.iter_mut().zip(courses).zip(&sound.targets) {
            *moved = sound.specs[*index].value(course);
        }
    }

    /// Calcule le prochain pas. Renvoie faux si la note est finie.
    fn tick(&mut self, scene: &Scene, index: usize, cords: &mut [f32]) -> bool {
        let sound = scene.sound;
        if self.envelopes[0].is_over() {
            return false;
        }
        let fresh = std::mem::take(&mut self.fresh);
        if self.held == 0 {
            self.released = true;
        } else {
            self.held = self.held.saturating_sub(TICK as u64);
        }
        let gone = self.age as f32 / scene.rate * 1_000.0;
        let elapsed = TICK as f32 / scene.rate * 1_000.0;
        self.age += TICK as u64;

        let mut motions = [0.0; Motion::COUNT];
        let [wheel, bend, touch] = scene.hands[index];
        for (motion, value) in [
            (Motion::Velocity, self.velocity),
            (Motion::Key, (self.key - 60.0) / 64.0),
            (Motion::Random, self.hazard),
            (Motion::Wheel, wheel),
            (Motion::Bend, bend),
            (Motion::Touch, touch),
        ] {
            motions[motion.index()] = value;
        }
        if fresh {
            // Les enveloppes liées à la frappe ou à la touche en tiennent compte dès le
            // premier pas.
            self.move_params(scene, &motions);
        }
        let live = Live {
            base: scene.base,
            sound,
            moved: &self.moved,
        };
        for (rank, envelope) in self.envelopes.iter_mut().enumerate() {
            // La première règle le volume ; les autres ne comptent que reliées.
            let motion = Motion::Envelope(rank as u8);
            if rank == 0 || sound.uses(motion) {
                let get = |param| live.get(Param::Envelope(rank as u8, param));
                let whole = sound.settings.one_shot[rank];
                motions[motion.index()] = if whole && rank > 0 {
                    envelope.advance(get, false, true, elapsed)
                } else {
                    envelope.advance(get, self.released, whole, elapsed)
                };
            }
        }
        for (rank, lfo) in self.lfos.iter_mut().enumerate() {
            let motion = Motion::Lfo(rank as u8);
            if !sound.uses(motion) {
                continue;
            }
            let get = |param| live.get(Param::Lfo(rank as u8, param));
            let settings = &sound.settings.lfos[rank];
            let (delay, fade) = (get(LfoParam::Delay), get(LfoParam::Fade));
            let dose = if fade > 0.0 {
                ((gone - delay) / fade).clamp(0.0, 1.0)
            } else if gone >= delay {
                1.0
            } else {
                0.0
            };
            let value = lfo.value(settings.shape, get(LfoParam::Phase));
            motions[motion.index()] = value * dose * get(LfoParam::Depth);
            let hz = match settings.beats {
                Some(beats) => scene.tempo / 60.0 / beats,
                None => get(LfoParam::Rate),
            };
            lfo.turns += f64::from(hz / scene.rate) * TICK as f64;
        }
        self.move_params(scene, &motions);

        let live = Live {
            base: scene.base,
            sound,
            moved: &self.moved,
        };
        let target = f32::from(self.pitch);
        let gap = target - self.key;
        self.key = if gap.abs() <= self.glide {
            target
        } else {
            self.key + self.glide.copysign(gap)
        };
        let bend = match scene.bend[index] {
            1.0 => 0.0,
            factor => factor.log2() * 12.0,
        };
        let pitch = self.key + live.global(GlobalParam::Pitch) + bend;
        let length = cords.len() / SOURCES;
        for (rank, (source, cord)) in self
            .sources
            .iter_mut()
            .zip(cords.chunks_exact_mut(length))
            .enumerate()
        {
            source.tick(&live, rank, pitch, scene.rate, cord, &mut self.random);
        }
        let sub = 440.0 * ((pitch - 81.0) / 12.0).exp2() / scene.rate;
        self.sub_step = (sub.min(0.5) * 4_294_967_296.0) as i64 as u32;
        let extras = [GlobalParam::Sub, GlobalParam::Breath].map(|param| live.global(param));
        for (extra, level) in self.extras.iter_mut().zip(extras) {
            extra.set(level, fresh);
        }
        for (rank, filter) in self.filters.iter_mut().enumerate() {
            let kind = sound.settings.filters[rank];
            if kind != FilterKind::Off {
                let get = |param| live.get(Param::Filter(rank as u8, param));
                filter.tune(
                    kind,
                    get(FilterParam::Cutoff),
                    get(FilterParam::Resonance),
                    get(FilterParam::Drive),
                    scene.rate,
                );
            }
        }
        self.mix.set(live.global(GlobalParam::Balance), fresh);
        self.bits = live.global(GlobalParam::Bits);
        let (left, right) = crate::dsp::pan_gains(live.global(GlobalParam::Pan));
        let strength = 1.0 - live.global(GlobalParam::Velocity) * (1.0 - self.velocity);
        let gain = LEVEL * live.global(GlobalParam::Level) * strength * self.envelopes[0].level;
        self.gains[0].aim(gain * left);
        self.gains[1].aim(gain * right);
        true
    }

    /// Ajoute la voix à `output`, à partir de l'échantillon `from` du bloc.
    pub fn render(
        &mut self,
        scene: &Scene,
        from: usize,
        cords: &mut [f32],
        output: [&mut [f32]; 2],
    ) {
        let [left, right] = output;
        let settings = &scene.sound.settings;
        let mut done = 0;
        while done < left.len() && self.sounding {
            if self.left == 0 {
                if !self.tick(scene, from + done, cords) {
                    self.sounding = false;
                    return;
                }
                self.left = TICK;
            }
            let frames = self.left.min(left.len() - done);
            self.left -= frames;
            let mut raw = [[0.0; TICK]; 2];
            let length = cords.len() / SOURCES;
            let sources = self.sources.iter_mut().zip(cords.chunks_exact_mut(length));
            for (rank, (source, cord)) in sources.enumerate() {
                if settings.sources[rank] != SourceKind::Off {
                    let part = (0, frames);
                    source.render(scene.sound, rank, cord, &mut self.random, part, &mut raw);
                }
            }
            let [sub, breath] = &mut self.extras;
            let (sub_on, breath_on) = (sub.is_on(), breath.is_on());
            if sub_on || breath_on {
                let [left, right] = &mut raw;
                for (left, right) in left.iter_mut().zip(right).take(frames) {
                    let mut value = sine(self.sub) * sub.next();
                    self.sub = self.sub.wrapping_add(self.sub_step);
                    if breath_on {
                        value += self.random.signed() * breath.next();
                    }
                    *left += value;
                    *right += value;
                }
            }
            let mut wet = [[0.0; TICK]; 2];
            let [first, second] = &mut self.filters;
            let [first_kind, second_kind] = settings.filters;
            if settings.parallel {
                let mut other = [[0.0; TICK]; 2];
                first.run(first_kind, &raw, frames, &mut wet);
                second.run(second_kind, &raw, frames, &mut other);
                for index in 0..frames {
                    let balance = self.mix.next();
                    for side in 0..2 {
                        wet[side][index] += (other[side][index] - wet[side][index]) * balance;
                    }
                }
            } else {
                let mut middle = [[0.0; TICK]; 2];
                first.run(first_kind, &raw, frames, &mut middle);
                second.run(second_kind, &middle, frames, &mut wet);
            }
            let steps = (self.bits - 1.0).exp2();
            let crushed = self.bits < 15.99;
            let fall = 1.0 / (CUT_SECONDS * scene.rate);
            for index in 0..frames {
                let mut values = [
                    wet[0][index] * self.gains[0].next(),
                    wet[1][index] * self.gains[1].next(),
                ];
                if let Some(cut) = &mut self.cut {
                    *cut = (*cut - fall).max(0.0);
                    values = values.map(|value| value * *cut);
                }
                if crushed {
                    values = values.map(|value| (value * steps).round() / steps);
                }
                left[done + index] += values[0];
                right[done + index] += values[1];
            }
            if self.cut == Some(0.0) {
                self.sounding = false;
            }
            done += frames;
        }
    }
}

/// Glisse d'un bloc à l'autre vers les réglages du son. Renvoie faux une fois arrivé.
pub(super) fn follow(
    sound: &Sound,
    driven: &[f32; Param::COUNT],
    [courses, values]: [&mut [f32; Param::COUNT]; 2],
    part: f32,
) -> bool {
    let mut moving = false;
    for index in 0..Param::COUNT {
        let free = driven[index].is_nan();
        let target = if free {
            sound.courses[index]
        } else {
            driven[index]
        };
        let gap = target - courses[index];
        if gap == 0.0 {
            continue;
        }
        if gap.abs() < 1.0e-5 || part >= 1.0 {
            courses[index] = target;
            // La valeur même du réglage, sans l'arrondi de la course.
            values[index] = if free {
                sound.settings.values.at_index(index)
            } else {
                sound.specs[index].value(target)
            };
        } else {
            courses[index] += gap * part;
            values[index] = sound.specs[index].value(courses[index]);
            moving = true;
        }
    }
    moving
}

#[cfg(test)]
mod tests {
    use super::super::settings::{Scale, specs};
    use super::*;

    fn run(envelope: &mut Envelope, released: bool, whole: bool, milliseconds: f32) -> f32 {
        let get = |param| match param {
            EnvelopeParam::Attack => 10.0,
            EnvelopeParam::Hold => 5.0,
            EnvelopeParam::Decay => 20.0,
            EnvelopeParam::Sustain => 0.5,
            EnvelopeParam::Release => 40.0,
            EnvelopeParam::Curve => 0.5,
            _ => 0.0,
        };
        let mut level = envelope.level;
        for _ in 0..(milliseconds / 0.25) as usize {
            level = envelope.advance(get, released, whole, 0.25);
        }
        level
    }

    #[test]
    fn an_envelope_goes_through_its_stages() {
        let mut envelope = Envelope::default();
        envelope.enter(Stage::Delay);
        assert!((run(&mut envelope, false, false, 5.0) - 0.5).abs() < 0.01);
        assert_eq!(run(&mut envelope, false, false, 7.0), 1.0);
        assert!((run(&mut envelope, false, false, 30.0) - 0.5).abs() < 1.0e-6);
        let falling = run(&mut envelope, true, false, 10.0);
        assert!(falling > 0.1 && falling < 0.3, "{falling}");
        assert_eq!(run(&mut envelope, true, false, 35.0), 0.0);
        assert!(envelope.stage == Stage::Idle);
    }

    #[test]
    fn a_whole_envelope_finishes_before_leaving() {
        let mut envelope = Envelope::default();
        envelope.enter(Stage::Delay);
        assert_eq!(run(&mut envelope, true, true, 12.0), 1.0);
        assert!(run(&mut envelope, true, true, 24.0) > 0.4);
        assert_eq!(run(&mut envelope, true, true, 45.0), 0.0);
    }

    #[test]
    fn the_filters_keep_and_remove_what_they_should() {
        let gain = |kind, hertz: f32| {
            let mut filter = Filter::default();
            filter.tune(kind, 1_000.0, 0.707, 0.0, 48_000.0);
            let mut peak = 0.0_f32;
            let mut phase = 0.0_f32;
            for block in 0..400 {
                let mut input = [[0.0; TICK]; 2];
                for value in &mut input[0] {
                    *value = (phase * std::f32::consts::TAU).sin();
                    phase = (phase + hertz / 48_000.0).fract();
                }
                let mut output = [[0.0; TICK]; 2];
                filter.run(kind, &input, TICK, &mut output);
                if block > 200 {
                    peak = output[0].iter().fold(peak, |a, b| a.max(b.abs()));
                }
            }
            20.0 * peak.log10()
        };
        let near = |kind, hertz, expected: f32| {
            let gain = gain(kind, hertz);
            assert!((gain - expected).abs() < 1.0, "{kind:?} {hertz} : {gain}");
        };
        near(FilterKind::Low12, 100.0, 0.0);
        near(FilterKind::Low12, 1_000.0, -3.0);
        near(FilterKind::Low12, 8_000.0, -38.0);
        near(FilterKind::Low24, 1_000.0, -3.0);
        assert!(gain(FilterKind::Low24, 8_000.0) < -70.0);
        near(FilterKind::High12, 125.0, -36.0);
        near(FilterKind::High24, 8_000.0, 0.0);
        near(FilterKind::Band, 1_000.0, 0.0);
        assert!(gain(FilterKind::Band, 100.0) < -15.0);
        assert!(gain(FilterKind::Notch, 1_000.0) < -40.0);
    }

    #[test]
    fn slow_oscillations_stay_in_range_and_random_repeats() {
        for shape in [
            LfoShape::Sine,
            LfoShape::Triangle,
            LfoShape::RampUp,
            LfoShape::RampDown,
            LfoShape::Square,
            LfoShape::Steps,
            LfoShape::Drift,
        ] {
            let at = |turns| Lfo { turns, seed: 7 }.value(shape, 0.0);
            let values: Vec<_> = (0..1_000).map(|i| at(f64::from(i) / 100.0)).collect();
            assert!(
                values.iter().all(|value| value.abs() <= 1.0001),
                "{shape:?}"
            );
            let spread = values
                .iter()
                .fold(0.0_f32, |a, b| a.max((b - values[0]).abs()));
            assert!(spread > 0.5, "{shape:?}");
            assert_eq!(at(3.7), at(3.7));
        }
    }

    #[test]
    fn scales_cover_their_range() {
        assert!(specs().iter().any(|spec| spec.scale == Scale::Linear));
        assert!(specs().iter().all(|spec| spec.value(f32::NAN) == spec.min));
    }
}

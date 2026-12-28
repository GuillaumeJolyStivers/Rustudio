//! Écho et réverbération calés sur le tempo. La mémoire, de plusieurs mégaoctets, est
//! allouée une fois pour toutes hors du thread audio ([`Space::new`]).

use crate::dsp::Smoother;
use crate::effects::{EchoSettings, EffectSettings, ReverbSettings, TONE_RANGE};
use crate::tempo::MIN_TEMPO;

/// Lissage du dosage et des autres réglages.
const GLIDE_SECONDS: f32 = 0.02;
/// Passage d'une durée de retard à une autre, sans changer la hauteur du son.
const TAP_FADE_SECONDS: f32 = 0.03;
/// Pas du lissage des réglages de la réverbération. Fixe : le son ne dépend pas de
/// la taille des blocs.
const STEP_FRAMES: usize = 32;
/// -100 dB : plus rien à entendre.
const QUIET: f32 = 1.0e-5;
const LINES: usize = 8;
/// Longueur des boucles de la réverbération, sans rapport simple entre elles.
const LINE_SECONDS: [f32; LINES] = [
    0.0317, 0.0371, 0.0413, 0.0439, 0.0533, 0.0599, 0.0671, 0.0733,
];
/// Diffuseurs d'entrée, à gauche puis à droite.
const DIFFUSER_SECONDS: [[f32; 4]; 2] = [
    [0.004_77, 0.003_59, 0.012_73, 0.009_31],
    [0.005_03, 0.003_41, 0.012_11, 0.009_77],
];
const DIFFUSION: f32 = 0.6;

/// Mémoire circulaire. Ce qui précède le dernier effacement se lit comme du silence,
/// ce qui rend l'effacement immédiat.
pub(crate) struct Line {
    buffer: Box<[f32]>,
    position: usize,
    filled: usize,
}

impl Line {
    pub fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(1)].into_boxed_slice(),
            position: 0,
            filled: 0,
        }
    }

    pub fn clear(&mut self) {
        self.filled = 0;
    }

    /// Valeur écrite il y a `delay` échantillons ; 1 : la dernière.
    fn read(&self, delay: usize) -> f32 {
        if delay == 0 || delay > self.filled {
            return 0.0;
        }
        let length = self.buffer.len();
        let index = self.position + length - delay;
        self.buffer[if index >= length {
            index - length
        } else {
            index
        }]
    }

    /// Valeur entre deux échantillons, sans perdre d'aigus. `delay` : au moins 2.
    pub fn read_between(&self, delay: f32) -> f32 {
        let whole = delay as usize;
        let part = delay - whole as f32;
        let [a, b, c, d] =
            [whole.saturating_sub(1), whole, whole + 1, whole + 2].map(|delay| self.read(delay));
        // Courbe d'Hermite passant par `b` et `c`.
        let slope = (c - a) * 0.5;
        let bend = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let twist = (d - a) * 0.5 + 1.5 * (b - c);
        ((twist * part + bend) * part + slope) * part + b
    }

    pub fn write(&mut self, sample: f32) {
        self.buffer[self.position] = sample;
        self.position += 1;
        if self.position == self.buffer.len() {
            self.position = 0;
        }
        self.filled = (self.filled + 1).min(self.buffer.len());
    }
}

/// Durée d'un retard, qui change par un fondu entre deux lectures.
struct Tap {
    /// Inconnue tant que rien n'a joué.
    current: Option<usize>,
    next: usize,
    fade: usize,
    fade_frames: usize,
}

impl Tap {
    fn new(rate: f32) -> Self {
        Self {
            current: None,
            next: 0,
            fade: 0,
            fade_frames: (TAP_FADE_SECONDS * rate).max(1.0) as usize,
        }
    }

    fn reset(&mut self) {
        self.current = None;
        self.fade = 0;
    }

    /// Un fondu en cours se termine avant le suivant.
    fn steer(&mut self, wanted: usize) {
        match self.current {
            None => self.current = Some(wanted),
            Some(current) if self.fade == 0 && current != wanted => {
                self.next = wanted;
                self.fade = self.fade_frames;
            }
            Some(_) => {}
        }
    }

    /// Lit les deux lignes, puis avance d'un échantillon.
    fn read(&mut self, lines: &[Line; 2]) -> [f32; 2] {
        let current = self.current.unwrap_or(0);
        if self.fade == 0 {
            return [lines[0].read(current), lines[1].read(current)];
        }
        let old = self.fade as f32 / self.fade_frames as f32;
        let mixed = [0, 1].map(|channel| {
            lines[channel].read(current) * old + lines[channel].read(self.next) * (1.0 - old)
        });
        self.fade -= 1;
        if self.fade == 0 {
            self.current = Some(self.next);
        }
        mixed
    }

    fn longest(&self) -> usize {
        self.current
            .unwrap_or(0)
            .max(if self.fade > 0 { self.next } else { 0 })
    }
}

/// Coefficient d'un filtre passe-bas du premier ordre ; 1 : sans effet.
fn low_pass(hz: f32, rate: f32) -> f32 {
    if hz >= *TONE_RANGE.end() {
        1.0
    } else {
        1.0 - (-std::f32::consts::TAU * hz / rate).exp()
    }
}

fn frames(beats: f32, tempo: f32, rate: f32) -> usize {
    (f64::from(beats) * 60.0 / f64::from(tempo.max(MIN_TEMPO)) * f64::from(rate)).round() as usize
}

struct Echo {
    rate: f32,
    lines: [Line; 2],
    tap: Tap,
    filters: [f32; 2],
    beats: f32,
    enabled: bool,
    mix: Smoother,
    feedback: Smoother,
    tone: Smoother,
    /// 1 : les répétitions passent d'un côté à l'autre.
    crossing: Smoother,
}

impl Echo {
    fn new(rate: f32) -> Self {
        let settings = EchoSettings::default();
        let longest = frames(EchoSettings::LONGEST_BEATS, MIN_TEMPO, rate) + 1;
        let smoother = |value| Smoother::new(value, GLIDE_SECONDS, rate);
        Self {
            rate,
            lines: [Line::new(longest), Line::new(longest)],
            tap: Tap::new(rate),
            filters: [0.0; 2],
            beats: settings.time.beats(),
            enabled: false,
            mix: smoother(0.0),
            feedback: smoother(settings.feedback),
            tone: smoother(low_pass(settings.tone_hz, rate)),
            crossing: smoother(0.0),
        }
    }

    fn configure(&mut self, settings: &EchoSettings) {
        self.enabled = settings.enabled;
        self.beats = settings.time.beats();
        self.mix
            .set_target(if settings.enabled { settings.mix } else { 0.0 });
        self.feedback.set_target(settings.feedback);
        self.tone.set_target(low_pass(settings.tone_hz, self.rate));
        self.crossing
            .set_target(if settings.ping_pong { 1.0 } else { 0.0 });
    }

    fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(Line::clear);
        self.tap.reset();
        self.filters = [0.0; 2];
        for smoother in [
            &mut self.mix,
            &mut self.feedback,
            &mut self.tone,
            &mut self.crossing,
        ] {
            smoother.snap();
        }
    }

    /// Renvoie la crête des répétitions.
    fn process(&mut self, tempo: f32, left: &mut [f32], right: &mut [f32]) -> f32 {
        self.tap.steer(frames(self.beats, tempo, self.rate));
        let mut peak = 0.0_f32;
        for (left, right) in left.iter_mut().zip(right) {
            let tone = self.tone.next_value();
            let feedback = self.feedback.next_value();
            let crossing = self.crossing.next_value();
            let mix = self.mix.next_value();
            let delayed = self.tap.read(&self.lines);
            for (filter, delayed) in self.filters.iter_mut().zip(delayed) {
                *filter += (delayed - *filter) * tone;
                peak = peak.max(filter.abs());
            }
            let [echo_left, echo_right] = self.filters;
            let blend = |straight: f32, crossed: f32| straight + (crossed - straight) * crossing;
            // En alternance, le son entre à gauche et ne passe à droite qu'ensuite.
            let middle = (*left + *right) * 0.5;
            self.lines[0].write(blend(*left, middle) + feedback * blend(echo_left, echo_right));
            self.lines[1].write(
                *right * (1.0 - crossing)
                    + echo_left * crossing
                    + feedback * echo_right * (1.0 - crossing),
            );
            *left += (echo_left - *left) * mix;
            *right += (echo_right - *right) * mix;
        }
        peak
    }
}

/// Filtre passe-tout : étale une attaque sans changer son timbre.
struct Diffuser {
    line: Line,
    length: usize,
}

impl Diffuser {
    fn new(length: usize) -> Self {
        Self {
            line: Line::new(length),
            length,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.line.read(self.length);
        let stored = input + delayed * DIFFUSION;
        self.line.write(stored);
        delayed - stored * DIFFUSION
    }
}

/// Réseau de huit boucles mêlées par une matrice de Hadamard, qui conserve l'énergie :
/// seul le gain des boucles règle la durée.
struct Reverb {
    rate: f32,
    before: [Line; 2],
    tap: Tap,
    diffusers: [[Diffuser; 4]; 2],
    lines: [Line; LINES],
    lengths: [usize; LINES],
    filters: [f32; LINES],
    gains: [f32; LINES],
    /// Garde le même volume quelle que soit la durée.
    level: f32,
    /// Coefficient du filtre.
    tone: f32,
    /// Durée et coupe-haut, en logarithme : actuels, puis voulus.
    current: [f32; 2],
    target: [f32; 2],
    until_step: usize,
    beats: f32,
    enabled: bool,
    mix: Smoother,
}

fn reverb_shape(settings: &ReverbSettings) -> [f32; 2] {
    [settings.decay_s.ln(), settings.tone_hz.ln()]
}

impl Reverb {
    fn new(rate: f32) -> Self {
        let settings = ReverbSettings::default();
        let length = |seconds: f32| prime_from((seconds * rate) as usize);
        let lengths = LINE_SECONDS.map(length);
        let longest = frames(ReverbSettings::LONGEST_BEATS, MIN_TEMPO, rate) + 1;
        let shape = reverb_shape(&settings);
        let mut reverb = Self {
            rate,
            before: [Line::new(longest), Line::new(longest)],
            tap: Tap::new(rate),
            diffusers: DIFFUSER_SECONDS
                .map(|side| side.map(|seconds| Diffuser::new(length(seconds)))),
            lines: lengths.map(Line::new),
            lengths,
            filters: [0.0; LINES],
            gains: [0.0; LINES],
            level: 0.0,
            tone: 1.0,
            current: shape,
            target: shape,
            until_step: 0,
            beats: settings.pre_delay.beats(),
            enabled: false,
            mix: Smoother::new(0.0, GLIDE_SECONDS, rate),
        };
        reverb.shape();
        reverb
    }

    fn configure(&mut self, settings: &ReverbSettings) {
        self.enabled = settings.enabled;
        self.beats = settings.pre_delay.beats();
        self.target = reverb_shape(settings);
        self.mix
            .set_target(if settings.enabled { settings.mix } else { 0.0 });
    }

    fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    fn reset(&mut self) {
        self.before.iter_mut().for_each(Line::clear);
        self.lines.iter_mut().for_each(Line::clear);
        for diffuser in self.diffusers.iter_mut().flatten() {
            diffuser.line.clear();
        }
        self.tap.reset();
        self.filters = [0.0; LINES];
        self.mix.snap();
        self.until_step = 0;
        if self.current != self.target {
            self.current = self.target;
            self.shape();
        }
    }

    /// Calcule les gains d'après la durée, comptée jusqu'à -60 dB.
    fn shape(&mut self) {
        let [decay, tone] = self.current.map(f32::exp);
        let mut lost = 0.0;
        for (gain, length) in self.gains.iter_mut().zip(self.lengths) {
            *gain = 10.0_f32.powf(-3.0 * length as f32 / self.rate / decay);
            lost += 1.0 - *gain * *gain;
        }
        self.level = (lost / LINES as f32).sqrt();
        self.tone = low_pass(tone, self.rate);
    }

    fn step(&mut self) {
        if self.current == self.target {
            return;
        }
        let part = 1.0 - (-(STEP_FRAMES as f32) / (GLIDE_SECONDS * self.rate)).exp();
        for (current, target) in self.current.iter_mut().zip(self.target) {
            *current += (target - *current) * part;
            if (target - *current).abs() < 1.0e-3 {
                *current = target;
            }
        }
        self.shape();
    }

    fn process(&mut self, tempo: f32, left: &mut [f32], right: &mut [f32]) -> f32 {
        // La ligne reçoit l'échantillon présent avant d'être lue, d'où un de plus.
        self.tap.steer(frames(self.beats, tempo, self.rate) + 1);
        let mut peak = 0.0_f32;
        for (left, right) in left.iter_mut().zip(right) {
            if self.until_step == 0 {
                self.step();
                self.until_step = STEP_FRAMES;
            }
            self.until_step -= 1;
            self.before[0].write(*left);
            self.before[1].write(*right);
            let mut input = self.tap.read(&self.before);
            for (input, diffusers) in input.iter_mut().zip(&mut self.diffusers) {
                for diffuser in diffusers {
                    *input = diffuser.process(*input);
                }
            }

            let mut wet = [0.0; 2];
            let mut turning = [0.0; LINES];
            for index in 0..LINES {
                let arriving = self.lines[index].read(self.lengths[index]);
                let filter = &mut self.filters[index];
                *filter += (arriving - *filter) * self.tone;
                peak = peak.max(filter.abs());
                // Des signes alternés évitent un pic au premier passage.
                let sign = if index & 2 == 0 { 1.0 } else { -1.0 };
                wet[index & 1] += *filter * sign;
                turning[index] = *filter * self.gains[index];
            }
            hadamard(&mut turning);
            for (index, (line, turning)) in self.lines.iter_mut().zip(turning).enumerate() {
                line.write(turning + input[index & 1] * 0.5);
            }

            let mix = self.mix.next_value();
            *left += (wet[0] * self.level - *left) * mix;
            *right += (wet[1] * self.level - *right) * mix;
        }
        peak
    }
}

/// Transformée de Hadamard d'ordre 8, normalisée : une rotation, sans perte.
fn hadamard(values: &mut [f32; LINES]) {
    for width in [1, 2, 4] {
        for start in (0..LINES).step_by(2 * width) {
            for index in start..start + width {
                let (a, b) = (values[index], values[index + width]);
                values[index] = a + b;
                values[index + width] = a - b;
            }
        }
    }
    for value in values {
        *value *= std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    }
}

fn prime_from(start: usize) -> usize {
    let is_prime = |n: &usize| {
        (2..)
            .take_while(|d| d * d <= *n)
            .all(|d| !n.is_multiple_of(d))
    };
    (start.max(2)..).find(is_prime).unwrap_or(start)
}

/// Écho et réverbération d'une tranche.
pub struct Space {
    echo: Echo,
    reverb: Reverb,
    /// Échantillons écoulés depuis le dernier son, à l'entrée ou dans les effets.
    quiet: usize,
    /// Crête du morceau en cours.
    peak: f32,
    /// Quelque chose est entré depuis le dernier effacement.
    used: bool,
    /// Durée de la plus longue boucle de la réverbération.
    longest_line: usize,
}

impl std::fmt::Debug for Space {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Space").finish_non_exhaustive()
    }
}

impl Space {
    /// Alloue : jamais sur le thread audio.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate as f32;
        let reverb = Reverb::new(rate);
        Self {
            echo: Echo::new(rate),
            quiet: 0,
            peak: 0.0,
            used: false,
            longest_line: reverb.lengths[LINES - 1],
            reverb,
        }
    }

    pub(crate) fn configure(&mut self, settings: &EffectSettings) {
        self.echo.configure(&settings.echo);
        self.reverb.configure(&settings.reverb);
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.echo.is_idle() && self.reverb.is_idle()
    }

    pub(crate) fn echo_is_idle(&self) -> bool {
        self.echo.is_idle()
    }

    pub(crate) fn reverb_is_idle(&self) -> bool {
        self.reverb.is_idle()
    }

    /// Vrai si une répétition ou la réverbération reste à entendre. Un écho peut
    /// suivre un long silence.
    pub(crate) fn is_ringing(&self) -> bool {
        let memory = self.echo.tap.longest() + self.reverb.tap.longest() + self.longest_line;
        self.used && !self.is_idle() && self.quiet <= memory
    }

    pub(crate) fn reset(&mut self) {
        self.echo.reset();
        self.reverb.reset();
        self.used = false;
        self.quiet = 0;
        self.peak = 0.0;
    }

    fn hear(&mut self, left: &[f32], right: &[f32]) {
        let input = left.iter().chain(right);
        self.peak = input.fold(self.peak, |peak, sample| peak.max(sample.abs()));
    }

    pub(crate) fn echo(&mut self, tempo: f32, left: &mut [f32], right: &mut [f32]) {
        if self.echo.is_idle() {
            self.echo.reset();
            return;
        }
        self.hear(left, right);
        self.peak = self.peak.max(self.echo.process(tempo, left, right));
    }

    pub(crate) fn reverb(&mut self, tempo: f32, left: &mut [f32], right: &mut [f32]) {
        if self.reverb.is_idle() {
            self.reverb.reset();
            return;
        }
        self.hear(left, right);
        self.peak = self.peak.max(self.reverb.process(tempo, left, right));
    }

    /// À appeler après les deux effets, une fois par morceau.
    pub(crate) fn finish(&mut self, frames: usize) {
        if self.peak > QUIET {
            self.used = true;
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(frames);
        }
        self.peak = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Space {
        fn process(&mut self, tempo: f32, left: &mut [f32], right: &mut [f32]) {
            self.echo(tempo, left, right);
            self.reverb(tempo, left, right);
            self.finish(left.len());
        }
    }
    use crate::effects::{EchoTime, PreDelay};

    const RATE: u32 = 48_000;

    fn space(echo: EchoSettings, reverb: ReverbSettings) -> Space {
        let mut space = Space::new(RATE);
        space.configure(&EffectSettings {
            echo,
            reverb,
            ..Default::default()
        });
        space.reset();
        space
    }

    fn run(space: &mut Space, left: &mut [f32], right: &mut [f32], tempo: f32) {
        let mut sizes = [128, 1, 77, 64, 50].into_iter().cycle();
        let mut done = 0;
        while done < left.len() {
            let end = (done + sizes.next().unwrap()).min(left.len());
            space.process(tempo, &mut left[done..end], &mut right[done..end]);
            done = end;
        }
    }

    fn noise(frames: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..frames)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (f64::from(state) / f64::from(u32::MAX) - 0.5) as f32
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn echoes_fall_exactly_on_the_beats_and_can_alternate_sides() {
        let settings = EchoSettings {
            enabled: true,
            time: EchoTime::DottedEighth,
            feedback: 0.5,
            tone_hz: *TONE_RANGE.end(),
            mix: 1.0,
            ping_pong: false,
        };
        // Trois quarts d'une noire à 125 BPM : 0,36 s.
        let step = 17_280;
        let mut space_ = space(settings, ReverbSettings::default());
        let (mut left, mut right) = (vec![0.0; 80_000], vec![0.0; 80_000]);
        left[100] = 1.0;
        run(&mut space_, &mut left, &mut right, 125.0);
        for (index, sample) in left.iter().enumerate() {
            let expected = match index.checked_sub(100) {
                Some(since) if since > 0 && since % step == 0 => {
                    0.5_f32.powi((since / step) as i32 - 1)
                }
                _ => 0.0,
            };
            assert!((sample - expected).abs() < 1.0e-6, "{index} : {sample}");
        }
        assert!(right.iter().all(|sample| *sample == 0.0));

        let mut space_ = space(
            EchoSettings {
                ping_pong: true,
                ..settings
            },
            ReverbSettings::default(),
        );
        let (mut left, mut right) = (vec![0.0; 80_000], vec![0.0; 80_000]);
        (left[0], right[0]) = (1.0, 1.0);
        run(&mut space_, &mut left, &mut right, 125.0);
        assert_eq!((left[step], right[step]), (1.0, 0.0));
        assert_eq!((left[2 * step], right[2 * step]), (0.0, 1.0));
        assert_eq!((left[3 * step], right[3 * step]), (0.5, 0.0));
    }

    #[test]
    fn the_reverb_lasts_what_it_says_at_a_constant_level() {
        for decay_s in [0.5, 2.0, 6.0] {
            let settings = ReverbSettings {
                enabled: true,
                decay_s,
                tone_hz: *TONE_RANGE.end(),
                mix: 1.0,
                pre_delay: PreDelay::None,
            };
            let mut space = space(EchoSettings::default(), settings);
            // Un bruit assez long pour que la salle se remplisse, puis le silence. Sans
            // correction, 11 dB sépareraient la plus courte durée de la plus longue.
            let sound = (decay_s * RATE as f32) as usize + 24_000;
            let total = sound + (decay_s * RATE as f32) as usize;
            let (mut left, mut right) = (noise(sound, 7), noise(sound, 99));
            left.resize(total, 0.0);
            right.resize(total, 0.0);
            let dry = rms(&left[..sound]);
            run(&mut space, &mut left, &mut right, 120.0);
            let full = rms(&left[sound - sound / 3..sound]);
            let level = 20.0 * (full / dry).log10();
            assert!(level.abs() < 3.5, "{decay_s} s : {level} dB");
            // La moitié de la durée fait perdre 30 dB, une fois les boucles vidées.
            let around = |part: f32| {
                let middle = sound + (decay_s * part * RATE as f32) as usize;
                let window = (decay_s * 0.05 * RATE as f32) as usize;
                rms(&left[middle - window..middle + window])
            };
            let drop = 20.0 * (around(0.9) / around(0.4)).log10();
            assert!((drop + 30.0).abs() < 3.0, "{decay_s} s : {drop} dB");
        }
    }

    #[test]
    fn a_pre_delay_waits_and_the_end_is_noticed() {
        let settings = ReverbSettings {
            enabled: true,
            decay_s: 0.5,
            mix: 1.0,
            pre_delay: PreDelay::Sixteenth,
            ..Default::default()
        };
        let mut space = space(EchoSettings::default(), settings);
        assert!(!space.is_ringing());
        let (mut left, mut right) = (vec![0.0; 128], vec![0.0; 128]);
        left[0] = 1.0;
        space.process(120.0, &mut left, &mut right);
        let mut output = left;
        let mut blocks = 0;
        while space.is_ringing() {
            let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
            space.process(120.0, &mut left, &mut right);
            output.extend(left);
            blocks += 1;
            assert!(blocks < 2_000, "ne s'arrête jamais");
        }
        // Un seizième à 120 BPM : 0,125 s.
        assert!(output[..6_000].iter().all(|sample| *sample == 0.0));
        assert!(output[6_000..12_000].iter().any(|sample| *sample != 0.0));
        assert!(rms(&output[output.len() - 1_000..]) < 1.0e-5);
        space.reset();
        let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
        space.process(120.0, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.0), "mémoire effacée");
    }

    #[test]
    fn changing_settings_or_tempo_does_not_click() {
        let echo = EchoSettings {
            enabled: true,
            feedback: 0.8,
            mix: 0.5,
            ..Default::default()
        };
        let reverb = ReverbSettings {
            enabled: true,
            ..Default::default()
        };
        let mut space = space(echo, reverb);
        let sine = |frames: std::ops::Range<usize>| -> Vec<f32> {
            frames.map(|i| 0.25 * (i as f32 * 0.02).sin()).collect()
        };
        let mut output = Vec::new();
        for part in 0..8 {
            let on = part % 4 != 3;
            space.configure(&EffectSettings {
                echo: EchoSettings {
                    enabled: on,
                    time: [EchoTime::Quarter, EchoTime::Eighth][part % 2],
                    ping_pong: part % 3 == 0,
                    feedback: [0.8, 0.1][part % 2],
                    ..echo
                },
                reverb: ReverbSettings {
                    enabled: on,
                    decay_s: [0.3, 8.0][part % 2],
                    tone_hz: [1_000.0, 15_000.0][part % 2],
                    ..reverb
                },
                ..Default::default()
            });
            let mut left = sine(part * 24_000..(part + 1) * 24_000);
            let mut right = left.clone();
            run(&mut space, &mut left, &mut right, [120.0, 97.0][part / 4]);
            output.extend(left);
        }
        let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        let step = steps.fold(0.0, f32::max);
        assert!(step < 0.06, "saut de {step}");
        assert!(output.iter().all(|sample| sample.abs() < 2.0));
    }
}

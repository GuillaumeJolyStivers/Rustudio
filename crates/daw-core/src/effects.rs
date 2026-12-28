//! Effets intégrés d'une tranche : porte de bruit, égaliseur, compresseur, saturation,
//! puis écho et réverbération ([`Space`]). Tout le traitement est temps réel : la mémoire est allouée à la
//! création.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::dsp::{Smoother, db_to_gain, gain_to_db, sanitize};
use crate::engine::INTERNAL_BLOCK;
use crate::gate::Gate;
use crate::saturation::Saturation;
use crate::sidechain::Key;
use crate::space::Space;

/// Avance du détecteur d'un compresseur en mode anticipation.
const LOOKAHEAD_SECONDS: f32 = 0.005;
/// Lissage des réglages de l'égaliseur.
const GLIDE_SECONDS: f32 = 0.02;
/// Pas du lissage. Fixe : le son ne dépend pas de la taille des blocs.
const GLIDE_FRAMES: usize = 32;
/// Transition autour du seuil du compresseur.
const KNEE_DB: f32 = 6.0;
/// Pente des plateaux et du coupe-bas : sans bosse à la fréquence de coupure.
const FLAT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

pub const FREQUENCY_RANGE: RangeInclusive<f32> = 20.0..=20_000.0;
pub const EQ_GAIN_RANGE: RangeInclusive<f32> = -18.0..=18.0;
pub const Q_RANGE: RangeInclusive<f32> = 0.3..=10.0;
pub const THRESHOLD_RANGE: RangeInclusive<f32> = -60.0..=0.0;
pub const RATIO_RANGE: RangeInclusive<f32> = 1.0..=20.0;
pub const ATTACK_RANGE: RangeInclusive<f32> = 0.1..=100.0;
pub const RELEASE_RANGE: RangeInclusive<f32> = 10.0..=1_000.0;
pub const MAKEUP_RANGE: RangeInclusive<f32> = 0.0..=24.0;
pub const GATE_THRESHOLD_RANGE: RangeInclusive<f32> = -80.0..=0.0;
/// En bas de la plage, la porte fermée ne laisse rien passer.
pub const GATE_RANGE_RANGE: RangeInclusive<f32> = -80.0..=0.0;
pub const HOLD_RANGE: RangeInclusive<f32> = 1.0..=500.0;
pub const DRIVE_RANGE: RangeInclusive<f32> = 0.0..=36.0;
pub const OUTPUT_RANGE: RangeInclusive<f32> = -24.0..=0.0;
/// Sous 1 : un écho finit toujours par s'éteindre.
pub const FEEDBACK_RANGE: RangeInclusive<f32> = 0.0..=0.9;
/// En haut de la plage, rien n'est coupé.
pub const TONE_RANGE: RangeInclusive<f32> = 500.0..=20_000.0;
pub const MIX_RANGE: RangeInclusive<f32> = 0.0..=1.0;
pub const DECAY_RANGE: RangeInclusive<f32> = 0.2..=10.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GateSettings {
    pub enabled: bool,
    /// Niveau qui ouvre la porte.
    pub threshold_db: f32,
    /// Ce qui passe encore quand elle est fermée.
    pub range_db: f32,
    /// Reste ouverte ce temps-là après le dernier son assez fort.
    pub hold_ms: f32,
    pub release_ms: f32,
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -45.0,
            range_db: *GATE_RANGE_RANGE.start(),
            hold_ms: 40.0,
            release_ms: 100.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqSettings {
    pub enabled: bool,
    /// Au minimum de la plage, le coupe-bas est désactivé.
    pub low_cut_hz: f32,
    pub low_hz: f32,
    pub low_db: f32,
    pub mid_hz: f32,
    pub mid_db: f32,
    pub mid_q: f32,
    pub high_hz: f32,
    pub high_db: f32,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            low_cut_hz: 20.0,
            low_hz: 120.0,
            low_db: 0.0,
            mid_hz: 1_000.0,
            mid_db: 0.0,
            mid_q: 1.0,
            high_hz: 8_000.0,
            high_db: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
    /// Réagit 5 ms avant les attaques, au prix d'un retard que le moteur compense.
    pub lookahead: bool,
    /// Piste dont le son règle la réduction, à la place de celui de la tranche.
    /// `lookahead` est alors ignoré.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<usize>,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 3.0,
            attack_ms: 10.0,
            release_ms: 120.0,
            makeup_db: 0.0,
            lookahead: false,
            key: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaturationSettings {
    pub enabled: bool,
    /// Gain à l'entrée de la courbe.
    pub drive_db: f32,
    pub output_db: f32,
    pub mix: f32,
}

impl Default for SaturationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            drive_db: 6.0,
            output_db: 0.0,
            mix: 1.0,
        }
    }
}

/// Temps entre deux répétitions, en valeur de note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EchoTime {
    Sixteenth,
    EighthTriplet,
    Eighth,
    DottedEighth,
    Quarter,
    DottedQuarter,
    Half,
}

impl EchoTime {
    pub const ALL: [Self; 7] = [
        Self::Sixteenth,
        Self::EighthTriplet,
        Self::Eighth,
        Self::DottedEighth,
        Self::Quarter,
        Self::DottedQuarter,
        Self::Half,
    ];

    /// Durée en noires.
    pub const fn beats(self) -> f32 {
        match self {
            Self::Sixteenth => 0.25,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::Eighth => 0.5,
            Self::DottedEighth => 0.75,
            Self::Quarter => 1.0,
            Self::DottedQuarter => 1.5,
            Self::Half => 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EchoSettings {
    pub enabled: bool,
    pub time: EchoTime,
    /// Part de chaque répétition renvoyée dans la suivante.
    pub feedback: f32,
    pub tone_hz: f32,
    /// 0 : son direct seul ; 1 : répétitions seules, pour un bus.
    pub mix: f32,
    /// Les répétitions alternent entre la gauche et la droite.
    pub ping_pong: bool,
}

impl EchoSettings {
    pub(crate) const LONGEST_BEATS: f32 = EchoTime::Half.beats();
}

impl Default for EchoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            time: EchoTime::DottedEighth,
            feedback: 0.35,
            tone_hz: 5_000.0,
            mix: 0.25,
            ping_pong: false,
        }
    }
}

/// Attente avant la réverbération, en valeur de note : elle détache le son direct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreDelay {
    None,
    SixtyFourth,
    ThirtySecond,
    Sixteenth,
}

impl PreDelay {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::SixtyFourth,
        Self::ThirtySecond,
        Self::Sixteenth,
    ];

    pub const fn beats(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::SixtyFourth => 0.0625,
            Self::ThirtySecond => 0.125,
            Self::Sixteenth => 0.25,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReverbSettings {
    pub enabled: bool,
    /// Temps pour s'éteindre de 60 dB.
    pub decay_s: f32,
    pub pre_delay: PreDelay,
    pub tone_hz: f32,
    pub mix: f32,
}

impl ReverbSettings {
    pub(crate) const LONGEST_BEATS: f32 = PreDelay::Sixteenth.beats();
}

impl Default for ReverbSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            decay_s: 1.8,
            pre_delay: PreDelay::SixtyFourth,
            tone_hz: 6_000.0,
            mix: 0.25,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectSettings {
    pub gate: GateSettings,
    pub eq: EqSettings,
    pub compressor: CompressorSettings,
    pub saturation: SaturationSettings,
    pub echo: EchoSettings,
    pub reverb: ReverbSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Gate,
    Equalizer,
    Compressor,
    Saturation,
    Echo,
    Reverb,
}

/// Réglage continu des effets intégrés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EffectParam {
    GateThreshold,
    GateRange,
    GateHold,
    GateRelease,
    LowCut,
    LowFrequency,
    LowGain,
    MidFrequency,
    MidGain,
    MidQ,
    HighFrequency,
    HighGain,
    Threshold,
    Ratio,
    Attack,
    Release,
    Makeup,
    Drive,
    SaturationOutput,
    SaturationMix,
    EchoFeedback,
    EchoTone,
    EchoMix,
    ReverbDecay,
    ReverbTone,
    ReverbMix,
}

impl EffectParam {
    /// Par effet, dans l'ordre où le son les traverse.
    pub const ALL: [Self; 26] = [
        Self::GateThreshold,
        Self::GateRange,
        Self::GateHold,
        Self::GateRelease,
        Self::LowCut,
        Self::LowFrequency,
        Self::LowGain,
        Self::MidFrequency,
        Self::MidGain,
        Self::MidQ,
        Self::HighFrequency,
        Self::HighGain,
        Self::Threshold,
        Self::Ratio,
        Self::Attack,
        Self::Release,
        Self::Makeup,
        Self::Drive,
        Self::SaturationOutput,
        Self::SaturationMix,
        Self::EchoFeedback,
        Self::EchoTone,
        Self::EchoMix,
        Self::ReverbDecay,
        Self::ReverbTone,
        Self::ReverbMix,
    ];

    pub fn range(self) -> RangeInclusive<f32> {
        match self {
            Self::GateThreshold => GATE_THRESHOLD_RANGE,
            Self::GateRange => GATE_RANGE_RANGE,
            Self::GateHold => HOLD_RANGE,
            Self::LowCut | Self::LowFrequency | Self::MidFrequency | Self::HighFrequency => {
                FREQUENCY_RANGE
            }
            Self::LowGain | Self::MidGain | Self::HighGain => EQ_GAIN_RANGE,
            Self::MidQ => Q_RANGE,
            Self::Threshold => THRESHOLD_RANGE,
            Self::Ratio => RATIO_RANGE,
            Self::Attack => ATTACK_RANGE,
            Self::Release | Self::GateRelease => RELEASE_RANGE,
            Self::Makeup => MAKEUP_RANGE,
            Self::Drive => DRIVE_RANGE,
            Self::SaturationOutput => OUTPUT_RANGE,
            Self::EchoFeedback => FEEDBACK_RANGE,
            Self::EchoTone | Self::ReverbTone => TONE_RANGE,
            Self::SaturationMix | Self::EchoMix | Self::ReverbMix => MIX_RANGE,
            Self::ReverbDecay => DECAY_RANGE,
        }
    }

    /// Fréquences, durées et rapports se règlent en proportion ; dB et dosages, non.
    pub fn is_logarithmic(self) -> bool {
        !matches!(
            self,
            Self::GateThreshold
                | Self::GateRange
                | Self::LowGain
                | Self::MidGain
                | Self::HighGain
                | Self::Threshold
                | Self::Makeup
                | Self::Drive
                | Self::SaturationOutput
                | Self::SaturationMix
                | Self::EchoFeedback
                | Self::EchoMix
                | Self::ReverbMix
        )
    }

    pub fn kind(self) -> EffectKind {
        match self {
            Self::GateThreshold | Self::GateRange | Self::GateHold | Self::GateRelease => {
                EffectKind::Gate
            }
            Self::Drive | Self::SaturationOutput | Self::SaturationMix => EffectKind::Saturation,
            Self::Threshold | Self::Ratio | Self::Attack | Self::Release | Self::Makeup => {
                EffectKind::Compressor
            }
            Self::EchoFeedback | Self::EchoTone | Self::EchoMix => EffectKind::Echo,
            Self::ReverbDecay | Self::ReverbTone | Self::ReverbMix => EffectKind::Reverb,
            _ => EffectKind::Equalizer,
        }
    }

    pub fn get(self, settings: &EffectSettings) -> f32 {
        *self.place(&mut settings.clone())
    }

    pub fn set(self, settings: &mut EffectSettings, value: f32) {
        *self.place(settings) = value;
    }

    fn place(self, settings: &mut EffectSettings) -> &mut f32 {
        let EffectSettings {
            gate,
            eq,
            compressor,
            saturation,
            echo,
            reverb,
        } = settings;
        match self {
            Self::GateThreshold => &mut gate.threshold_db,
            Self::GateRange => &mut gate.range_db,
            Self::GateHold => &mut gate.hold_ms,
            Self::GateRelease => &mut gate.release_ms,
            Self::LowCut => &mut eq.low_cut_hz,
            Self::LowFrequency => &mut eq.low_hz,
            Self::LowGain => &mut eq.low_db,
            Self::MidFrequency => &mut eq.mid_hz,
            Self::MidGain => &mut eq.mid_db,
            Self::MidQ => &mut eq.mid_q,
            Self::HighFrequency => &mut eq.high_hz,
            Self::HighGain => &mut eq.high_db,
            Self::Threshold => &mut compressor.threshold_db,
            Self::Ratio => &mut compressor.ratio,
            Self::Attack => &mut compressor.attack_ms,
            Self::Release => &mut compressor.release_ms,
            Self::Makeup => &mut compressor.makeup_db,
            Self::Drive => &mut saturation.drive_db,
            Self::SaturationOutput => &mut saturation.output_db,
            Self::SaturationMix => &mut saturation.mix,
            Self::EchoFeedback => &mut echo.feedback,
            Self::EchoTone => &mut echo.tone_hz,
            Self::EchoMix => &mut echo.mix,
            Self::ReverbDecay => &mut reverb.decay_s,
            Self::ReverbTone => &mut reverb.tone_hz,
            Self::ReverbMix => &mut reverb.mix,
        }
    }
}

impl EffectSettings {
    /// Ramène chaque valeur dans sa plage.
    pub fn sanitized(mut self) -> Self {
        for param in EffectParam::ALL {
            let range = param.range();
            let value = param.place(&mut self);
            // `max` puis `min` écartent aussi NaN.
            *value = value.max(*range.start()).min(*range.end());
        }
        self
    }

    /// Vrai si l'écho ou la réverbération est en service : la tranche a alors besoin
    /// d'un [`Space`].
    pub fn uses_space(&self) -> bool {
        self.echo.enabled || self.reverb.enabled
    }

    /// Piste qui pilote le compresseur, s'il est en service.
    pub fn driver(&self) -> Option<usize> {
        self.compressor.key.filter(|_| self.compressor.enabled)
    }

    /// Vrai si un effet est en service.
    pub fn is_active(&self) -> bool {
        self.gate.enabled
            || self.eq.enabled
            || self.compressor.enabled
            || self.saturation.enabled
            || self.uses_space()
    }

    pub(crate) fn uses_lookahead(&self) -> bool {
        self.compressor.enabled && self.compressor.lookahead && self.compressor.key.is_none()
    }
}

impl EqSettings {
    /// Effet de l'égaliseur à `frequency`, en dB, pour le dessin de sa courbe.
    pub fn response_db(&self, frequency: f32, sample_rate: u32) -> f32 {
        let rate = f64::from(sample_rate);
        let angle = std::f64::consts::TAU * f64::from(frequency) / rate;
        let gain: f64 = design(&parameters(self), rate)
            .iter()
            .map(|filter| filter.magnitude(angle))
            .product();
        gain_to_db(gain as f32)
    }
}

/// Réglages sous une forme qui se lisse bien : fréquences et Q en logarithme.
type Parameters = [f32; 8];

fn parameters(eq: &EqSettings) -> Parameters {
    // Désactivé, le coupe-bas glisse sous tout ce qui est audible.
    let low_cut = if eq.low_cut_hz <= *FREQUENCY_RANGE.start() {
        0.1
    } else {
        eq.low_cut_hz
    };
    [
        low_cut.ln(),
        eq.low_hz.ln(),
        eq.low_db,
        eq.mid_hz.ln(),
        eq.mid_db,
        eq.mid_q.ln(),
        eq.high_hz.ln(),
        eq.high_db,
    ]
}

fn design(parameters: &Parameters, rate: f64) -> [Coefficients; 4] {
    let [
        low_cut,
        low_hz,
        low_db,
        mid_hz,
        mid_db,
        mid_q,
        high_hz,
        high_db,
    ] = parameters.map(f64::from);
    [
        Coefficients::low_cut(low_cut.exp(), rate),
        Coefficients::shelf(low_hz.exp(), low_db, rate, false),
        Coefficients::bell(mid_hz.exp(), mid_db, mid_q.exp(), rate),
        Coefficients::shelf(high_hz.exp(), high_db, rate, true),
    ]
}

/// Filtre du second ordre (formules de Robert Bristow-Johnson).
#[derive(Debug, Clone, Copy)]
struct Coefficients {
    b: [f64; 3],
    a: [f64; 2],
}

impl Coefficients {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b: b.map(|value| value / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }

    fn angle(frequency: f64, q: f64, rate: f64) -> (f64, f64) {
        let angle = std::f64::consts::TAU * frequency.min(rate * 0.45) / rate;
        (angle.cos(), angle.sin() / (2.0 * q))
    }

    fn low_cut(frequency: f64, rate: f64) -> Self {
        let (cos, alpha) = Self::angle(frequency, FLAT_Q, rate);
        let side = (1.0 + cos) / 2.0;
        Self::new(
            [side, -2.0 * side, side],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    fn bell(frequency: f64, db: f64, q: f64, rate: f64) -> Self {
        let (cos, alpha) = Self::angle(frequency, q, rate);
        let gain = 10.0_f64.powf(db / 40.0);
        Self::new(
            [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain],
            [1.0 + alpha / gain, -2.0 * cos, 1.0 - alpha / gain],
        )
    }

    fn shelf(frequency: f64, db: f64, rate: f64, high: bool) -> Self {
        let (cos, alpha) = Self::angle(frequency, FLAT_Q, rate);
        // Le plateau aigu est l'image du plateau grave.
        let (cos, sign) = if high { (-cos, -1.0) } else { (cos, 1.0) };
        let gain = 10.0_f64.powf(db / 40.0);
        let slope = 2.0 * gain.sqrt() * alpha;
        let (up, down) = (gain + 1.0, gain - 1.0);
        Self::new(
            [
                gain * (up - down * cos + slope),
                sign * 2.0 * gain * (down - up * cos),
                gain * (up - down * cos - slope),
            ],
            [
                up + down * cos + slope,
                sign * -2.0 * (down + up * cos),
                up + down * cos - slope,
            ],
        )
    }

    fn magnitude(&self, angle: f64) -> f64 {
        let part = |c: [f64; 3]| {
            let re = c[0] + c[1] * angle.cos() + c[2] * (2.0 * angle).cos();
            let im = c[1] * angle.sin() + c[2] * (2.0 * angle).sin();
            re.hypot(im)
        };
        part(self.b) / part([1.0, self.a[0], self.a[1]])
    }
}

struct Equalizer {
    rate: f64,
    current: Parameters,
    target: Parameters,
    filters: [Coefficients; 4],
    /// Par filtre, puis par canal. En f64 : un f32 bruite les filtres graves.
    states: [[[f64; 2]; 2]; 4],
    /// Dosage de l'effet, pour l'activer sans clic.
    mix: Smoother,
    enabled: bool,
    /// Échantillons avant le prochain pas du lissage.
    until_glide: usize,
}

impl Equalizer {
    fn new(rate: f32) -> Self {
        let current = parameters(&EqSettings::default());
        Self {
            rate: f64::from(rate),
            current,
            target: current,
            filters: design(&current, f64::from(rate)),
            states: Default::default(),
            mix: Smoother::new(0.0, GLIDE_SECONDS / 2.0, rate),
            enabled: false,
            until_glide: 0,
        }
    }

    fn configure(&mut self, settings: &EqSettings) {
        self.target = parameters(settings);
        self.enabled = settings.enabled;
        self.mix
            .set_target(if settings.enabled { 1.0 } else { 0.0 });
    }

    fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    /// Oublie le passé et prend les réglages demandés sans transition.
    fn reset(&mut self) {
        self.states = Default::default();
        self.until_glide = 0;
        self.mix.snap();
        if self.current != self.target {
            self.current = self.target;
            self.filters = design(&self.current, self.rate);
        }
    }

    fn glide(&mut self) {
        if self.current == self.target {
            return;
        }
        let step = 1.0 - (-(GLIDE_FRAMES as f32) / (GLIDE_SECONDS * self.rate as f32)).exp();
        for (current, target) in self.current.iter_mut().zip(self.target) {
            *current += (target - *current) * step;
            if (target - *current).abs() < 1.0e-3 {
                *current = target;
            }
        }
        self.filters = design(&self.current, self.rate);
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            self.reset();
            return;
        }
        for (left, right) in left.iter_mut().zip(right) {
            if self.until_glide == 0 {
                self.glide();
                self.until_glide = GLIDE_FRAMES;
            }
            self.until_glide -= 1;
            let mix = self.mix.next_value();
            for (channel, sample) in [left, right].into_iter().enumerate() {
                let mut wet = f64::from(*sample);
                for (filter, states) in self.filters.iter().zip(&mut self.states) {
                    let state = &mut states[channel];
                    let output = filter.b[0] * wet + state[0];
                    state[0] = filter.b[1] * wet - filter.a[0] * output + state[1];
                    state[1] = filter.b[2] * wet - filter.a[1] * output;
                    wet = output;
                }
                *sample += (wet as f32 - *sample) * mix;
            }
        }
    }
}

struct Compressor {
    rate: f32,
    settings: CompressorSettings,
    attack: f32,
    release: f32,
    /// Réduction en cours, en dB, positive.
    reduction: f32,
    makeup: Smoother,
}

impl Compressor {
    fn new(rate: f32) -> Self {
        let mut compressor = Self {
            rate,
            settings: CompressorSettings::default(),
            attack: 0.0,
            release: 0.0,
            reduction: 0.0,
            makeup: Smoother::new(0.0, GLIDE_SECONDS, rate),
        };
        compressor.configure(&CompressorSettings::default());
        compressor
    }

    fn configure(&mut self, settings: &CompressorSettings) {
        let coefficient = |ms: f32| 1.0 - (-1_000.0 / (ms * self.rate)).exp();
        self.attack = coefficient(settings.attack_ms);
        self.release = coefficient(settings.release_ms);
        self.makeup.set_target(if settings.enabled {
            settings.makeup_db
        } else {
            0.0
        });
        self.settings = *settings;
    }

    fn is_idle(&self) -> bool {
        !self.settings.enabled && self.reduction == 0.0 && self.makeup.is_at(0.0)
    }

    fn reset(&mut self) {
        self.reduction = 0.0;
        self.makeup.snap();
    }

    /// Réduction voulue pour un niveau donné, en dB.
    fn wanted(&self, level_db: f32) -> f32 {
        if !self.settings.enabled {
            return 0.0;
        }
        let slope = 1.0 - 1.0 / self.settings.ratio;
        let over = level_db - self.settings.threshold_db;
        if over <= -KNEE_DB / 2.0 {
            0.0
        } else if over < KNEE_DB / 2.0 {
            let into_knee = over + KNEE_DB / 2.0;
            slope * into_knee * into_knee / (2.0 * KNEE_DB)
        } else {
            slope * over
        }
    }

    /// Applique au signal le gain calculé d'après `key`. Les deux canaux partagent
    /// la même réduction : l'image stéréo ne bouge pas. Renvoie la plus forte.
    fn process(&mut self, key: (&[f32], &[f32]), left: &mut [f32], right: &mut [f32]) -> f32 {
        let mut strongest = 0.0_f32;
        let output = left.iter_mut().zip(right);
        for ((left, right), (key_left, key_right)) in output.zip(key.0.iter().zip(key.1)) {
            let level = key_left.abs().max(key_right.abs());
            let wanted = self.wanted(gain_to_db(level));
            let speed = if wanted > self.reduction {
                self.attack
            } else {
                self.release
            };
            self.reduction += (wanted - self.reduction) * speed;
            if wanted == 0.0 && self.reduction < 1.0e-3 {
                self.reduction = 0.0;
            }
            strongest = strongest.max(self.reduction);
            let db = self.makeup.next_value() - self.reduction;
            if db != 0.0 {
                let gain = db_to_gain(db);
                *left *= gain;
                *right *= gain;
            }
        }
        strongest
    }
}

/// Plus fortes réductions d'un bloc, en dB.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reduction {
    pub gate: f32,
    pub compressor: f32,
}

impl Reduction {
    pub fn merge(&mut self, other: Self) {
        self.gate = self.gate.max(other.gate);
        self.compressor = self.compressor.max(other.compressor);
    }
}

/// Retard fixe, en stéréo.
pub(crate) struct Delay {
    buffer: Box<[[f32; 2]]>,
    length: usize,
    position: usize,
}

impl Delay {
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: vec![[0.0; 2]; capacity].into_boxed_slice(),
            length: 0,
            position: 0,
        }
    }

    pub fn length(&self) -> usize {
        self.length
    }

    /// Change le retard et oublie le passé.
    pub fn set_length(&mut self, length: usize) {
        self.length = length.min(self.buffer.len());
        self.clear();
    }

    fn clear(&mut self) {
        self.buffer.fill([0.0; 2]);
        self.position = 0;
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.length == 0 {
            return;
        }
        for (left, right) in left.iter_mut().zip(right) {
            let slot = &mut self.buffer[self.position];
            [*left, *right] = std::mem::replace(slot, [*left, *right]);
            self.position += 1;
            if self.position == self.length {
                self.position = 0;
            }
        }
    }
}

pub(crate) fn lookahead_frames(sample_rate: f32) -> usize {
    (LOOKAHEAD_SECONDS * sample_rate) as usize
}

/// Effets d'une tranche, dans l'ordre : porte de bruit, égaliseur, compresseur,
/// saturation, écho, réverbération.
///
/// Toutes les tranches d'un même étage (pistes ou bus) ont le même retard, celui de
/// la plus lente. Il sert d'anticipation à celles qui la demandent, et aligne les
/// autres.
pub(crate) struct Effects {
    settings: EffectSettings,
    gate: Gate,
    equalizer: Equalizer,
    compressor: Compressor,
    saturation: Saturation,
    delay: Delay,
    /// Sans elle, l'écho et la réverbération sont ignorés.
    space: Option<Box<Space>>,
}

impl Effects {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            settings: EffectSettings::default(),
            gate: Gate::new(sample_rate),
            equalizer: Equalizer::new(sample_rate),
            compressor: Compressor::new(sample_rate),
            saturation: Saturation::new(sample_rate),
            delay: Delay::new(lookahead_frames(sample_rate)),
            space: None,
        }
    }

    pub fn settings(&self) -> &EffectSettings {
        &self.settings
    }

    pub fn configure(&mut self, settings: EffectSettings) {
        self.settings = settings.sanitized();
        self.gate.configure(&self.settings.gate);
        self.equalizer.configure(&self.settings.eq);
        self.compressor.configure(&self.settings.compressor);
        self.saturation.configure(&self.settings.saturation);
        if let Some(space) = &mut self.space {
            space.configure(&self.settings);
        }
    }

    /// Rend l'ancienne mémoire, à ne pas détruire sur le thread audio.
    #[must_use]
    pub fn replace_space(&mut self, mut space: Option<Box<Space>>) -> Option<Box<Space>> {
        if let Some(space) = &mut space {
            space.configure(&self.settings);
        }
        std::mem::replace(&mut self.space, space)
    }

    /// Vrai si un écho ou la réverbération s'entend encore.
    pub fn is_ringing(&self) -> bool {
        self.space.as_ref().is_some_and(|space| space.is_ringing())
    }

    pub fn set_latency(&mut self, frames: usize) {
        self.delay.set_length(frames);
    }

    /// Vrai si le signal passe intact et sans retard.
    pub fn is_transparent(&self) -> bool {
        self.gate.is_idle()
            && self.equalizer.is_idle()
            && self.compressor.is_idle()
            && self.saturation.is_idle()
            && self.delay.length() == 0
            && self.space.as_ref().is_none_or(|space| space.is_idle())
    }

    pub fn reset(&mut self) {
        self.gate.reset();
        self.equalizer.reset();
        self.compressor.reset();
        self.saturation.reset();
        self.delay.clear();
        if let Some(space) = &mut self.space {
            space.reset();
        }
    }

    /// Au plus `INTERNAL_BLOCK` échantillons. `key` : son qui pilote le compresseur, au
    /// même retard que la sortie ; sans lui, c'est celui de la tranche.
    pub fn process(
        &mut self,
        tempo: f32,
        key: Option<Key>,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Reduction {
        for sample in left.iter_mut().chain(right.iter_mut()) {
            // Une seule valeur invalide resterait dans les filtres pour toujours.
            *sample = sanitize(*sample);
        }
        let gate = self.gate.process(left, right);
        self.equalizer.process(left, right);
        let compressor = self.compress(key, left, right);
        self.saturation.process(left, right);
        if let Some(space) = &mut self.space
            && !space.is_idle()
        {
            space.process(tempo, left, right);
        }
        Reduction { gate, compressor }
    }

    fn compress(&mut self, key: Option<Key>, left: &mut [f32], right: &mut [f32]) -> f32 {
        if self.compressor.is_idle() {
            self.delay.process(left, right);
            return 0.0;
        }
        if let Some(key) = key {
            self.delay.process(left, right);
            return self.compressor.process((key.left, key.right), left, right);
        }
        let frames = left.len();
        let (mut key_left, mut key_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (key_left, key_right) = (&mut key_left[..frames], &mut key_right[..frames]);
        let ahead = self.settings.uses_lookahead();
        if !ahead {
            self.delay.process(left, right);
        }
        key_left.copy_from_slice(left);
        key_right.copy_from_slice(right);
        if ahead {
            self.delay.process(left, right);
        }
        self.compressor.process((key_left, key_right), left, right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    /// Traite `input` sur les deux canaux par blocs irréguliers.
    fn run(effects: &mut Effects, input: &[f32]) -> Vec<f32> {
        let mut output = input.to_vec();
        let mut sizes = [128, 1, 77, 128, 50].into_iter().cycle();
        let mut rest = &mut output[..];
        while !rest.is_empty() {
            let count = sizes.next().unwrap().min(rest.len());
            let (block, next) = rest.split_at_mut(count);
            let mut right = block.to_vec();
            effects.process(120.0, None, block, &mut right);
            assert_eq!(block, right);
            rest = next;
        }
        output
    }

    fn effects(settings: EffectSettings) -> Effects {
        let mut effects = Effects::new(RATE);
        effects.configure(settings);
        effects.reset();
        effects
    }

    fn sine(frequency: f32, level: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (std::f32::consts::TAU * frequency * i as f32 / RATE).sin() * level)
            .collect()
    }

    fn peak_db(samples: &[f32]) -> f32 {
        gain_to_db(samples.iter().fold(0.0, |peak, s| peak.max(s.abs())))
    }

    #[test]
    fn the_equalizer_does_what_its_curve_shows() {
        let eq = EqSettings {
            enabled: true,
            low_cut_hz: 60.0,
            low_db: 6.0,
            low_hz: 200.0,
            mid_db: -9.0,
            mid_q: 2.0,
            high_db: 4.0,
            ..Default::default()
        };
        let settings = EffectSettings {
            eq,
            ..Default::default()
        };
        for frequency in [30.0, 60.0, 150.0, 1_000.0, 3_000.0, 11_000.0] {
            let output = run(&mut effects(settings), &sine(frequency, 0.1, 48_000));
            let measured = peak_db(&output[24_000..]) + 20.0;
            let expected = eq.response_db(frequency, RATE as u32);
            assert!(
                (measured - expected).abs() < 0.1,
                "{frequency} Hz : {measured} au lieu de {expected}"
            );
        }
        // Les points remarquables, indépendamment du dessin.
        assert!((eq.response_db(1_000.0, 48_000) + 9.0).abs() < 0.6);
        let cut = EqSettings {
            low_cut_hz: 100.0,
            ..Default::default()
        };
        assert!((cut.response_db(100.0, 48_000) + 3.0).abs() < 0.05);
        assert!((cut.response_db(50.0, 48_000) + 12.3).abs() < 0.2);
    }

    #[test]
    fn a_flat_equalizer_is_inaudible_and_switching_it_does_not_click() {
        let input = sine(440.0, 0.5, 48_000);
        let mut flat = EffectSettings::default();
        flat.eq.enabled = true;
        let output = run(&mut effects(flat), &input);
        for (output, input) in output.iter().zip(&input) {
            assert!((output - input).abs() < 1.0e-3);
        }

        let mut boosted = flat;
        boosted.eq.mid_db = 12.0;
        boosted.eq.mid_hz = 440.0;
        let mut effects = effects(EffectSettings::default());
        let mut output = run(&mut effects, &input[..12_000]);
        assert_eq!(output, input[..12_000]);
        effects.configure(boosted);
        output.extend(run(&mut effects, &input[12_000..30_000]));
        effects.configure(EffectSettings::default());
        output.extend(run(&mut effects, &input[30_000..]));
        let step = output
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        // Pente maximale du sinus amplifié de 12 dB : 0,115.
        assert!(step < 0.13, "saut de {step}");
        assert!((peak_db(&output[24_000..29_000]) - 6.0).abs() < 0.1);
        assert_eq!(output[47_000..], input[47_000..]);
    }

    #[test]
    fn the_compressor_follows_its_ratio() {
        let settings = |makeup_db| EffectSettings {
            compressor: CompressorSettings {
                enabled: true,
                threshold_db: -20.0,
                ratio: 4.0,
                attack_ms: 1.0,
                release_ms: 1_000.0,
                makeup_db,
                ..Default::default()
            },
            ..Default::default()
        };
        // Un signal constant : son niveau est celui de sa crête.
        for (level, makeup, expected) in
            [(-40.0, 0.0, -40.0), (-8.0, 0.0, -17.0), (-8.0, 5.0, -12.0)]
        {
            let input = vec![db_to_gain(level); 48_000];
            let output = run(&mut effects(settings(makeup)), &input);
            let found = gain_to_db(output[47_999]);
            assert!((found - expected).abs() < 0.05, "{found} pour {expected}");
        }
    }

    #[test]
    fn lookahead_catches_the_attack() {
        let mut settings = EffectSettings {
            compressor: CompressorSettings {
                enabled: true,
                threshold_db: -20.0,
                ratio: 20.0,
                attack_ms: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut input = vec![0.0; 4_800];
        input.extend(vec![1.0; 4_800]);
        let latency = lookahead_frames(RATE);
        let late = run(&mut effects(settings), &input);
        assert!(peak_db(&late) > -2.0, "l'attaque passe avant la réduction");

        settings.compressor.lookahead = true;
        let mut ahead = effects(settings);
        ahead.set_latency(latency);
        let output = run(&mut ahead, &input);
        assert!(peak_db(&output) < -18.0, "{}", peak_db(&output));
        assert_eq!(output[4_800 + latency - 1], 0.0);
        assert!(output[4_800 + latency] > 0.05);
    }

    #[test]
    fn invalid_values_do_not_stick() {
        let mut settings = EffectSettings::default();
        settings.eq.enabled = true;
        settings.eq.mid_hz = f32::NAN;
        settings.compressor.enabled = true;
        settings.compressor.ratio = 0.0;
        let mut effects = effects(settings);
        assert_eq!(effects.settings().compressor.ratio, 1.0);
        let mut input = sine(440.0, 0.5, 9_600);
        input[100] = f32::NAN;
        input[200] = f32::INFINITY;
        let output = run(&mut effects, &input);
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(peak_db(&output[4_800..]) > -7.0);
    }
}

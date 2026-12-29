//! Effets intégrés d'une tranche. Leur ordre se choisit ([`Order`]). Tout le traitement
//! est temps réel : la mémoire est allouée à la création.

use std::ops::RangeInclusive;

use serde::{Deserialize, Deserializer, Serialize};

use crate::dsp::{Smoother, db_to_gain, gain_to_db};
use crate::engine::INTERNAL_BLOCK;
use crate::equalizer::{Equalizer, OLD_HIGH, OLD_LOW, OLD_LOW_CUT, OLD_MID};
use crate::gate::Gate;
use crate::modulation::{Chorus, Moment, Phaser, Tremolo};
use crate::saturation::Saturation;
use crate::sidechain::Key;
use crate::space::Space;

pub use crate::equalizer::{BANDS, BandKind, EqBand, EqSettings};
pub use crate::order::{Order, STEPS, Step};

/// Avance du détecteur d'un compresseur en mode anticipation.
const LOOKAHEAD_SECONDS: f32 = 0.005;
/// Lissage du gain de sortie du compresseur.
const GLIDE_SECONDS: f32 = 0.02;
/// Transition autour du seuil du compresseur.
const KNEE_DB: f32 = 6.0;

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
pub const SWEEP_RANGE: RangeInclusive<f32> = 0.05..=12.0;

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

/// Durée d'une oscillation, en valeur de note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SweepTime {
    Sixteenth,
    EighthTriplet,
    Eighth,
    Quarter,
    Half,
    Whole,
    TwoWholes,
    FourWholes,
}

impl SweepTime {
    pub const ALL: [Self; 8] = [
        Self::Sixteenth,
        Self::EighthTriplet,
        Self::Eighth,
        Self::Quarter,
        Self::Half,
        Self::Whole,
        Self::TwoWholes,
        Self::FourWholes,
    ];

    /// Durée en noires.
    pub const fn beats(self) -> f32 {
        match self {
            Self::Sixteenth => 0.25,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::Eighth => 0.5,
            Self::Quarter => 1.0,
            Self::Half => 2.0,
            Self::Whole => 4.0,
            Self::TwoWholes => 8.0,
            Self::FourWholes => 16.0,
        }
    }
}

/// Vitesse d'un effet qui oscille.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sweep {
    /// Suit le tempo et la position dans le morceau, avec `time` à la place de `rate_hz`.
    pub synced: bool,
    pub time: SweepTime,
    pub rate_hz: f32,
}

impl Default for Sweep {
    fn default() -> Self {
        Self {
            synced: false,
            time: SweepTime::Quarter,
            rate_hz: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChorusSettings {
    pub enabled: bool,
    pub sweep: Sweep,
    pub depth: f32,
    pub mix: f32,
}

impl Default for ChorusSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sweep: Sweep {
                rate_hz: 0.6,
                ..Sweep::default()
            },
            depth: 0.4,
            mix: 0.4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaserSettings {
    pub enabled: bool,
    pub sweep: Sweep,
    pub depth: f32,
    /// Part de la sortie renvoyée à l'entrée : creuse l'effet.
    pub feedback: f32,
    pub mix: f32,
}

impl Default for PhaserSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sweep: Sweep {
                rate_hz: 0.3,
                ..Sweep::default()
            },
            depth: 0.6,
            feedback: 0.3,
            mix: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TremoloSettings {
    pub enabled: bool,
    pub sweep: Sweep,
    pub depth: f32,
    /// Quand un côté monte, l'autre descend.
    pub alternate: bool,
}

impl Default for TremoloSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sweep: Sweep {
                synced: true,
                time: SweepTime::Eighth,
                rate_hz: 4.0,
            },
            depth: 0.5,
            alternate: false,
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
    pub chorus: ChorusSettings,
    pub phaser: PhaserSettings,
    pub tremolo: TremoloSettings,
    pub echo: EchoSettings,
    pub reverb: ReverbSettings,
    #[serde(skip_serializing_if = "Order::is_default")]
    pub order: Order,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EffectKind {
    Gate,
    Equalizer,
    Compressor,
    Saturation,
    Chorus,
    Phaser,
    Tremolo,
    Echo,
    Reverb,
}

impl EffectKind {
    /// Dans l'ordre habituel.
    pub const ALL: [Self; 9] = [
        Self::Gate,
        Self::Equalizer,
        Self::Compressor,
        Self::Saturation,
        Self::Chorus,
        Self::Phaser,
        Self::Tremolo,
        Self::Echo,
        Self::Reverb,
    ];
}

/// Réglage d'une bande de l'égaliseur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BandParam {
    Frequency,
    Gain,
    Q,
}

/// Réglage continu des effets intégrés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EffectParam {
    GateThreshold,
    GateRange,
    GateHold,
    GateRelease,
    /// Bande de l'égaliseur, à partir de 0.
    Band(u8, BandParam),
    Threshold,
    Ratio,
    Attack,
    Release,
    Makeup,
    Drive,
    SaturationOutput,
    SaturationMix,
    ChorusRate,
    ChorusDepth,
    ChorusMix,
    PhaserRate,
    PhaserDepth,
    PhaserFeedback,
    PhaserMix,
    TremoloRate,
    TremoloDepth,
    EchoFeedback,
    EchoTone,
    EchoMix,
    ReverbDecay,
    ReverbTone,
    ReverbMix,
}

/// Lit un réglage enregistré, sous son nom actuel ou celui d'avant la version 0.6.
pub fn saved_param<'de, D: Deserializer<'de>>(source: D) -> Result<EffectParam, D::Error> {
    #[derive(Deserialize)]
    enum Old {
        LowCut,
        LowFrequency,
        LowGain,
        MidFrequency,
        MidGain,
        MidQ,
        HighFrequency,
        HighGain,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Old(Old),
        Now(EffectParam),
    }
    let (band, param) = match Saved::deserialize(source)? {
        Saved::Now(EffectParam::Band(band, param)) => (usize::from(band), param),
        Saved::Now(param) => return Ok(param),
        Saved::Old(old) => match old {
            Old::LowCut => (OLD_LOW_CUT, BandParam::Frequency),
            Old::LowFrequency => (OLD_LOW, BandParam::Frequency),
            Old::LowGain => (OLD_LOW, BandParam::Gain),
            Old::MidFrequency => (OLD_MID, BandParam::Frequency),
            Old::MidGain => (OLD_MID, BandParam::Gain),
            Old::MidQ => (OLD_MID, BandParam::Q),
            Old::HighFrequency => (OLD_HIGH, BandParam::Frequency),
            Old::HighGain => (OLD_HIGH, BandParam::Gain),
        },
    };
    Ok(EffectParam::Band(band.min(BANDS - 1) as u8, param))
}

/// Réglages hors égaliseur, par effet.
const PLAIN: [EffectParam; 27] = [
    EffectParam::GateThreshold,
    EffectParam::GateRange,
    EffectParam::GateHold,
    EffectParam::GateRelease,
    EffectParam::Threshold,
    EffectParam::Ratio,
    EffectParam::Attack,
    EffectParam::Release,
    EffectParam::Makeup,
    EffectParam::Drive,
    EffectParam::SaturationOutput,
    EffectParam::SaturationMix,
    EffectParam::ChorusRate,
    EffectParam::ChorusDepth,
    EffectParam::ChorusMix,
    EffectParam::PhaserRate,
    EffectParam::PhaserDepth,
    EffectParam::PhaserFeedback,
    EffectParam::PhaserMix,
    EffectParam::TremoloRate,
    EffectParam::TremoloDepth,
    EffectParam::EchoFeedback,
    EffectParam::EchoTone,
    EffectParam::EchoMix,
    EffectParam::ReverbDecay,
    EffectParam::ReverbTone,
    EffectParam::ReverbMix,
];

impl EffectParam {
    /// Tous les réglages, ceux d'un même effet à la suite.
    pub fn all() -> impl Iterator<Item = Self> {
        let bands = (0..BANDS as u8).flat_map(|band| {
            [BandParam::Frequency, BandParam::Gain, BandParam::Q]
                .map(|param| Self::Band(band, param))
        });
        bands.chain(PLAIN)
    }

    pub fn range(self) -> RangeInclusive<f32> {
        match self {
            Self::GateThreshold => GATE_THRESHOLD_RANGE,
            Self::GateRange => GATE_RANGE_RANGE,
            Self::GateHold => HOLD_RANGE,
            Self::Band(_, BandParam::Frequency) => FREQUENCY_RANGE,
            Self::Band(_, BandParam::Gain) => EQ_GAIN_RANGE,
            Self::Band(_, BandParam::Q) => Q_RANGE,
            Self::Threshold => THRESHOLD_RANGE,
            Self::Ratio => RATIO_RANGE,
            Self::Attack => ATTACK_RANGE,
            Self::Release | Self::GateRelease => RELEASE_RANGE,
            Self::Makeup => MAKEUP_RANGE,
            Self::Drive => DRIVE_RANGE,
            Self::SaturationOutput => OUTPUT_RANGE,
            Self::ChorusRate | Self::PhaserRate | Self::TremoloRate => SWEEP_RANGE,
            Self::EchoFeedback | Self::PhaserFeedback => FEEDBACK_RANGE,
            Self::EchoTone | Self::ReverbTone => TONE_RANGE,
            Self::SaturationMix
            | Self::ChorusDepth
            | Self::ChorusMix
            | Self::PhaserDepth
            | Self::PhaserMix
            | Self::TremoloDepth
            | Self::EchoMix
            | Self::ReverbMix => MIX_RANGE,
            Self::ReverbDecay => DECAY_RANGE,
        }
    }

    /// Fréquences, durées et rapports se règlent en proportion ; dB et dosages, non.
    pub fn is_logarithmic(self) -> bool {
        // Une plage qui passe par zéro n'a pas de proportions.
        *self.range().start() > 0.0
    }

    pub fn kind(self) -> EffectKind {
        match self {
            Self::GateThreshold | Self::GateRange | Self::GateHold | Self::GateRelease => {
                EffectKind::Gate
            }
            Self::Band(..) => EffectKind::Equalizer,
            Self::Threshold | Self::Ratio | Self::Attack | Self::Release | Self::Makeup => {
                EffectKind::Compressor
            }
            Self::Drive | Self::SaturationOutput | Self::SaturationMix => EffectKind::Saturation,
            Self::ChorusRate | Self::ChorusDepth | Self::ChorusMix => EffectKind::Chorus,
            Self::PhaserRate | Self::PhaserDepth | Self::PhaserFeedback | Self::PhaserMix => {
                EffectKind::Phaser
            }
            Self::TremoloRate | Self::TremoloDepth => EffectKind::Tremolo,
            Self::EchoFeedback | Self::EchoTone | Self::EchoMix => EffectKind::Echo,
            Self::ReverbDecay | Self::ReverbTone | Self::ReverbMix => EffectKind::Reverb,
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
            chorus,
            phaser,
            tremolo,
            echo,
            reverb,
            order: _,
        } = settings;
        match self {
            Self::GateThreshold => &mut gate.threshold_db,
            Self::GateRange => &mut gate.range_db,
            Self::GateHold => &mut gate.hold_ms,
            Self::GateRelease => &mut gate.release_ms,
            Self::Band(band, param) => {
                let band = &mut eq.bands[usize::from(band).min(BANDS - 1)];
                match param {
                    BandParam::Frequency => &mut band.hz,
                    BandParam::Gain => &mut band.db,
                    BandParam::Q => &mut band.q,
                }
            }
            Self::Threshold => &mut compressor.threshold_db,
            Self::Ratio => &mut compressor.ratio,
            Self::Attack => &mut compressor.attack_ms,
            Self::Release => &mut compressor.release_ms,
            Self::Makeup => &mut compressor.makeup_db,
            Self::Drive => &mut saturation.drive_db,
            Self::SaturationOutput => &mut saturation.output_db,
            Self::SaturationMix => &mut saturation.mix,
            Self::ChorusRate => &mut chorus.sweep.rate_hz,
            Self::ChorusDepth => &mut chorus.depth,
            Self::ChorusMix => &mut chorus.mix,
            Self::PhaserRate => &mut phaser.sweep.rate_hz,
            Self::PhaserDepth => &mut phaser.depth,
            Self::PhaserFeedback => &mut phaser.feedback,
            Self::PhaserMix => &mut phaser.mix,
            Self::TremoloRate => &mut tremolo.sweep.rate_hz,
            Self::TremoloDepth => &mut tremolo.depth,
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
        for param in EffectParam::all() {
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

    pub fn is_enabled(&self, kind: EffectKind) -> bool {
        match kind {
            EffectKind::Gate => self.gate.enabled,
            EffectKind::Equalizer => self.eq.enabled,
            EffectKind::Compressor => self.compressor.enabled,
            EffectKind::Saturation => self.saturation.enabled,
            EffectKind::Chorus => self.chorus.enabled,
            EffectKind::Phaser => self.phaser.enabled,
            EffectKind::Tremolo => self.tremolo.enabled,
            EffectKind::Echo => self.echo.enabled,
            EffectKind::Reverb => self.reverb.enabled,
        }
    }

    /// Vrai si un effet est en service.
    pub fn is_active(&self) -> bool {
        EffectKind::ALL.iter().any(|kind| self.is_enabled(*kind))
    }

    pub(crate) fn uses_lookahead(&self) -> bool {
        self.compressor.enabled && self.compressor.lookahead && self.compressor.key.is_none()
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

    /// Un retard inchangé garde le son en route.
    pub fn set_length(&mut self, length: usize) {
        let length = length.min(self.buffer.len());
        if length != self.length {
            self.length = length;
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        // La suite n'est jamais lue sans être passée par ici.
        self.buffer[..self.length].fill([0.0; 2]);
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

/// Effets d'une tranche, à appeler un par un dans l'ordre voulu.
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
    chorus: Chorus,
    phaser: Phaser,
    tremolo: Tremolo,
    /// Placé à l'étape du compresseur, même coupé.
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
            chorus: Chorus::new(sample_rate),
            phaser: Phaser::new(sample_rate),
            tremolo: Tremolo::new(sample_rate),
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
        self.chorus.configure(&self.settings.chorus);
        self.phaser.configure(&self.settings.phaser);
        self.tremolo.configure(&self.settings.tremolo);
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

    /// Retard ajouté à l'étape du compresseur.
    pub fn latency(&self) -> usize {
        self.delay.length()
    }

    /// Oublie le son en attente à l'étape du compresseur.
    pub fn clear_delay(&mut self) {
        self.delay.clear();
    }

    pub fn is_idle(&self, kind: EffectKind) -> bool {
        match kind {
            EffectKind::Gate => self.gate.is_idle(),
            EffectKind::Equalizer => self.equalizer.is_idle(),
            EffectKind::Compressor => self.compressor.is_idle(),
            EffectKind::Saturation => self.saturation.is_idle(),
            EffectKind::Chorus => self.chorus.is_idle(),
            EffectKind::Phaser => self.phaser.is_idle(),
            EffectKind::Tremolo => self.tremolo.is_idle(),
            EffectKind::Echo => self.space.as_ref().is_none_or(|space| space.echo_is_idle()),
            EffectKind::Reverb => self
                .space
                .as_ref()
                .is_none_or(|space| space.reverb_is_idle()),
        }
    }

    /// Vrai si le signal passe intact et sans retard.
    pub fn is_transparent(&self) -> bool {
        self.delay.length() == 0 && EffectKind::ALL.iter().all(|kind| self.is_idle(*kind))
    }

    pub fn reset(&mut self) {
        self.gate.reset();
        self.equalizer.reset();
        self.compressor.reset();
        self.saturation.reset();
        self.chorus.reset();
        self.phaser.reset();
        self.tremolo.reset();
        self.delay.clear();
        if let Some(space) = &mut self.space {
            space.reset();
        }
    }

    /// Applique un effet à au plus `INTERNAL_BLOCK` échantillons, tous finis. `key` :
    /// son qui pilote le compresseur ; sans lui, c'est celui de la tranche.
    pub fn apply(
        &mut self,
        kind: EffectKind,
        moment: &Moment,
        key: Option<Key>,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Reduction {
        let mut reduction = Reduction::default();
        match kind {
            EffectKind::Gate => reduction.gate = self.gate.process(left, right),
            EffectKind::Equalizer => self.equalizer.process(left, right),
            EffectKind::Compressor => reduction.compressor = self.compress(key, left, right),
            EffectKind::Saturation => self.saturation.process(left, right),
            EffectKind::Chorus => self.chorus.process(moment, left, right),
            EffectKind::Phaser => self.phaser.process(moment, left, right),
            EffectKind::Tremolo => self.tremolo.process(moment, left, right),
            EffectKind::Echo => {
                if let Some(space) = &mut self.space {
                    space.echo(moment.tempo, left, right);
                }
            }
            EffectKind::Reverb => {
                if let Some(space) = &mut self.space {
                    space.reverb(moment.tempo, left, right);
                }
            }
        }
        reduction
    }

    /// À appeler après tous les effets, une fois par morceau.
    pub fn finish(&mut self, frames: usize) {
        if let Some(space) = &mut self.space
            && !space.is_idle()
        {
            space.finish(frames);
        }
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
    use crate::dsp::sanitize;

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
            for sample in block.iter_mut().chain(&mut right) {
                *sample = sanitize(*sample);
            }
            let moment = Moment {
                tempo: 120.0,
                position: None,
            };
            for kind in EffectKind::ALL {
                effects.apply(kind, &moment, None, block, &mut right);
            }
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
        let mut eq = EqSettings {
            enabled: true,
            ..Default::default()
        };
        let [cut, low, _, mid, notch, _, high, top] = &mut eq.bands;
        cut.hz = 60.0;
        (low.hz, low.db) = (200.0, 6.0);
        (mid.db, mid.q) = (-9.0, 2.0);
        high.db = 4.0;
        (notch.kind, notch.hz, notch.q) = (BandKind::Notch, 5_000.0, 4.0);
        top.hz = 14_000.0;
        let settings = EffectSettings {
            eq,
            ..Default::default()
        };
        for frequency in [30.0, 60.0, 150.0, 1_000.0, 3_000.0, 4_500.0, 11_000.0] {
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
        assert!(eq.response_db(5_000.0, 48_000) < -60.0);
        let mut cut = EqSettings::default();
        cut.bands[0].hz = 100.0;
        assert!((cut.response_db(100.0, 48_000) + 3.0).abs() < 0.05);
        assert!((cut.response_db(50.0, 48_000) + 12.3).abs() < 0.2);
        assert!(EqSettings::default().response_db(20_000.0, 48_000).abs() < 1.0e-3);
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
        boosted.eq.bands[3].db = 12.0;
        boosted.eq.bands[3].hz = 440.0;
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
    fn a_cut_leaps_across_the_range_without_a_thump() {
        let input = sine(220.0, 0.5, 96_000);
        let mut narrow = EffectSettings::default();
        narrow.eq.enabled = true;
        let wide = narrow;
        narrow.eq.bands[0].hz = 400.0;
        narrow.eq.bands[7].hz = 3_200.0;
        let mut middle = wide;
        middle.eq.bands[0].hz = 21.0;
        let mut effects = effects(narrow);
        let mut output = Vec::new();
        for (settings, part) in [narrow, wide, narrow, middle, narrow, middle]
            .into_iter()
            .zip(input.chunks(16_000))
        {
            effects.configure(settings);
            output.extend(run(&mut effects, part));
        }
        assert!(peak_db(&output) < -3.0, "{}", peak_db(&output));
    }

    #[test]
    fn a_band_changes_its_kind_without_a_click() {
        let input = sine(440.0, 0.5, 48_000);
        let mut settings = EffectSettings::default();
        settings.eq.enabled = true;
        settings.eq.bands[3].hz = 440.0;
        settings.eq.bands[3].db = 6.0;
        let mut effects = effects(settings);
        let mut output = run(&mut effects, &input[..12_000]);
        settings.eq.bands[3].kind = BandKind::Notch;
        effects.configure(settings);
        output.extend(run(&mut effects, &input[12_000..30_000]));
        settings.eq.bands[3].enabled = false;
        effects.configure(settings);
        output.extend(run(&mut effects, &input[30_000..]));
        let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(steps.fold(0.0, f32::max) < 0.08);
        assert!((peak_db(&output[6_000..12_000]) - 0.0).abs() < 0.1);
        assert!(peak_db(&output[20_000..30_000]) < -45.0);
        assert!((peak_db(&output[40_000..]) + 6.0).abs() < 0.1);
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
        settings.eq.bands[3].hz = f32::NAN;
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

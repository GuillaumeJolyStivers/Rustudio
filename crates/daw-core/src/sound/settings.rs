//! Réglages d'un son : sources, filtres, mouvements, et liaisons des uns aux autres.
//!
//! Tous les réglages chiffrés sont rangés à la suite, par rang : une liaison peut donc
//! atteindre n'importe lequel, et une fenêtre peut les parcourir.

use crate::trf;
use std::fmt;
use std::sync::OnceLock;

use serde::de::Error;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::extract::{MAX_WAVES, WAVE_POINTS};
use super::table::{TableKind, Warp};

pub const SOURCES: usize = 3;
pub const FILTERS: usize = 2;
pub const ENVELOPES: usize = 4;
pub const LFOS: usize = 4;
pub const OPERATORS: usize = 4;
pub const MAX_LINKS: usize = 32;
/// Voix superposées d'une source.
pub const MAX_VOICES: usize = 8;

/// Façon de répartir une plage sur la course d'un bouton.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    Linear,
    Log,
    /// Puissance : fin près de zéro, qu'il atteint.
    Power(i32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub scale: Scale,
}

/// Comme `clamp`, mais ce qui n'est pas un nombre devient la borne basse.
#[inline]
fn within(value: f32, low: f32, high: f32) -> f32 {
    if value.is_nan() {
        low
    } else {
        value.clamp(low, high)
    }
}

impl Spec {
    /// Valeur pour une course de 0 à 1.
    #[inline]
    pub fn value(&self, course: f32) -> f32 {
        let course = within(course, 0.0, 1.0);
        match self.scale {
            Scale::Linear => self.min + (self.max - self.min) * course,
            Scale::Log => self.min * ((self.max / self.min).ln() * course).exp(),
            Scale::Power(power) => self.min + (self.max - self.min) * course.powi(power),
        }
    }

    /// Course, de 0 à 1, qui donne cette valeur.
    pub fn course(&self, value: f32) -> f32 {
        let value = value.max(self.min).min(self.max);
        match self.scale {
            Scale::Linear => (value - self.min) / (self.max - self.min),
            Scale::Log => (value / self.min).ln() / (self.max / self.min).ln(),
            Scale::Power(power) => {
                ((value - self.min) / (self.max - self.min)).powf(1.0 / power as f32)
            }
        }
    }
}

macro_rules! params {
    ($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $variant:ident $key:literal
        $min:literal .. $max:literal, $default:literal, $scale:expr;)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$about])* $variant),* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            fn key(self) -> &'static str {
                match self { $(Self::$variant => $key),* }
            }

            fn spec(self) -> Spec {
                match self {
                    $(Self::$variant => Spec {
                        min: $min, max: $max, default: $default, scale: $scale,
                    }),*
                }
            }
        }
    };
}

use Scale::{Linear, Log, Power};

params! {
    /// Réglages d'une source. Chaque genre n'en lit qu'une partie.
    SourceParam {
        Level "level" 0.0..1.0, 1.0, Linear;
        Pan "pan" -1.0..1.0, 0.0, Linear;
        /// En demi-tons.
        Pitch "pitch" -60.0..60.0, 0.0, Linear;
        /// En centièmes de demi-ton.
        Fine "fine" -100.0..100.0, 0.0, Linear;
        Voices "voices" 1.0..8.0, 1.0, Linear;
        /// Écart des voix superposées, de chaque côté, en centièmes de demi-ton.
        Spread "spread" 0.0..100.0, 12.0, Linear;
        /// Largeur stéréo.
        Width "width" 0.0..1.0, 0.5, Linear;
        /// Part de hasard dans le départ des ondes.
        Random "random" 0.0..1.0, 1.0, Linear;
        /// Place dans la table d'ondes.
        Position "position" 0.0..1.0, 0.0, Linear;
        Warp "warp" 0.0..1.0, 0.0, Linear;
        PulseWidth "pulse_width" 0.05..0.95, 0.5, Linear;
        /// Modulation par un sinus interne, en radians.
        FmDepth "fm" 0.0..12.0, 0.0, Linear;
        /// Fréquence de ce sinus, par rapport à la note.
        FmRatio "fm_ratio" 0.0..16.0, 2.0, Linear;
        Ratio1 "ratio1" 0.0..16.0, 1.0, Linear;
        Ratio2 "ratio2" 0.0..16.0, 1.0, Linear;
        Ratio3 "ratio3" 0.0..16.0, 1.0, Linear;
        Ratio4 "ratio4" 0.0..16.0, 1.0, Linear;
        Operator1 "operator1" 0.0..1.0, 0.3, Linear;
        Operator2 "operator2" 0.0..1.0, 0.3, Linear;
        Operator3 "operator3" 0.0..1.0, 0.3, Linear;
        Operator4 "operator4" 0.0..1.0, 1.0, Linear;
        /// Retour du premier opérateur sur lui-même.
        Feedback "feedback" 0.0..1.0, 0.0, Linear;
        /// Temps que met la corde à s'éteindre, en secondes.
        Ring "ring" 0.05..20.0, 4.0, Log;
        /// Perte des aigus de la corde à chaque aller-retour.
        Damping "damping" 0.0..1.0, 0.5, Linear;
        /// Dureté de ce qui pince la corde.
        Bright "bright" 0.0..1.0, 0.7, Linear;
        /// Endroit pincé.
        Pluck "pluck" 0.02..0.5, 0.2, Linear;
        /// Début de lecture d'un son enregistré.
        Start "start" 0.0..1.0, 0.0, Linear;
        /// Durée d'un grain, en millisecondes.
        GrainSize "grain_size" 5.0..500.0, 80.0, Log;
        /// Grains par seconde.
        Density "density" 1.0..100.0, 25.0, Log;
        /// Hasard dans la place de chaque grain.
        Scatter "scatter" 0.0..1.0, 0.05, Linear;
        /// Avance des grains dans le son : 1 est la vitesse normale.
        Speed "speed" -2.0..2.0, 1.0, Linear;
        /// Bruit sombre, blanc à 0, ou clair.
        Color "color" -1.0..1.0, 0.0, Linear;
    }
}

params! {
    FilterParam {
        Cutoff "cutoff" 20.0..20_000.0, 20_000.0, Log;
        Resonance "resonance" 0.5..24.0, 0.707, Log;
        Drive "drive" 0.0..1.0, 0.0, Linear;
    }
}

params! {
    /// Durées en millisecondes.
    EnvelopeParam {
        Delay "delay" 0.0..30_000.0, 0.0, Power(3);
        Attack "attack" 0.0..30_000.0, 5.0, Power(3);
        Hold "hold" 0.0..30_000.0, 0.0, Power(3);
        Decay "decay" 0.0..30_000.0, 300.0, Power(3);
        Sustain "sustain" 0.0..1.0, 0.7, Linear;
        Release "release" 0.0..30_000.0, 200.0, Power(3);
        /// De lente au début (-1) à rapide au début (1), en passant par la droite.
        AttackCurve "attack_curve" -1.0..1.0, 0.0, Linear;
        /// Courbe du déclin et de l'extinction.
        Curve "curve" -1.0..1.0, 0.5, Linear;
    }
}

params! {
    LfoParam {
        /// En hertz, s'il ne suit pas le tempo.
        Rate "rate" 0.01..40.0, 2.0, Log;
        Depth "depth" 0.0..1.0, 1.0, Linear;
        /// Attente puis montée, en millisecondes.
        Delay "delay" 0.0..10_000.0, 0.0, Power(3);
        Fade "fade" 0.0..10_000.0, 0.0, Power(3);
        /// Point de départ du cycle.
        Phase "phase" 0.0..1.0, 0.0, Linear;
    }
}

params! {
    GlobalParam {
        Level "level" 0.0..8.0, 0.8, Power(2);
        Pan "pan" -1.0..1.0, 0.0, Linear;
        /// En demi-tons.
        Pitch "pitch" -60.0..60.0, 0.0, Linear;
        /// Part du volume qui dépend de la force de frappe.
        Velocity "velocity" 0.0..1.0, 0.8, Linear;
        /// Durée du glissé d'une note à l'autre, en millisecondes.
        Glide "glide" 0.0..5_000.0, 0.0, Power(3);
        /// Sinus une octave plus bas.
        Sub "sub" 0.0..1.0, 0.0, Linear;
        /// Bruit ajouté aux sources.
        Breath "breath" 0.0..1.0, 0.0, Linear;
        /// Entre les deux filtres, quand ils sont en parallèle.
        Balance "balance" 0.0..1.0, 0.5, Linear;
        /// Résolution ; 16 : intacte.
        Bits "bits" 2.0..16.0, 16.0, Linear;
    }
}

const SOURCE_COUNT: usize = SourceParam::ALL.len();
const FILTER_COUNT: usize = FilterParam::ALL.len();
const ENVELOPE_COUNT: usize = EnvelopeParam::ALL.len();
const LFO_COUNT: usize = LfoParam::ALL.len();
const FILTERS_AT: usize = SOURCES * SOURCE_COUNT;
const ENVELOPES_AT: usize = FILTERS_AT + FILTERS * FILTER_COUNT;
const LFOS_AT: usize = ENVELOPES_AT + ENVELOPES * ENVELOPE_COUNT;
const GLOBALS_AT: usize = LFOS_AT + LFOS * LFO_COUNT;

/// Un réglage chiffré, et le rang de ce qu'il règle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Param {
    Source(u8, SourceParam),
    Filter(u8, FilterParam),
    Envelope(u8, EnvelopeParam),
    Lfo(u8, LfoParam),
    Global(GlobalParam),
}

impl Param {
    pub const COUNT: usize = GLOBALS_AT + GlobalParam::ALL.len();

    pub fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).map(Self::at)
    }

    /// Rang, sous [`Self::COUNT`].
    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::Source(rank, param) => below(rank, SOURCES) * SOURCE_COUNT + param as usize,
            Self::Filter(rank, param) => {
                FILTERS_AT + below(rank, FILTERS) * FILTER_COUNT + param as usize
            }
            Self::Envelope(rank, param) => {
                ENVELOPES_AT + below(rank, ENVELOPES) * ENVELOPE_COUNT + param as usize
            }
            Self::Lfo(rank, param) => LFOS_AT + below(rank, LFOS) * LFO_COUNT + param as usize,
            Self::Global(param) => GLOBALS_AT + param as usize,
        }
    }

    fn at(index: usize) -> Self {
        let split = |from: usize, count: usize| {
            let rank = (index - from) / count;
            (rank as u8, (index - from) % count)
        };
        if index < FILTERS_AT {
            let (rank, param) = split(0, SOURCE_COUNT);
            Self::Source(rank, SourceParam::ALL[param])
        } else if index < ENVELOPES_AT {
            let (rank, param) = split(FILTERS_AT, FILTER_COUNT);
            Self::Filter(rank, FilterParam::ALL[param])
        } else if index < LFOS_AT {
            let (rank, param) = split(ENVELOPES_AT, ENVELOPE_COUNT);
            Self::Envelope(rank, EnvelopeParam::ALL[param])
        } else if index < GLOBALS_AT {
            let (rank, param) = split(LFOS_AT, LFO_COUNT);
            Self::Lfo(rank, LfoParam::ALL[param])
        } else {
            Self::Global(GlobalParam::ALL[index - GLOBALS_AT])
        }
    }

    pub fn spec(self) -> Spec {
        match self {
            Self::Source(_, param) => param.spec(),
            Self::Filter(_, param) => param.spec(),
            Self::Envelope(_, param) => param.spec(),
            Self::Lfo(_, param) => param.spec(),
            Self::Global(param) => param.spec(),
        }
    }

    /// Nom dans un fichier, qui ne doit jamais changer.
    pub fn name(self) -> String {
        match self {
            Self::Source(rank, param) => format!("source{}.{}", rank + 1, param.key()),
            Self::Filter(rank, param) => format!("filter{}.{}", rank + 1, param.key()),
            Self::Envelope(rank, param) => format!("envelope{}.{}", rank + 1, param.key()),
            Self::Lfo(rank, param) => format!("lfo{}.{}", rank + 1, param.key()),
            Self::Global(param) => param.key().to_owned(),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().find(|param| param.name() == name)
    }
}

const fn below(rank: u8, count: usize) -> usize {
    let rank = rank as usize;
    if rank < count { rank } else { count - 1 }
}

impl Serialize for Param {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for Param {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_name(&name).ok_or_else(|| {
            D::Error::custom(trf!("réglage inconnu : {name}", "unknown setting: {name}"))
        })
    }
}

/// Étendue de chaque réglage, par rang. À appeler une première fois hors du thread audio.
pub(super) fn specs() -> &'static [Spec; Param::COUNT] {
    static SPECS: OnceLock<[Spec; Param::COUNT]> = OnceLock::new();
    SPECS.get_or_init(|| std::array::from_fn(|index| Param::at(index).spec()))
}

/// Valeur de chaque réglage.
#[derive(Clone, PartialEq)]
pub struct Values([f32; Param::COUNT]);

impl Default for Values {
    fn default() -> Self {
        Self(std::array::from_fn(|index| specs()[index].default))
    }
}

impl fmt::Debug for Values {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        let changed = self.changed().map(|(param, value)| (param.name(), value));
        formatter.debug_map().entries(changed).finish()
    }
}

impl Values {
    pub fn get(&self, param: Param) -> f32 {
        self.0[param.index()]
    }

    pub(super) fn at_index(&self, index: usize) -> f32 {
        self.0[index]
    }

    /// Ramène la valeur dans la plage du réglage.
    pub fn set(&mut self, param: Param, value: f32) {
        let spec = param.spec();
        self.0[param.index()] = if value.is_finite() {
            value.clamp(spec.min, spec.max)
        } else {
            spec.default
        };
    }

    pub fn get_mut(&mut self, param: Param) -> &mut f32 {
        &mut self.0[param.index()]
    }

    fn changed(&self) -> impl Iterator<Item = (Param, f32)> {
        Param::all()
            .map(|param| (param, self.get(param)))
            .filter(|(param, value)| *value != param.spec().default)
    }
}

/// Seules les valeurs changées sont écrites.
impl Serialize for Values {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (param, value) in self.changed() {
            map.serialize_entry(&param.name(), &value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Values {
    /// Un réglage inconnu, venu d'une version plus récente, est ignoré.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let saved = std::collections::BTreeMap::<String, f32>::deserialize(deserializer)?;
        let mut values = Self::default();
        for param in Param::all() {
            if let Some(value) = saved.get(&param.name()) {
                values.set(param, *value);
            }
        }
        Ok(values)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Shape {
    Sine,
    Triangle,
    #[default]
    Saw,
    /// Largeur réglable ; carré à la moitié.
    Pulse,
    HalfSine,
}

/// Ce que joue une source.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum SourceKind {
    #[default]
    Off,
    Wave(Shape),
    Table {
        table: TableKind,
        warp: Warp,
    },
    /// Quatre opérateurs, reliés selon l'un des huit montages.
    Fm {
        algorithm: u8,
    },
    /// Corde pincée.
    String,
    /// Son enregistré, joué d'un trait ou en grains.
    Sample {
        grains: bool,
        looped: bool,
        /// Touche où il garde sa hauteur.
        root: u8,
    },
    Noise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterKind {
    #[default]
    Off,
    Low12,
    Low24,
    High12,
    High24,
    Band,
    Notch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LfoShape {
    #[default]
    Sine,
    Triangle,
    RampUp,
    RampDown,
    Square,
    /// Une valeur au hasard par cycle.
    Steps,
    /// Le même hasard, en glissant de l'une à l'autre.
    Drift,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LfoSettings {
    pub shape: LfoShape,
    /// Durée d'un cycle, en noires ; sinon, selon la vitesse en hertz.
    pub beats: Option<f32>,
    /// Suit le morceau au lieu de repartir à chaque note.
    pub free: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Play {
    #[default]
    Chords,
    /// Une note à la fois : chaque note relance les enveloppes et glisse.
    Mono,
    /// Une note à la fois : une note liée glisse sans rien relancer.
    Legato,
}

/// Origine d'un mouvement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Motion {
    Envelope(u8),
    Lfo(u8),
    /// Force de frappe.
    Velocity,
    /// Hauteur de la note, 0 au do du milieu.
    Key,
    /// Tiré au sort à chaque note.
    Random,
    /// Molette de modulation.
    Wheel,
    /// Molette de hauteur.
    Bend,
    /// Pression du doigt sur la touche enfoncée.
    Touch,
}

impl Motion {
    pub(super) const COUNT: usize = ENVELOPES + LFOS + 6;

    pub fn all() -> impl Iterator<Item = Self> {
        let envelopes = (0..ENVELOPES as u8).map(Self::Envelope);
        envelopes.chain((0..LFOS as u8).map(Self::Lfo)).chain([
            Self::Velocity,
            Self::Key,
            Self::Random,
            Self::Wheel,
            Self::Bend,
            Self::Touch,
        ])
    }

    pub(super) fn index(self) -> usize {
        const AFTER: usize = ENVELOPES + LFOS;
        match self {
            Self::Envelope(rank) => below(rank, ENVELOPES),
            Self::Lfo(rank) => ENVELOPES + below(rank, LFOS),
            Self::Velocity => AFTER,
            Self::Key => AFTER + 1,
            Self::Random => AFTER + 2,
            Self::Wheel => AFTER + 3,
            Self::Bend => AFTER + 4,
            Self::Touch => AFTER + 5,
        }
    }
}

/// Un mouvement conduit un réglage.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub from: Motion,
    /// Dose le premier mouvement : la molette sur un vibrato, par exemple.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Motion>,
    pub to: Param,
    /// Part de la course du réglage, de -1 à 1.
    pub amount: f32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    pub sources: [SourceKind; SOURCES],
    pub filters: [FilterKind; FILTERS],
    /// Côte à côte plutôt que l'un après l'autre.
    pub parallel: bool,
    /// Enveloppes qui vont à leur terme même si la touche est relâchée. La première
    /// règle le volume.
    pub one_shot: [bool; ENVELOPES],
    pub lfos: [LfoSettings; LFOS],
    pub play: Play,
    pub links: Vec<Link>,
    pub values: Values,
    /// Une période, pour la table dessinée.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drawn: Vec<f32>,
    /// Ondes tirées d'un enregistrement, à la suite ; voir [`super::extract_waves`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub imported: Vec<i16>,
}

/// Points gardés d'une onde dessinée.
const MAX_DRAWN: usize = 2_048;

impl SoundSettings {
    /// Corrige ce qu'un fichier abîmé peut contenir.
    pub fn sanitized(mut self) -> Self {
        for source in &mut self.sources {
            match source {
                SourceKind::Fm { algorithm } => *algorithm = (*algorithm).min(7),
                SourceKind::Sample { root, .. } => *root = (*root).min(crate::synth::MAX_PITCH),
                _ => {}
            }
        }
        for lfo in &mut self.lfos {
            let usable = |beats: &f32| beats.is_finite() && *beats > 0.0;
            lfo.beats = lfo
                .beats
                .filter(usable)
                .map(|beats| beats.clamp(1.0 / 64.0, 256.0));
        }
        self.links.truncate(MAX_LINKS);
        for link in &mut self.links {
            link.amount = within(link.amount, -1.0, 1.0);
        }
        self.drawn.truncate(MAX_DRAWN);
        for point in &mut self.drawn {
            *point = within(*point, -1.0, 1.0);
        }
        let waves = (self.imported.len() / WAVE_POINTS).min(MAX_WAVES);
        self.imported.truncate(waves * WAVE_POINTS);
        self
    }

    /// Ondes que l'utilisateur a fournies pour cette table.
    pub(super) fn points(&self, table: TableKind) -> Vec<f32> {
        match table {
            TableKind::Drawn => self.drawn.clone(),
            TableKind::Imported => {
                let points = self.imported.iter();
                points.map(|point| f32::from(*point) / 32_767.0).collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn get(&self, param: Param) -> f32 {
        self.values.get(param)
    }

    pub fn set(&mut self, param: Param, value: f32) {
        self.values.set(param, value);
    }

    /// Relie un mouvement à un réglage, pour un écart donné dans l'unité du réglage à
    /// partir de sa valeur.
    pub fn link(&mut self, from: Motion, to: Param, change: f32) {
        let (spec, value) = (to.spec(), self.get(to));
        self.links.push(Link {
            from,
            via: None,
            to,
            amount: spec.course(value + change) - spec.course(value),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_param_has_its_rank_and_its_name() {
        let mut names = std::collections::BTreeSet::new();
        for (index, param) in Param::all().enumerate() {
            assert_eq!(param.index(), index);
            assert_eq!(Param::from_name(&param.name()), Some(param));
            assert!(names.insert(param.name()));
            let spec = param.spec();
            assert!((spec.min..=spec.max).contains(&spec.default), "{param:?}");
            for value in [spec.min, spec.default, spec.max] {
                let back = spec.value(spec.course(value));
                let error = (back - value).abs();
                assert!(
                    error <= 1.0e-4 * spec.max.abs(),
                    "{param:?} : {value}, {back}"
                );
            }
        }
        assert_eq!(names.len(), Param::COUNT);
    }

    #[test]
    fn a_sound_survives_its_file() {
        let mut sound = SoundSettings::default();
        sound.sources[1] = SourceKind::Table {
            table: TableKind::Formant,
            warp: Warp::Fold,
        };
        sound.set(Param::Filter(1, FilterParam::Cutoff), 440.0);
        sound.link(
            Motion::Lfo(2),
            Param::Source(0, SourceParam::Position),
            0.25,
        );
        sound.links[0].via = Some(Motion::Wheel);
        let text = serde_json::to_string(&sound).unwrap();
        assert!(!text.contains("envelope3.attack"), "{text}");
        assert_eq!(serde_json::from_str::<SoundSettings>(&text).unwrap(), sound);
    }

    #[test]
    fn a_damaged_sound_is_repaired() {
        let text = r#"{"sources":[{"Fm":{"algorithm":99}},"Off","Off"],
            "lfos":[{"beats":-3.0},{},{},{}],
            "imported":[POINTS],
            "values":{"level":1e9,"demain":3.0,"filter1.cutoff":1.0}}"#;
        let text = text.replace("POINTS", &vec!["7"; 700].join(","));
        let sound = serde_json::from_str::<SoundSettings>(&text).unwrap();
        let sound = sound.sanitized();
        assert_eq!(sound.sources[0], SourceKind::Fm { algorithm: 7 });
        assert_eq!(sound.lfos[0].beats, None);
        assert_eq!(sound.imported.len(), 512);
        assert_eq!(sound.get(Param::Global(GlobalParam::Level)), 8.0);
        assert_eq!(sound.get(Param::Filter(0, FilterParam::Cutoff)), 20.0);
    }
}

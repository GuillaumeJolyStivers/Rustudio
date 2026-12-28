//! Égaliseur à huit bandes. Chaque bande est un filtre du second ordre.

use serde::{Deserialize, Serialize};

use crate::dsp::{Smoother, gain_to_db};
use crate::effects::FREQUENCY_RANGE;

pub const BANDS: usize = 8;

/// Lissage des réglages.
const GLIDE_SECONDS: f32 = 0.02;
/// Pas du lissage. Fixe : le son ne dépend pas de la taille des blocs.
const GLIDE_FRAMES: usize = 32;
/// Pente des plateaux et des coupures : sans bosse à la fréquence choisie.
const FLAT_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BandKind {
    LowCut,
    LowShelf,
    Bell,
    Notch,
    HighShelf,
    HighCut,
}

impl BandKind {
    pub const ALL: [Self; 6] = [
        Self::LowCut,
        Self::LowShelf,
        Self::Bell,
        Self::Notch,
        Self::HighShelf,
        Self::HighCut,
    ];

    /// Faux pour les filtres qui coupent sans dosage.
    pub fn has_gain(self) -> bool {
        matches!(self, Self::LowShelf | Self::Bell | Self::HighShelf)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub enabled: bool,
    pub kind: BandKind,
    /// Au bout de la plage, une coupure ne retire rien.
    pub hz: f32,
    pub db: f32,
    pub q: f32,
}

impl EqBand {
    const fn new(kind: BandKind, hz: f32, q: f32) -> Self {
        Self {
            enabled: true,
            kind,
            hz,
            db: 0.0,
            q,
        }
    }

    /// Réglages sous une forme qui se lisse bien : fréquence et Q en logarithme.
    fn shape(&self) -> Shape {
        // Levé, un coupe-bas reste sous tout ce qui est audible, comme dans les premières
        // versions.
        let hz = if self.is_lifted() { 0.1 } else { self.hz };
        [hz.ln(), self.db, self.q.ln()]
    }

    /// Vrai pour un coupe-bas au bout de sa plage.
    fn is_lifted(&self) -> bool {
        self.kind == BandKind::LowCut && self.hz <= *FREQUENCY_RANGE.start()
    }

    fn is_open(&self) -> bool {
        self.enabled && !(self.kind == BandKind::HighCut && self.hz >= *FREQUENCY_RANGE.end())
    }

    /// Une bande ne passe d'une nature à l'autre qu'éteinte.
    fn nature(&self) -> (BandKind, bool) {
        (self.kind, self.is_lifted())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedEq")]
pub struct EqSettings {
    pub enabled: bool,
    pub bands: [EqBand; BANDS],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bands: [
                EqBand::new(BandKind::LowCut, *FREQUENCY_RANGE.start(), FLAT_Q),
                EqBand::new(BandKind::LowShelf, 120.0, FLAT_Q),
                EqBand::new(BandKind::Bell, 300.0, 1.0),
                EqBand::new(BandKind::Bell, 1_000.0, 1.0),
                EqBand::new(BandKind::Bell, 2_500.0, 1.0),
                EqBand::new(BandKind::Bell, 5_000.0, 1.0),
                EqBand::new(BandKind::HighShelf, 8_000.0, FLAT_Q),
                EqBand::new(BandKind::HighCut, *FREQUENCY_RANGE.end(), FLAT_Q),
            ],
        }
    }
}

/// Bandes qui tiennent le rôle des quatre réglages d'avant la version 0.6.
pub(crate) const OLD_LOW_CUT: usize = 0;
pub(crate) const OLD_LOW: usize = 1;
pub(crate) const OLD_MID: usize = 3;
pub(crate) const OLD_HIGH: usize = 6;

/// Forme sur disque, celle d'avant la version 0.6 comprise.
#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedEq {
    enabled: bool,
    bands: Option<Vec<EqBand>>,
    low_cut_hz: Option<f32>,
    low_hz: Option<f32>,
    low_db: Option<f32>,
    mid_hz: Option<f32>,
    mid_db: Option<f32>,
    mid_q: Option<f32>,
    high_hz: Option<f32>,
    high_db: Option<f32>,
}

impl From<SavedEq> for EqSettings {
    fn from(saved: SavedEq) -> Self {
        let mut settings = Self {
            enabled: saved.enabled,
            ..Self::default()
        };
        let bands = &mut settings.bands;
        for (band, known) in bands.iter_mut().zip(saved.bands.into_iter().flatten()) {
            *band = known;
        }
        for (value, band) in [
            (saved.low_cut_hz, OLD_LOW_CUT),
            (saved.low_hz, OLD_LOW),
            (saved.mid_hz, OLD_MID),
            (saved.high_hz, OLD_HIGH),
        ] {
            bands[band].hz = value.unwrap_or(bands[band].hz);
        }
        for (value, band) in [
            (saved.low_db, OLD_LOW),
            (saved.mid_db, OLD_MID),
            (saved.high_db, OLD_HIGH),
        ] {
            bands[band].db = value.unwrap_or(bands[band].db);
        }
        bands[OLD_MID].q = saved.mid_q.unwrap_or(bands[OLD_MID].q);
        settings
    }
}

impl EqSettings {
    /// Effet de l'égaliseur à `frequency`, en dB, pour le dessin de sa courbe.
    pub fn response_db(&self, frequency: f32, sample_rate: u32) -> f32 {
        let rate = f64::from(sample_rate);
        let angle = std::f64::consts::TAU * f64::from(frequency) / rate;
        let open = self.bands.iter().filter(|band| band.is_open());
        let gain: f64 = open
            .map(|band| Coefficients::design(band.kind, &band.shape(), rate).magnitude(angle))
            .product();
        gain_to_db(gain as f32)
    }
}

/// Fréquence et Q en logarithme, gain en dB au milieu.
type Shape = [f32; 3];

/// Filtre du second ordre à variables d'état (formules d'Andrew Simper). Il a la même
/// réponse que la forme directe, mais sa mémoire reste bornée quand la fréquence saute :
/// la forme directe y ajoutait une bosse de grave bien plus forte que le son.
#[derive(Debug, Clone, Copy)]
struct Coefficients {
    a: [f64; 3],
    /// Parts de l'entrée, de la bande et du grave dans la sortie.
    mix: [f64; 3],
    /// Fréquence réduite et amortissement, pour le dessin.
    shape: [f64; 2],
}

impl Coefficients {
    fn design(kind: BandKind, shape: &Shape, rate: f64) -> Self {
        let [hz, db, q] = shape.map(f64::from);
        let angle = std::f64::consts::PI * hz.exp().min(rate * 0.45) / rate;
        let (tan, damping) = (angle.tan(), (-q).exp());
        let gain = 10.0_f64.powf(db / 40.0);
        let (g, k, mix) = match kind {
            BandKind::LowCut => (tan, damping, [1.0, -damping, -1.0]),
            BandKind::HighCut => (tan, damping, [0.0, 0.0, 1.0]),
            BandKind::Notch => (tan, damping, [1.0, -damping, 0.0]),
            BandKind::Bell => {
                let k = damping / gain;
                (tan, k, [1.0, k * (gain * gain - 1.0), 0.0])
            }
            BandKind::LowShelf => (
                tan / gain.sqrt(),
                damping,
                [1.0, damping * (gain - 1.0), gain * gain - 1.0],
            ),
            BandKind::HighShelf => (
                tan * gain.sqrt(),
                damping,
                [
                    gain * gain,
                    damping * (1.0 - gain) * gain,
                    1.0 - gain * gain,
                ],
            ),
        };
        let first = 1.0 / (1.0 + g * (g + k));
        Self {
            a: [first, g * first, g * g * first],
            mix,
            shape: [g, k],
        }
    }

    /// `angle` : fréquence, en radians par échantillon.
    fn magnitude(&self, angle: f64) -> f64 {
        let [g, k] = self.shape;
        let [input, band, low] = self.mix;
        // Le filtre analogique dont celui-ci est l'image, à la fréquence réduite `w`.
        let w = (angle / 2.0).tan() / g;
        let real = 1.0 - w * w;
        let top = (input * real + low).hypot((input * k + band) * w);
        top / real.hypot(k * w)
    }

    fn run(&self, state: &mut [f64; 2], input: f64) -> f64 {
        let rest = input - state[1];
        let band = self.a[0] * state[0] + self.a[1] * rest;
        let low = state[1] + self.a[1] * state[0] + self.a[2] * rest;
        *state = [2.0 * band - state[0], 2.0 * low - state[1]];
        self.mix[0] * input + self.mix[1] * band + self.mix[2] * low
    }
}

struct Band {
    /// Nature en service.
    nature: (BandKind, bool),
    wanted: EqBand,
    current: Shape,
    target: Shape,
    filter: Coefficients,
    /// Par canal. En f64 : un f32 bruite les filtres graves.
    states: [[f64; 2]; 2],
    /// Dosage, pour allumer la bande ou changer son type sans clic.
    weight: Smoother,
    /// Sans effet sur le son : inutile de la calculer.
    asleep: bool,
}

impl Band {
    fn new(settings: EqBand, rate: f32) -> Self {
        let shape = settings.shape();
        let weight = if settings.is_open() { 1.0 } else { 0.0 };
        Self {
            nature: settings.nature(),
            wanted: settings,
            current: shape,
            target: shape,
            filter: Coefficients::design(settings.kind, &shape, f64::from(rate)),
            states: Default::default(),
            weight: Smoother::new(weight, GLIDE_SECONDS / 2.0, rate),
            asleep: false,
        }
    }

    fn configure(&mut self, settings: &EqBand) {
        if self.wanted == *settings {
            return;
        }
        self.wanted = *settings;
        self.target = settings.shape();
        self.asleep = false;
        self.aim();
    }

    fn aim(&mut self) {
        let heard = self.wanted.is_open() && self.nature == self.wanted.nature();
        self.weight.set_target(if heard { 1.0 } else { 0.0 });
    }

    fn adopt(&mut self, rate: f64) {
        self.states = Default::default();
        if self.nature != self.wanted.nature() || self.current != self.target {
            self.nature = self.wanted.nature();
            self.current = self.target;
            self.filter = Coefficients::design(self.nature.0, &self.current, rate);
        }
        self.aim();
    }

    fn reset(&mut self, rate: f64) {
        self.adopt(rate);
        self.weight.snap();
        self.asleep = false;
    }

    fn glide(&mut self, step: f32, rate: f64) {
        if self.weight.is_at(0.0) {
            self.adopt(rate);
            self.asleep = !self.wanted.is_open();
            return;
        }
        if self.nature != self.wanted.nature() {
            return;
        }
        if self.current != self.target {
            for (current, target) in self.current.iter_mut().zip(self.target) {
                *current += (target - *current) * step;
                if (target - *current).abs() < 1.0e-3 {
                    *current = target;
                }
            }
            self.filter = Coefficients::design(self.nature.0, &self.current, rate);
        } else if self.nature.0.has_gain() && self.current[1] == 0.0 {
            // À 0 dB, le son passe tel quel : au réveil, le filtre peut repartir de zéro.
            self.asleep = self.weight.is_at(1.0);
            if self.asleep {
                self.states = Default::default();
            }
        }
    }

    fn process(&mut self, samples: &mut [f64; 2]) {
        let weight = f64::from(self.weight.next_value());
        for (sample, state) in samples.iter_mut().zip(&mut self.states) {
            let input = *sample;
            let output = self.filter.run(state, input);
            *sample = if weight == 1.0 {
                output
            } else {
                input + (output - input) * weight
            };
        }
    }
}

pub(crate) struct Equalizer {
    rate: f64,
    /// Part du chemin parcourue à chaque pas du lissage.
    step: f32,
    bands: [Band; BANDS],
    /// Dosage de l'effet, pour l'activer sans clic.
    mix: Smoother,
    enabled: bool,
    /// Échantillons avant le prochain pas du lissage.
    until_glide: usize,
}

impl Equalizer {
    pub fn new(rate: f32) -> Self {
        Self {
            rate: f64::from(rate),
            step: 1.0 - (-(GLIDE_FRAMES as f32) / (GLIDE_SECONDS * rate)).exp(),
            bands: EqSettings::default()
                .bands
                .map(|band| Band::new(band, rate)),
            mix: Smoother::new(0.0, GLIDE_SECONDS / 2.0, rate),
            enabled: false,
            until_glide: 0,
        }
    }

    pub fn configure(&mut self, settings: &EqSettings) {
        for (band, settings) in self.bands.iter_mut().zip(&settings.bands) {
            band.configure(settings);
        }
        self.enabled = settings.enabled;
        self.mix
            .set_target(if settings.enabled { 1.0 } else { 0.0 });
    }

    pub fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    /// Oublie le passé et prend les réglages demandés sans transition.
    pub fn reset(&mut self) {
        self.until_glide = 0;
        self.mix.snap();
        for band in &mut self.bands {
            band.reset(self.rate);
        }
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            self.reset();
            return;
        }
        for (left, right) in left.iter_mut().zip(right) {
            if self.until_glide == 0 {
                for band in &mut self.bands {
                    if !band.asleep {
                        band.glide(self.step, self.rate);
                    }
                }
                self.until_glide = GLIDE_FRAMES;
            }
            self.until_glide -= 1;
            let mix = self.mix.next_value();
            let mut wet = [f64::from(*left), f64::from(*right)];
            for band in &mut self.bands {
                if !band.asleep {
                    band.process(&mut wet);
                }
            }
            *left += (wet[0] as f32 - *left) * mix;
            *right += (wet[1] as f32 - *right) * mix;
        }
    }
}

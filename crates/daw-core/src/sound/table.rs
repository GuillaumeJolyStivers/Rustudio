//! Tables d'ondes : quelques ondes d'une période, entre lesquelles une source glisse.
//!
//! Chaque onde existe en plusieurs versions, de moins en moins riches vers l'aigu : aucune
//! harmonique ne dépasse ce que la fréquence d'échantillonnage peut porter. Tout est
//! calculé hors du thread audio, qui ne fait que lire.

use std::f32::consts::TAU;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use realfft::RealFftPlanner;
use realfft::num_complex::Complex32;
use serde::{Deserialize, Serialize};

use super::extract::WAVE_POINTS;
use super::settings::Shape;

/// Points d'une onde avant analyse.
const POINTS: usize = 2_048;
/// Harmoniques gardées dans chaque version : une demi-octave les sépare.
const HARMONICS: [usize; 18] = [
    512, 362, 256, 181, 128, 90, 64, 45, 32, 22, 16, 11, 8, 5, 4, 3, 2, 1,
];
const SMALLEST: usize = 256;
/// Une déformation est calculée d'avance à plusieurs doses, entre lesquelles on glisse.
/// Harmoniques qui fixent la crête d'une table.
const HEARD: usize = 96;
/// Doses calculées d'avance : tous les dixièmes tombent juste.
const WARP_STEPS: usize = 11;
/// Tables gardées en mémoire pour les réglages suivants.
const KEPT: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TableKind {
    #[default]
    Analog,
    Harmonics,
    Formant,
    PulseWidth,
    Metal,
    Digital,
    Sweep,
    Organ,
    Odd,
    Bell,
    Sync,
    Growl,
    Resonance,
    /// Onde dessinée par l'utilisateur.
    Drawn,
    /// Ondes tirées d'un enregistrement.
    Imported,
}

impl TableKind {
    pub const ALL: [Self; 15] = [
        Self::Analog,
        Self::Harmonics,
        Self::Formant,
        Self::PulseWidth,
        Self::Metal,
        Self::Digital,
        Self::Sweep,
        Self::Organ,
        Self::Odd,
        Self::Bell,
        Self::Sync,
        Self::Growl,
        Self::Resonance,
        Self::Drawn,
        Self::Imported,
    ];
}

/// Déformation d'une onde.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Warp {
    #[default]
    None,
    /// Période raccourcie, puis reprise au début.
    Sync,
    /// Onde amplifiée et repliée sur elle-même.
    Fold,
    /// Période tordue.
    Bend,
}

#[derive(Debug, Clone, PartialEq)]
enum Key {
    Shapes,
    Table(TableKind, Warp, Vec<u32>),
}

/// Version d'une table pour une étendue de notes.
#[derive(Debug)]
struct Level {
    harmonics: usize,
    /// Points d'une onde, en puissance de deux.
    bits: u32,
    /// Ondes à la suite, chacune suivie de son premier point.
    points: Vec<f32>,
}

#[derive(Debug)]
pub(crate) struct Table {
    key: Key,
    pub frames: usize,
    /// Doses de déformation ; 1 : aucune.
    pub warps: usize,
    levels: Vec<Level>,
}

/// Vue d'une seule onde.
#[derive(Clone, Copy)]
pub(crate) struct Wave<'a> {
    points: &'a [f32],
    bits: u32,
}

impl Wave<'_> {
    /// Valeur à cette phase, un tour valant 2^32.
    #[inline(always)]
    pub fn read(&self, phase: u32) -> f32 {
        let place = (phase >> (32 - self.bits)) as usize;
        let part = (phase << self.bits) as f32 * (1.0 / 4_294_967_296.0);
        let (a, b) = (self.points[place], self.points[place + 1]);
        a + (b - a) * part
    }
}

impl Table {
    /// Sinus, triangle, dents de scie et demi-sinus. Une impulsion est l'écart entre
    /// deux dents de scie décalées.
    pub fn shapes() -> Arc<Self> {
        Self::cached(Key::Shapes)
    }

    pub fn shape_frame(shape: Shape) -> usize {
        match shape {
            Shape::Sine => 0,
            Shape::Triangle => 1,
            Shape::Saw | Shape::Pulse => 2,
            Shape::HalfSine => 3,
        }
    }

    /// `points` : onde dessinée, ou ondes tirées d'un enregistrement ; vide pour une table
    /// intégrée.
    pub fn new(kind: TableKind, warp: Warp, points: &[f32]) -> Arc<Self> {
        let points = points.iter().map(|point| point.to_bits()).collect();
        Self::cached(Key::Table(kind, warp, points))
    }

    /// Reprend une table déjà calculée : un son change bien plus souvent de réglage que
    /// de table. Jamais appelé par le thread audio.
    fn cached(key: Key) -> Arc<Self> {
        static TABLES: OnceLock<Mutex<Vec<Arc<Table>>>> = OnceLock::new();
        let tables = TABLES.get_or_init(Mutex::default);
        let lock = || tables.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(table) = lock().iter().find(|table| table.key == key) {
            return Arc::clone(table);
        }
        let table = Arc::new(Self::build(key));
        let mut tables = lock();
        while tables.len() >= KEPT {
            let Some(unused) = tables.iter().position(|t| Arc::strong_count(t) == 1) else {
                break;
            };
            tables.remove(unused);
        }
        tables.push(Arc::clone(&table));
        table
    }

    fn build(key: Key) -> Self {
        let (frames, warps) = match &key {
            Key::Shapes => {
                let half_sine = |x: f32| sine(x).max(0.0);
                (
                    vec![make(sine), make(triangle), make(saw), make(half_sine)],
                    1,
                )
            }
            Key::Table(kind, warp, drawn) => {
                let drawn: Vec<_> = drawn.iter().map(|bits| f32::from_bits(*bits)).collect();
                let frames = frames(*kind, &drawn);
                if *warp == Warp::None {
                    (frames, 1)
                } else {
                    let doses = (0..WARP_STEPS).map(|step| step as f32 / (WARP_STEPS - 1) as f32);
                    let doses = doses.flat_map(|dose| {
                        let frames = frames.iter();
                        frames.map(move |frame| warped(frame, *warp, dose))
                    });
                    (doses.collect(), WARP_STEPS)
                }
            }
        };
        let mut planner = RealFftPlanner::<f32>::new();
        let analysis = planner.plan_fft_forward(POINTS);
        let mut levels: Vec<_> = HARMONICS
            .iter()
            .map(|harmonics| {
                let points = (harmonics * 8).next_power_of_two().clamp(SMALLEST, POINTS);
                Level {
                    harmonics: *harmonics,
                    bits: points.trailing_zeros(),
                    points: Vec::with_capacity(frames.len() * (points + 1)),
                }
            })
            .collect();
        let shapes = key == Key::Shapes;
        for frame in &frames {
            let mut spectrum = analysis.make_output_vec();
            // Les longueurs viennent du plan lui-même : aucun échec possible.
            let _ = analysis.process(&mut frame.clone(), &mut spectrum);
            // Une onde sans ses harmoniques les plus aigus dépasse à ses arêtes : les tables
            // gardent leur crête à 1 telles qu'on les entend.
            let gain = if shapes {
                1.0
            } else {
                let whole = planner.plan_fft_inverse(POINTS);
                let mut kept = whole.make_input_vec();
                kept[1..=HEARD].copy_from_slice(&spectrum[1..=HEARD]);
                let mut wave = whole.make_output_vec();
                let _ = whole.process(&mut kept, &mut wave);
                let peak = wave.iter().fold(0.0_f32, |peak, v| peak.max(v.abs()));
                POINTS as f32 / peak.max(1.0)
            };
            for level in &mut levels {
                let synthesis = planner.plan_fft_inverse(1 << level.bits);
                let mut kept = synthesis.make_input_vec();
                for (kept, bin) in kept[1..=level.harmonics].iter_mut().zip(&spectrum[1..]) {
                    *kept = bin * gain / POINTS as f32;
                }
                if let Some(last) = kept.last_mut() {
                    *last = Complex32::new(last.re, 0.0);
                }
                let mut wave = synthesis.make_output_vec();
                let _ = synthesis.process(&mut kept, &mut wave);
                level.points.extend(&wave);
                level.points.push(wave[0]);
            }
        }
        Self {
            key,
            frames: frames.len() / warps,
            warps,
            levels,
        }
    }

    /// Version la plus riche dont rien ne dépasse la moitié de la fréquence
    /// d'échantillonnage, pour un pas en tours par échantillon.
    #[inline]
    pub fn level(&self, step: f32) -> usize {
        let fits = |level: &Level| level.harmonics as f32 * step <= 0.5;
        let last = self.levels.len() - 1;
        self.levels.iter().position(fits).unwrap_or(last)
    }

    #[inline]
    pub fn wave(&self, level: usize, frame: usize, warp: usize) -> Wave<'_> {
        let level = &self.levels[level];
        let length = (1 << level.bits) + 1;
        let start = (warp * self.frames + frame) * length;
        Wave {
            points: &level.points[start..start + length],
            bits: level.bits,
        }
    }
}

fn make(wave: impl Fn(f32) -> f32) -> Vec<f32> {
    (0..POINTS)
        .map(|index| wave(index as f32 / POINTS as f32))
        .collect()
}

/// Sans composante continue, crête à 1.
fn normalized(mut wave: Vec<f32>) -> Vec<f32> {
    let mean = wave.iter().sum::<f32>() / wave.len() as f32;
    wave.iter_mut().for_each(|value| *value -= mean);
    let peak = wave
        .iter()
        .fold(1.0e-9_f32, |peak, value| peak.max(value.abs()));
    wave.iter_mut().for_each(|value| *value /= peak);
    wave
}

fn sine(x: f32) -> f32 {
    (TAU * x).sin()
}

fn triangle(x: f32) -> f32 {
    1.0 - 4.0 * ((x + 0.25).fract() - 0.5).abs()
}

fn saw(x: f32) -> f32 {
    2.0 * (x + 0.5).fract() - 1.0
}

fn pulse(width: f32) -> impl Fn(f32) -> f32 {
    move |x| if x < width { 1.0 } else { -1.0 }
}

/// Onde faite d'harmoniques en sinus, dont voici les amplitudes.
fn from_harmonics(count: usize, amplitude: impl Fn(f32) -> f32) -> Vec<f32> {
    let amplitudes: Vec<_> = (1..=count).map(|rank| amplitude(rank as f32)).collect();
    make(|x| {
        let harmonics = amplitudes.iter().enumerate();
        harmonics
            .filter(|(_, amplitude)| **amplitude != 0.0)
            .map(|(index, amplitude)| amplitude * sine(x * (index + 1) as f32))
            .sum()
    })
}

/// Ondes d'une table, reprises de l'éditeur de sons de Piano Rythme.
fn frames(kind: TableKind, drawn: &[f32]) -> Vec<Vec<f32>> {
    let frames: Vec<Vec<f32>> = match kind {
        TableKind::Analog => vec![
            make(sine),
            make(triangle),
            make(|x| (triangle(x) + saw(x)) / 2.0),
            make(saw),
            make(|x| (saw(x) + pulse(0.5)(x)) / 2.0),
            make(pulse(0.5)),
            make(pulse(0.3)),
            make(pulse(0.15)),
        ],
        TableKind::Harmonics => [1, 2, 3, 5, 8, 13, 21, 34]
            .map(|count| from_harmonics(count, |rank| 1.0 / rank))
            .into(),
        TableKind::PulseWidth => [0.5, 0.42, 0.34, 0.27, 0.2, 0.14, 0.09, 0.05]
            .map(|width| make(pulse(width)))
            .into(),
        TableKind::Metal => [0.0, 0.6, 1.2, 1.9, 2.6, 3.4, 4.3, 5.3]
            .map(|depth| make(|x| (TAU * x + depth * sine(3.0 * x)).sin()))
            .into(),
        TableKind::Digital => [64.0, 12.0, 8.0, 6.0, 4.0, 3.0, 2.0]
            .map(|steps| make(|x| (sine(x) * steps).round() / steps))
            .into_iter()
            .chain([make(|x| {
                let square = if (3.0 * x).fract() < 0.5 { 0.5 } else { -0.5 };
                square + (sine(x) * 2.0).round() / 4.0
            })])
            .collect(),
        TableKind::Sweep => [2.0, 4.0, 7.0, 11.0, 17.0, 26.0, 40.0, 60.0]
            .map(|last: f32| from_harmonics(last as usize, |rank| (-rank / last).exp() / rank))
            .into(),
        TableKind::Formant => [
            (800.0, 1_200.0),
            (600.0, 1_750.0),
            (400.0, 2_100.0),
            (280.0, 2_300.0),
            (280.0, 1_700.0),
            (320.0, 750.0),
            (450.0, 850.0),
            (650.0, 1_050.0),
        ]
        .map(|(first, second)| {
            // Deux résonances sur les harmoniques d'une voix à 220 Hz.
            from_harmonics(50, |rank| {
                let bump =
                    |center: f32, width: f32| (-((rank * 220.0 - center) / width).powi(2)).exp();
                (0.15 + bump(first, 120.0) + 0.7 * bump(second, 180.0)) / rank.sqrt()
            })
        })
        .into(),
        TableKind::Organ => organ(),
        TableKind::Odd => [1, 2, 3, 4, 6, 9, 14, 22]
            .map(|count| {
                from_harmonics(2 * count, |rank| {
                    if rank as usize % 2 == 1 {
                        1.0 / rank
                    } else {
                        0.0
                    }
                })
            })
            .into(),
        TableKind::Bell => (0..8)
            .map(|step| {
                let amount = step as f32 / 7.0;
                make(|x| {
                    let partial = |rank: f32, shift: f32| (TAU * rank * x + shift).sin();
                    sine(x)
                        + amount
                            * (0.6 * partial(2.0, 0.5)
                                + 0.5 * partial(3.0, 0.0)
                                + 0.4 * partial(5.0, 0.0)
                                + 0.3 * partial(7.0, 1.0)
                                + 0.25 * partial(9.0, 0.0))
                })
            })
            .collect(),
        TableKind::Sync => [1.0, 1.4, 1.8, 2.3, 2.9, 3.6, 4.5, 5.6]
            .map(|ratio| make(|x| 2.0 * (x * ratio).fract() - 1.0))
            .into(),
        TableKind::Growl => [0.0, 0.8, 1.6, 2.5, 3.5, 4.6, 5.8, 7.2]
            .map(|depth| make(|x| (TAU * x + depth * sine(x) + depth / 3.0 * sine(2.0 * x)).sin()))
            .into(),
        TableKind::Resonance => [2.0, 3.0, 4.0, 6.0, 8.0, 10.0, 13.0, 16.0]
            .map(|peak: f32| {
                from_harmonics(40, |rank| {
                    (1.0 + 6.0 * (-((rank - peak) / 1.2).powi(2)).exp()) / rank
                })
            })
            .into(),
        TableKind::Drawn => from_drawing(drawn),
        TableKind::Imported => from_recording(drawn),
    };
    frames.into_iter().map(normalized).collect()
}

/// Registrations d'orgue. Rapports des tirettes : 16', 8', 5 1/3', 4', 2 2/3', 2',
/// 1 3/5', 1 1/3' et 1'. La période est celle du jeu de 16 pieds.
fn organ() -> Vec<Vec<f32>> {
    const RATIOS: [f32; 9] = [1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0, 12.0, 16.0];
    [
        [0, 8, 0, 0, 0, 0, 0, 0, 0],
        [8, 8, 0, 0, 0, 0, 0, 0, 0],
        [8, 8, 8, 0, 0, 0, 0, 0, 0],
        [8, 8, 6, 8, 0, 0, 0, 0, 0],
        [6, 8, 8, 6, 6, 0, 0, 0, 0],
        [8, 8, 8, 8, 6, 6, 0, 0, 0],
        [8, 6, 8, 6, 8, 6, 4, 4, 0],
        [8, 8, 8, 8, 8, 8, 8, 8, 8],
    ]
    .map(|drawbars: [u8; 9]| {
        make(|x| {
            let bars = drawbars.iter().zip(RATIOS);
            bars.map(|(level, ratio)| f32::from(*level) / 8.0 * sine(ratio * x))
                .sum()
        })
    })
    .into()
}

/// Du sinus qui lui ressemble à l'onde telle quelle. Vide : un sinus.
fn from_drawing(drawn: &[f32]) -> Vec<Vec<f32>> {
    let raw = if drawn.is_empty() {
        make(sine)
    } else {
        make(|x| {
            let place = x * drawn.len() as f32;
            let index = place as usize % drawn.len();
            let next = drawn[(index + 1) % drawn.len()];
            drawn[index] + (next - drawn[index]) * place.fract()
        })
    };
    let mut planner = RealFftPlanner::<f32>::new();
    let analysis = planner.plan_fft_forward(POINTS);
    let synthesis = planner.plan_fft_inverse(POINTS);
    let mut spectrum = analysis.make_output_vec();
    let _ = analysis.process(&mut raw.clone(), &mut spectrum);
    [1, 2, 3, 5, 8, 14, 24, 64]
        .map(|count| {
            let mut kept = synthesis.make_input_vec();
            kept[1..=count].copy_from_slice(&spectrum[1..=count]);
            let mut wave = synthesis.make_output_vec();
            let _ = synthesis.process(&mut kept, &mut wave);
            wave
        })
        .into()
}

/// Ondes de [`WAVE_POINTS`] points, l'une après l'autre. Une seule s'ouvre harmonique
/// par harmonique, comme un dessin.
fn from_recording(points: &[f32]) -> Vec<Vec<f32>> {
    if points.len() < 2 * WAVE_POINTS {
        return from_drawing(points);
    }
    let mut planner = RealFftPlanner::<f32>::new();
    let analysis = planner.plan_fft_forward(WAVE_POINTS);
    let synthesis = planner.plan_fft_inverse(POINTS);
    let waves = points.as_chunks::<WAVE_POINTS>().0.iter().map(|wave| {
        let mut spectrum = analysis.make_output_vec();
        let _ = analysis.process(&mut wave.to_vec(), &mut spectrum);
        let mut kept = synthesis.make_input_vec();
        let last = WAVE_POINTS / 2;
        kept[1..last].copy_from_slice(&spectrum[1..last]);
        let mut wave = synthesis.make_output_vec();
        let _ = synthesis.process(&mut kept, &mut wave);
        wave
    });
    waves.collect()
}

fn warped(frame: &[f32], warp: Warp, dose: f32) -> Vec<f32> {
    let read = |x: f32| {
        let place = x.fract() * POINTS as f32;
        let index = place as usize % POINTS;
        let next = frame[(index + 1) % POINTS];
        frame[index] + (next - frame[index]) * place.fract()
    };
    if dose <= 0.0 {
        return frame.to_vec();
    }
    normalized(make(|x| match warp {
        Warp::None => read(x),
        Warp::Sync => read(x * (1.0 + dose * 3.0)),
        Warp::Bend => read(x.powf(1.0 + dose * 2.5)),
        Warp::Fold => {
            let mut value = read(x) * (1.0 + dose * 4.0);
            while value.abs() > 1.0 {
                value = value.signum() * 2.0 - value;
            }
            value
        }
    }))
}

/// Ondes entre lesquelles glisse une table, à cette dose de déformation, sur `points`
/// points : de quoi la dessiner.
pub(super) fn picture(table: &Table, dose: f32, points: usize) -> Vec<Vec<f32>> {
    let place = dose.clamp(0.0, 1.0) * (table.warps - 1) as f32;
    let low = place as usize;
    let high = (low + 1).min(table.warps - 1);
    let frame = |frame: usize| {
        let (low, high) = (table.wave(0, frame, low), table.wave(0, frame, high));
        let point = |index: usize| {
            let phase = (index as u64 * (1 << 32) / points as u64) as u32;
            let (a, b) = (low.read(phase), high.read(phase));
            a + (b - a) * place.fract()
        };
        (0..points).map(point).collect()
    };
    (0..table.frames).map(frame).collect()
}

/// De même pour une onde classique.
pub(super) fn shape_picture(shape: Shape, width: f32, points: usize) -> Vec<f32> {
    let point = |index: usize| {
        let x = index as f32 / points as f32;
        match shape {
            Shape::Sine => sine(x),
            Shape::Triangle => triangle(x),
            Shape::Saw => saw(x),
            Shape::Pulse => {
                if x < width {
                    1.0
                } else {
                    -1.0
                }
            }
            Shape::HalfSine => sine(x).max(0.0) * 2.0 - 1.0,
        }
    };
    (0..points).map(point).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harmonic(wave: Wave, rank: u32) -> f32 {
        let points = 4_096;
        let (mut re, mut im) = (0.0, 0.0);
        for index in 0..points {
            let x = index as f32 / points as f32;
            let value = wave.read((f64::from(x) * 4_294_967_296.0) as u32);
            re += value * (TAU * rank as f32 * x).cos();
            im += value * (TAU * rank as f32 * x).sin();
        }
        re.hypot(im) * 2.0 / points as f32
    }

    #[test]
    fn shapes_have_the_expected_harmonics() {
        let table = Table::shapes();
        let saw = table.wave(0, Table::shape_frame(Shape::Saw), 0);
        for rank in [1, 2, 7] {
            let expected = 2.0 / (std::f32::consts::PI * rank as f32);
            assert!((harmonic(saw, rank) - expected).abs() < 2.0e-3, "{rank}");
        }
        let sine = table.wave(0, 0, 0);
        assert!((harmonic(sine, 1) - 1.0).abs() < 1.0e-3);
        assert!(harmonic(sine, 2) < 1.0e-3);
    }

    #[test]
    fn high_notes_lose_the_harmonics_that_would_fold() {
        let table = Table::shapes();
        for step in [0.0005, 0.004, 0.03, 0.2, 0.49] {
            let level = table.level(step);
            let kept = HARMONICS[level] as f32;
            assert!(kept * step <= 0.5, "{step} : {kept}");
            // Une demi-octave au plus reste vide en haut.
            assert!(level == 0 || kept * step > 0.23, "{step} : {kept}");
            let saw = table.wave(level, 2, 0);
            assert!(harmonic(saw, HARMONICS[level] as u32 + 1) < 0.01);
        }
    }

    #[test]
    fn every_table_is_sound_and_moves() {
        for kind in TableKind::ALL {
            for warp in [Warp::None, Warp::Sync, Warp::Fold, Warp::Bend] {
                let table = Table::new(kind, warp, &[]);
                assert_eq!(table.frames, 8, "{kind:?}");
                for warp in 0..table.warps {
                    for frame in 0..8 {
                        let wave = table.wave(0, frame, warp);
                        let peak = wave.points.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
                        assert!((0.75..1.7).contains(&peak), "{kind:?} {frame} : {peak}");
                    }
                }
            }
        }
        let organ = Table::new(TableKind::Organ, Warp::None, &[]);
        assert!(harmonic(organ.wave(0, 0, 0), 1) < 1.0e-3);
        assert!(harmonic(organ.wave(0, 1, 0), 1) > 0.4);
    }

    #[test]
    fn the_same_table_is_computed_once() {
        let first = Table::new(TableKind::Growl, Warp::Bend, &[]);
        assert!(Arc::ptr_eq(
            &first,
            &Table::new(TableKind::Growl, Warp::Bend, &[])
        ));
        let waves: Vec<f32> = (0..3 * WAVE_POINTS)
            .map(|i| (TAU * ((1 + i / WAVE_POINTS) * i) as f32 / WAVE_POINTS as f32).sin())
            .collect();
        let recorded = Table::new(TableKind::Imported, Warp::None, &waves);
        assert_eq!(recorded.frames, 3);
        for frame in 0..3 {
            let level = harmonic(recorded.wave(0, frame, 0), frame as u32 + 1);
            assert!((level - 1.0).abs() < 1.0e-3, "{frame} : {level}");
        }
        let picture = picture(&recorded, 0.7, 64);
        assert_eq!((picture.len(), picture[2].len()), (3, 64));
        assert!((picture[0][16] - 1.0).abs() < 1.0e-3);
        let drawn = Table::new(TableKind::Drawn, Warp::None, &[0.0, 1.0, -1.0]);
        let other = Table::new(TableKind::Drawn, Warp::None, &[0.0, 1.0, 0.5]);
        assert!(!Arc::ptr_eq(&drawn, &other));
    }
}

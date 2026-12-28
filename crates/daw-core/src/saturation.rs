//! Saturation douce : arrondit les crêtes et ajoute des harmoniques.
//!
//! Déformer un son échantillon par échantillon replie dans l'audible les harmoniques
//! trop hautes pour la fréquence d'échantillonnage. Chaque sortie est donc la moyenne
//! de la courbe entre deux échantillons, calculée par sa primitive : les harmoniques
//! repliées sont atténuées, surtout celles qui tomberaient bas, où elles s'entendent
//! le plus. Aucun retard n'est ajouté. Seul l'écart au son d'origine passe par
//! cette moyenne : à faible dose, les aigus restent intacts.

use crate::dsp::{Smoother, db_to_gain};
use crate::effects::SaturationSettings;

const GLIDE_SECONDS: f32 = 0.02;
/// Sous cet écart entre deux échantillons, la différence des primitives serait trop
/// imprécise.
const TOO_CLOSE: f64 = 1.0e-5;

/// Écart entre le son saturé et l'original : `scale * tanh(gain * x) - x`.
#[derive(Clone, Copy)]
struct Shape {
    gain: f64,
    scale: f64,
}

impl Shape {
    /// Une crête pleine échelle garde son niveau, à la sortie près.
    fn new(drive_db: f32, output_db: f32) -> Self {
        let gain = f64::from(db_to_gain(drive_db));
        Self {
            gain,
            scale: f64::from(db_to_gain(output_db)) / gain.tanh(),
        }
    }

    fn value(self, x: f64) -> f64 {
        self.scale * (self.gain * x).tanh() - x
    }

    fn integral(self, x: f64) -> f64 {
        let u = (self.gain * x).abs();
        // ln(cosh(u)), sans dépassement pour les grandes valeurs.
        let ln_cosh = u + (-2.0 * u).exp().ln_1p() - std::f64::consts::LN_2;
        self.scale * ln_cosh / self.gain - x * x / 2.0
    }
}

pub(crate) struct Saturation {
    enabled: bool,
    drive_db: Smoother,
    output_db: Smoother,
    mix: Smoother,
    /// Valeurs pour lesquelles `shape` a été calculée.
    shaped: (f32, f32),
    shape: Shape,
    /// Échantillon précédent de chaque canal, et sa primitive.
    past: [(f64, f64); 2],
}

impl Saturation {
    pub fn new(rate: f32) -> Self {
        let SaturationSettings {
            drive_db,
            output_db,
            ..
        } = SaturationSettings::default();
        let shape = Shape::new(drive_db, output_db);
        Self {
            enabled: false,
            drive_db: Smoother::new(drive_db, GLIDE_SECONDS, rate),
            output_db: Smoother::new(output_db, GLIDE_SECONDS, rate),
            mix: Smoother::new(0.0, GLIDE_SECONDS / 2.0, rate),
            shaped: (drive_db, output_db),
            shape,
            past: [(0.0, shape.integral(0.0)); 2],
        }
    }

    pub fn configure(&mut self, settings: &SaturationSettings) {
        self.enabled = settings.enabled;
        self.drive_db.set_target(settings.drive_db);
        self.output_db.set_target(settings.output_db);
        self.mix
            .set_target(if settings.enabled { settings.mix } else { 0.0 });
    }

    pub fn is_idle(&self) -> bool {
        !self.enabled && self.mix.is_at(0.0)
    }

    pub fn reset(&mut self) {
        self.drive_db.snap();
        self.output_db.snap();
        self.mix.snap();
        self.update_shape();
        self.past = [(0.0, self.shape.integral(0.0)); 2];
    }

    fn update_shape(&mut self) {
        let wanted = (self.drive_db.next_value(), self.output_db.next_value());
        if wanted != self.shaped {
            self.shaped = wanted;
            self.shape = Shape::new(wanted.0, wanted.1);
            for (sample, integral) in &mut self.past {
                *integral = self.shape.integral(*sample);
            }
        }
    }

    /// Temps réel.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.is_idle() {
            return;
        }
        for (left, right) in left.iter_mut().zip(right) {
            self.update_shape();
            let mix = f64::from(self.mix.next_value());
            for (sample, past) in [left, right].into_iter().zip(&mut self.past) {
                let x = f64::from(*sample);
                let integral = self.shape.integral(x);
                let step = x - past.0;
                let added = if step.abs() < TOO_CLOSE {
                    self.shape.value((x + past.0) / 2.0)
                } else {
                    (integral - past.1) / step
                };
                *past = (x, integral);
                *sample = (x + added * mix) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn saturate(drive_db: f32, output_db: f32, mix: f32, input: &[f32]) -> Vec<f32> {
        let mut saturation = Saturation::new(RATE as f32);
        saturation.configure(&SaturationSettings {
            enabled: true,
            drive_db,
            output_db,
            mix,
        });
        saturation.reset();
        let (mut left, mut right) = (input.to_vec(), input.to_vec());
        for (left, right) in left.chunks_mut(77).zip(right.chunks_mut(77)) {
            saturation.process(left, right);
        }
        assert_eq!(left, right);
        left
    }

    fn sine(cycles: usize, level: f32) -> Vec<f32> {
        (0..RATE)
            .map(|i| {
                let turn = (i * cycles % RATE) as f64 / RATE as f64;
                (turn * std::f64::consts::TAU).sin() as f32 * level
            })
            .collect()
    }

    /// Amplitude d'une fréquence entière, en Hz.
    fn amplitude(samples: &[f32], frequency: usize) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, sample) in samples.iter().enumerate() {
            let angle = (i * frequency % RATE) as f64 / RATE as f64 * std::f64::consts::TAU;
            re += f64::from(*sample) * angle.cos();
            im += f64::from(*sample) * angle.sin();
        }
        2.0 * re.hypot(im) / RATE as f64
    }

    #[test]
    fn it_adds_odd_harmonics_and_keeps_a_full_peak() {
        let clean = sine(200, 0.9);
        let output = saturate(12.0, 0.0, 1.0, &clean);
        assert!(amplitude(&output, 600) > 0.05);
        assert!(amplitude(&output, 400) < 1.0e-4);
        let peak = output.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!((0.95..=1.01).contains(&peak), "{peak}");
        let lower = saturate(12.0, -6.0, 1.0, &clean);
        let ratio = amplitude(&lower, 200) / amplitude(&output, 200);
        assert!((ratio - 0.501).abs() < 0.001, "{ratio}");
        assert_eq!(saturate(12.0, 0.0, 0.0, &clean), clean);
        assert!(
            saturate(36.0, 0.0, 1.0, &[0.0; 480])
                .iter()
                .all(|s| *s == 0.0)
        );
    }

    /// 9 kHz : l'harmonique 3, à 27 kHz, se replierait à 21 kHz ; la 5e, à 3 kHz.
    #[test]
    fn high_sounds_do_not_fold_back_as_much_as_a_plain_curve() {
        let clean = sine(9_000, 0.9);
        let output = saturate(18.0, 0.0, 1.0, &clean);
        let gain = db_to_gain(18.0);
        let plain: Vec<f32> = clean
            .iter()
            .map(|x| (gain * x).tanh() / gain.tanh())
            .collect();
        for (folded, kept) in [(21_000, 0.6), (3_000, 0.1)] {
            let (found, before) = (amplitude(&output, folded), amplitude(&plain, folded));
            assert!(
                found < before * kept,
                "{folded} Hz : {found} contre {before}"
            );
        }
        // À faible dose, les aigus passent.
        let gentle = saturate(0.0, 0.0, 0.2, &clean);
        assert!((amplitude(&gentle, 9_000) / 0.9 - 1.0).abs() < 0.05);
    }
}

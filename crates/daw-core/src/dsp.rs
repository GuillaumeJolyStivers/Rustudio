//! Briques DSP de base. Tout ici est utilisable sur le thread audio.

/// Écart sous lequel un lissage est considéré comme terminé (environ -100 dB).
const SNAP_THRESHOLD: f32 = 1.0e-5;

pub fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// En bas de course, un curseur de volume coupe complètement le son.
pub const GAIN_FLOOR_DB: f32 = -60.0;

/// Gain d'un curseur de volume.
pub fn fader_gain(db: f32) -> f32 {
    if db <= GAIN_FLOOR_DB {
        0.0
    } else {
        db_to_gain(db)
    }
}

pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-10).log10()
}

/// Gains gauche/droite pour `pan` dans `[-1, 1]`.
///
/// Balance à puissance constante normalisée : gain unité au centre, donc une
/// piste non panoramiquée traverse le mixeur sans changement de niveau.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    if pan == 0.0 {
        // Exactement 1 : les arrondis de sin/cos donneraient 0,99999994.
        return (1.0, 1.0);
    }
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    let (sin, cos) = angle.sin_cos();
    let norm = std::f32::consts::SQRT_2;
    ((cos * norm).clamp(0.0, 1.0), (sin * norm).clamp(0.0, 1.0))
}

/// Remplace NaN et infinis par du silence : une seule valeur invalide en sortie
/// peut endommager des enceintes.
#[inline]
pub fn sanitize(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// Lissage exponentiel d'un paramètre, pour éviter le bruit de fermeture éclair.
#[derive(Debug, Clone)]
pub struct Smoother {
    current: f32,
    target: f32,
    coefficient: f32,
}

impl Smoother {
    pub fn new(value: f32, time_seconds: f32, sample_rate: f32) -> Self {
        Self {
            current: value,
            target: value,
            coefficient: 1.0 - (-1.0 / (time_seconds * sample_rate)).exp(),
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Atteint la cible immédiatement (utile quand rien n'est audible).
    pub fn snap(&mut self) {
        self.current = self.target;
    }

    /// Vrai si la valeur est arrêtée à `value`.
    pub fn is_at(&self, value: f32) -> bool {
        self.current == value && self.target == value
    }

    #[inline]
    pub fn next_value(&mut self) -> f32 {
        let difference = self.target - self.current;
        if difference.abs() < SNAP_THRESHOLD {
            // Coupe la queue exponentielle, qui sinon finirait en dénormaux.
            self.current = self.target;
        } else {
            self.current += difference * self.coefficient;
        }
        self.current
    }
}

/// Force les nombres dénormaux à zéro sur le thread courant (FTZ/DAZ sur x86-64,
/// FZ sur AArch64) et restaure l'état du FPU à la destruction.
///
/// Sans cela, une queue de réverbération ou de filtre qui s'éteint peut ralentir
/// chaque opération d'un facteur 10 à 100 et provoquer des coupures.
/// Sur les autres architectures, ce garde ne fait rien.
#[must_use = "le mode n'est actif que tant que le garde existe"]
pub struct DenormalGuard {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    saved: fpu::ControlWord,
    /// L'état du FPU appartient au thread : le garde ne doit pas en changer.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl DenormalGuard {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        let saved = {
            let saved = fpu::read();
            fpu::write(saved | fpu::FLUSH_BITS);
            saved
        };
        Self {
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            saved,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Drop for DenormalGuard {
    fn drop(&mut self) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        fpu::write(self.saved);
    }
}

#[cfg(target_arch = "x86_64")]
mod fpu {
    use std::arch::asm;

    pub type ControlWord = u32;
    /// Flush-to-zero (bit 15) et denormals-are-zero (bit 6) du registre MXCSR.
    pub const FLUSH_BITS: ControlWord = (1 << 15) | (1 << 6);

    pub fn read() -> ControlWord {
        let mut word: ControlWord = 0;
        // SAFETY: STMXCSR écrit 4 octets à l'adresse d'un u32 local valide ; SSE
        // fait partie du socle x86-64.
        unsafe { asm!("stmxcsr [{}]", in(reg) &mut word, options(nostack, preserves_flags)) };
        word
    }

    pub fn write(word: ControlWord) {
        // SAFETY: LDMXCSR lit 4 octets d'un u32 local valide. La valeur vient de
        // `read`, avec seulement FTZ/DAZ en plus : aucun bit réservé, aucune
        // exception démasquée.
        unsafe { asm!("ldmxcsr [{}]", in(reg) &word, options(nostack, preserves_flags)) };
    }
}

#[cfg(target_arch = "aarch64")]
mod fpu {
    use std::arch::asm;

    pub type ControlWord = u64;
    /// Bit FZ du registre FPCR.
    pub const FLUSH_BITS: ControlWord = 1 << 24;

    pub fn read() -> ControlWord {
        let word: ControlWord;
        // SAFETY: lecture d'un registre accessible en espace utilisateur.
        unsafe { asm!("mrs {}, fpcr", out(reg) word, options(nomem, nostack, preserves_flags)) };
        word
    }

    pub fn write(word: ControlWord) {
        // SAFETY: la valeur vient de `read`, avec seulement FZ en plus.
        unsafe { asm!("msr fpcr, {}", in(reg) word, options(nomem, nostack, preserves_flags)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[test]
    fn decibels_round_trip() {
        assert!((db_to_gain(-6.0206) - 0.5).abs() < 1.0e-4);
        assert!((gain_to_db(db_to_gain(-23.5)) + 23.5).abs() < 1.0e-3);
    }

    #[test]
    fn pan_is_unity_at_center_and_silent_on_far_side() {
        let (left, right) = pan_gains(0.0);
        assert_eq!((left, right), (1.0, 1.0));
        let (left, right) = pan_gains(-1.0);
        assert!((left - 1.0).abs() < 1.0e-6 && right.abs() < 1.0e-6);
        let (left, right) = pan_gains(1.0);
        assert!(left.abs() < 1.0e-6 && (right - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn smoother_reaches_exactly_its_target() {
        let mut smoother = Smoother::new(1.0, 0.01, 48_000.0);
        smoother.set_target(0.0);
        let first = smoother.next_value();
        assert!(first < 1.0 && first > 0.99, "pas de saut : {first}");
        for _ in 0..48_000 {
            smoother.next_value();
        }
        assert_eq!(smoother.next_value(), 0.0);
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn guard_flushes_denormals_then_restores() {
        let halve = || black_box(f32::MIN_POSITIVE) * black_box(0.5);
        assert!(halve() > 0.0);
        {
            let _guard = DenormalGuard::new();
            assert_eq!(halve(), 0.0);
        }
        assert!(halve() > 0.0);
    }
}

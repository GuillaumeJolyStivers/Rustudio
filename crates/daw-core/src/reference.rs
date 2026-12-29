//! Morceau de référence, écouté à la place du mixage pour les comparer.
//!
//! Il remplace la sortie en tout dernier : les mesures continuent de décrire le mixage,
//! qui avance en silence derrière lui.

use std::sync::Arc;

use crate::clip::AudioClip;
use crate::dsp::Smoother;

const FADE_SECONDS: f32 = 0.01;
const GAIN_SECONDS: f32 = 0.02;

pub(crate) struct ReferenceVoice {
    clip: Option<Arc<AudioClip>>,
    /// Demandé par l'interface.
    wanted: bool,
    /// S'éteint avant de changer de morceau.
    leaving: bool,
    /// De 0, le mixage seul, à 1, la référence seule.
    blend: f32,
    step: f32,
    gain: Smoother,
    at: usize,
    /// Ce qui jouait avant un saut, et son niveau, le temps de s'éteindre.
    tail: (usize, f32),
}

impl ReferenceVoice {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            clip: None,
            wanted: false,
            leaving: false,
            blend: 0.0,
            step: 1.0 / (FADE_SECONDS * sample_rate),
            gain: Smoother::new(1.0, GAIN_SECONDS, sample_rate),
            at: 0,
            tail: (0, 0.0),
        }
    }

    pub fn is_heard(&self) -> bool {
        self.blend > 0.0
    }

    /// Rend la place au mixage, en fondu. Il faut continuer à rendre.
    pub fn leave(&mut self) {
        self.leaving = true;
    }

    /// Prend un autre morceau. Renvoie l'ancien, à détruire hors du thread audio.
    pub fn replace(&mut self, clip: Option<Arc<AudioClip>>) -> Option<Arc<AudioClip>> {
        self.leaving = false;
        self.at = 0;
        self.tail = (0, 0.0);
        self.gain.snap();
        std::mem::replace(&mut self.clip, clip)
    }

    pub fn listen(&mut self, wanted: bool) {
        self.wanted = wanted;
    }

    pub fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.gain.set_target(gain.max(0.0));
            if !self.is_heard() {
                self.gain.snap();
            }
        }
    }

    pub fn seek(&mut self, frame: usize) {
        if self.is_heard() {
            self.tail = (self.at, 1.0);
        }
        self.at = frame;
    }

    /// Prochain échantillon lu.
    pub fn position(&self) -> usize {
        self.at
    }

    /// Remplace tout ou partie du bloc. Le morceau tourne en boucle. Temps réel.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let Some((from_left, from_right)) = self.clip.as_ref().and_then(|clip| clip.samples())
        else {
            self.blend = 0.0;
            return;
        };
        let up = self.wanted && !self.leaving && !from_left.is_empty();
        if !up && self.blend == 0.0 {
            return;
        }
        let read = |at: usize| match (from_left.get(at), from_right.get(at)) {
            (Some(left), Some(right)) => [*left, *right],
            _ => [0.0; 2],
        };
        for (left, right) in left.iter_mut().zip(right) {
            let step = if up { self.step } else { -self.step };
            self.blend = (self.blend + step).clamp(0.0, 1.0);
            if self.at >= from_left.len() {
                self.at = 0;
            }
            let (now, past) = (read(self.at), read(self.tail.0));
            let gain = self.gain.next_value() * self.blend;
            let old = self.tail.1;
            let mix = 1.0 - self.blend;
            *left = *left * mix + (now[0] * (1.0 - old) + past[0] * old) * gain;
            *right = *right * mix + (now[1] * (1.0 - old) + past[1] * old) * gain;
            self.at += 1;
            self.tail = (self.tail.0 + 1, (old - self.step).max(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice() -> ReferenceVoice {
        let mut voice = ReferenceVoice::new(48_000.0);
        let tone = (0..20_000).map(|i| (i as f32 * 0.01).sin()).collect();
        assert!(
            voice
                .replace(Some(Arc::new(AudioClip::mono(tone))))
                .is_none()
        );
        voice
    }

    fn run(voice: &mut ReferenceVoice, frames: usize) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.25; frames], vec![0.25; frames]);
        for (left, right) in left.chunks_mut(128).zip(right.chunks_mut(128)) {
            voice.process(left, right);
        }
        assert_eq!(left, right);
        left
    }

    #[test]
    fn the_reference_replaces_the_mix_and_gives_it_back() {
        let mut voice = voice();
        voice.set_gain(0.5);
        assert!(run(&mut voice, 100).iter().all(|s| *s == 0.25));
        assert_eq!(voice.position(), 0);
        voice.listen(true);
        let heard = run(&mut voice, 1_000);
        assert!((heard[999] - (9.99_f32).sin() * 0.5).abs() < 1.0e-6);
        voice.listen(false);
        let heard = run(&mut voice, 1_000);
        assert!(heard[999] == 0.25 && !voice.is_heard());
        // Elle reprendra où elle s'est tue.
        assert!((1_480..=1_512).contains(&voice.position()));
    }

    #[test]
    fn jumps_and_changes_do_not_click() {
        let mut voice = voice();
        voice.listen(true);
        let mut heard = run(&mut voice, 2_000);
        voice.seek(15_300);
        heard.extend(run(&mut voice, 2_000));
        voice.set_gain(0.2);
        heard.extend(run(&mut voice, 2_000));
        voice.leave();
        heard.extend(run(&mut voice, 1_000));
        assert!(!voice.is_heard());
        let steps = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(steps.fold(0.0, f32::max) < 0.02);
        // Un nouveau morceau remplace l'ancien et s'entend tout de suite.
        let next = Some(Arc::new(AudioClip::mono(vec![0.7; 1_000])));
        assert!(voice.replace(next).is_some());
        assert_eq!(run(&mut voice, 3_000)[2_999], 0.7 * 0.2);
        assert!(voice.replace(None).is_some());
        assert_eq!(run(&mut voice, 10), [0.25; 10]);
    }
}

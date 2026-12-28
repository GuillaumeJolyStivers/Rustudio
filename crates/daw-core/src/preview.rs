//! Écoute d'un son hors du projet, avant de l'y déposer.

use std::sync::Arc;

use crate::clip::AudioClip;

const FADE_SECONDS: f32 = 0.005;
/// Écart toléré entre une boucle et la timeline. Un tempo un peu différent de celui pour
/// lequel elle a été préparée ne la hache pas : elle se recale à chaque tour.
const SLACK_SECONDS: f64 = 0.010;

/// Son à écouter. Un clip lu depuis le disque reste muet.
#[derive(Debug, Clone)]
pub struct Preview {
    pub clip: Arc<AudioClip>,
    /// Longueur en noires d'une boucle. Pendant la lecture, elle tombe sur les mesures
    /// du projet. `None` : le son est joué une fois, tout de suite.
    pub quarters: Option<f64>,
}

/// Instant musical du projet, là où la sortie l'entend.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Beat {
    /// Noires depuis une mesure du projet.
    pub quarters: f64,
    /// Échantillons par noire.
    pub length: f64,
}

/// Endroit du clip, et son niveau.
#[derive(Debug, Clone, Copy, Default)]
struct Head {
    at: usize,
    gain: f32,
}

pub(crate) struct PreviewVoice {
    preview: Option<Preview>,
    head: Head,
    /// Ce qui jouait avant un saut, le temps de s'éteindre.
    tail: Head,
    /// Le premier échantillon a été choisi.
    placed: bool,
    running: bool,
    leaving: bool,
    step: f32,
    slack: usize,
}

impl PreviewVoice {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            preview: None,
            head: Head::default(),
            tail: Head::default(),
            placed: false,
            running: false,
            leaving: false,
            step: 1.0 / (FADE_SECONDS * sample_rate as f32),
            slack: (SLACK_SECONDS * f64::from(sample_rate)) as usize,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// S'éteint en fondu. Il faut continuer à rendre.
    pub fn leave(&mut self) {
        self.leaving = true;
    }

    /// Commence un autre son. Renvoie l'ancien, à détruire hors du thread audio.
    pub fn replace(&mut self, preview: Option<Preview>) -> Option<Preview> {
        self.running = preview
            .as_ref()
            .is_some_and(|preview| preview.clip.samples().is_some());
        self.placed = false;
        self.leaving = false;
        self.tail = Head::default();
        std::mem::replace(&mut self.preview, preview)
    }

    /// Continue à `at`. Le début du son garde son attaque.
    fn jump(&mut self, at: usize) {
        self.tail = self.head;
        let gain = if at == 0 && !self.leaving { 1.0 } else { 0.0 };
        self.head = Head { at, gain };
    }

    /// Remplit les deux canaux, de même longueur. `beat` : instant de leur premier
    /// échantillon, si la timeline avance. Temps réel.
    pub fn render(&mut self, beat: Option<Beat>, left: &mut [f32], right: &mut [f32]) {
        if !self.running {
            return;
        }
        // Sorti le temps du rendu, puis remis : rien n'est libéré ici.
        let Some(preview) = self.preview.take() else {
            return;
        };
        if let Some((from_left, from_right)) = preview.clip.samples() {
            let period = self.follow(preview.quarters, beat, from_left.len());
            let read = |head: Head| {
                let sample = |channel: &[f32]| channel.get(head.at).map_or(0.0, |s| s * head.gain);
                (sample(from_left), sample(from_right))
            };
            for (left, right) in left.iter_mut().zip(right.iter_mut()) {
                if self.head.at >= period {
                    self.jump(0);
                }
                let (head, tail) = (read(self.head), read(self.tail));
                *left = head.0 + tail.0;
                *right = head.1 + tail.1;
                let step = if self.leaving { -self.step } else { self.step };
                self.head.gain = (self.head.gain + step).clamp(0.0, 1.0);
                self.tail.gain = (self.tail.gain - self.step).max(0.0);
                self.head.at += 1;
                self.tail.at += 1;
            }
            let over = preview.quarters.is_none() && self.head.at >= from_left.len();
            let faded = self.leaving && self.head.gain == 0.0 && self.tail.gain == 0.0;
            self.running = !(over || faded);
        }
        self.preview = Some(preview);
    }

    /// Cale une boucle sur la timeline. Renvoie sa longueur, en échantillons.
    fn follow(&mut self, quarters: Option<f64>, beat: Option<Beat>, frames: usize) -> usize {
        let quarters = quarters.filter(|quarters| *quarters > 0.0);
        let first = !std::mem::replace(&mut self.placed, true);
        let mut wanted = 0;
        let mut period = match quarters {
            Some(_) => frames.max(1),
            None => usize::MAX,
        };
        if let (Some(quarters), Some(beat)) = (quarters, beat) {
            period = ((quarters * beat.length).round() as usize).max(1);
            wanted = (beat.quarters.rem_euclid(quarters) * beat.length).round() as usize % period;
            let apart = self.head.at.abs_diff(wanted);
            // Au bout de la boucle, la fin et le début se touchent.
            let apart = apart.min(period.abs_diff(apart));
            if !first && apart > self.slack {
                self.jump(wanted);
            }
        }
        if first {
            let gain = if wanted == 0 { 1.0 } else { 0.0 };
            self.head = Head { at: wanted, gain };
        }
        period
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(frames: usize) -> Arc<AudioClip> {
        Arc::new(AudioClip::mono((0..frames).map(|i| i as f32).collect()))
    }

    fn voice(clip: Arc<AudioClip>, quarters: Option<f64>) -> PreviewVoice {
        let mut voice = PreviewVoice::new(48_000);
        assert!(voice.replace(Some(Preview { clip, quarters })).is_none());
        voice
    }

    fn render(voice: &mut PreviewVoice, beat: Option<Beat>, frames: usize) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        voice.render(beat, &mut left, &mut right);
        assert_eq!(left, right);
        left
    }

    #[test]
    fn a_single_sound_keeps_its_attack_and_stops_at_its_end() {
        let mut voice = voice(ramp(1_000), None);
        assert_eq!(render(&mut voice, None, 3), [0.0, 1.0, 2.0]);
        assert!(voice.is_running());
        let rest = render(&mut voice, None, 1_000);
        assert_eq!((rest[996], rest[997]), (999.0, 0.0));
        assert!(!voice.is_running());
    }

    #[test]
    fn a_loop_turns_alone_when_nothing_plays() {
        let mut voice = voice(ramp(1_000), Some(4.0));
        let heard = render(&mut voice, None, 2_500);
        // Passé le raccord, chaque tour redit le même son.
        assert_eq!(heard[1_400], 400.0);
        assert_eq!(heard[2_400], 400.0);
        assert!(voice.is_running());
    }

    #[test]
    fn a_loop_falls_on_the_bars_of_the_project() {
        // Une noire dure 1 000 échantillons ; la boucle en fait quatre.
        let beat = |quarters| {
            Some(Beat {
                quarters,
                length: 1_000.0,
            })
        };
        let mut voice = voice(ramp(4_000), Some(4.0));
        let mut quarters = 9.5;
        for _ in 0..100 {
            let heard = render(&mut voice, beat(quarters), 100);
            quarters += 0.1;
            let last = (quarters * 1_000.0 - 1.0).rem_euclid(4_000.0).round();
            if quarters > 9.8 && last > 300.0 {
                assert_eq!(heard[99], last as f32, "à {quarters}");
            }
        }
        // La lecture saute : la boucle aussi, en fondu.
        let heard = render(&mut voice, beat(1.0), 500);
        assert_eq!(heard[499], 1_499.0);
        // La lecture s'arrête : elle continue d'où elle est.
        assert_eq!(render(&mut voice, None, 1), [1_500.0]);
    }

    #[test]
    fn leaving_fades_out_without_a_click() {
        let mut voice = voice(Arc::new(AudioClip::mono(vec![1.0; 10_000])), None);
        render(&mut voice, None, 500);
        voice.leave();
        let heard = render(&mut voice, None, 300);
        let step = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(step.fold(0.0, f32::max) < 0.01);
        assert!(heard[299] == 0.0 && !voice.is_running());
        assert!(voice.replace(None).is_some());
    }
}

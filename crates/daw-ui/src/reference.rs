//! Morceau de référence : chargé à part, mesuré, et écouté au niveau du mixage.

use daw_core::trf;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::dsp::{db_to_gain, gain_to_db};
use daw_core::{AudioClip, Command, Loudness, TruePeakMeter};
use daw_io::{Shape, load_excerpt};
use eframe::egui::Context;

use crate::media::file_name;

/// Le morceau reste en mémoire : au-delà, seul le début s'écoute.
const MAX_SECONDS: f64 = 600.0;
/// Écart trop petit pour s'entendre.
const STEP_DB: f32 = 0.1;

/// Fichier, à un taux d'échantillonnage.
type Key = (PathBuf, u32);

/// Ce qu'on sait du morceau chargé.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    pub seconds: f64,
    /// Entendu jusqu'au bout.
    pub whole: bool,
    /// En LUFS ; `None` : silence.
    pub loudness: Option<f64>,
    /// Crête vraie.
    pub peak_db: f32,
}

impl Measured {
    /// Gain qui le met au niveau du mixage, et ce qu'il a fallu retenir pour que ses
    /// crêtes ne saturent pas.
    pub fn level(&self, mix: Option<f64>) -> (f32, f32) {
        let gap = mix.zip(self.loudness).map(|(mix, own)| (mix - own) as f32);
        let wanted = gap.unwrap_or(0.0);
        let given = wanted.min(-self.peak_db);
        (given, wanted - given)
    }
}

struct Prepared {
    clip: Arc<AudioClip>,
    measured: Measured,
}

/// Décodage en cours. Le détruire l'abandonne.
struct Loading {
    key: Key,
    result: Receiver<Result<Prepared, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Ce que le moteur sait.
#[derive(Default)]
struct Sent {
    has_clip: bool,
    listening: bool,
    gain_db: Option<f32>,
}

#[derive(Default)]
pub struct Reference {
    /// S'entend à la place du mixage.
    pub listening: bool,
    loading: Option<Loading>,
    /// Dernier fichier essayé ; `None` : illisible.
    loaded: Option<(Key, Option<Measured>)>,
    sent: Sent,
}

impl Reference {
    pub fn measured(&self) -> Option<Measured> {
        self.loaded.as_ref().and_then(|(_, measured)| *measured)
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Le moteur a changé : il n'a plus rien.
    pub fn forget_engine(&mut self) {
        self.sent = Sent::default();
        self.loaded = None;
    }

    /// Suit le morceau choisi. `mix` : niveau du mixage, en LUFS ; `allowed` : il peut
    /// s'entendre.
    pub fn update(
        &mut self,
        ctx: &Context,
        wanted: Option<&Path>,
        sample_rate: u32,
        mix: Option<f64>,
        allowed: bool,
    ) -> Result<Vec<Command>, String> {
        let mut commands = Vec::new();
        let is = |key: &Key| Some(key.0.as_path()) == wanted && key.1 == sample_rate;
        if self.loaded.as_ref().is_some_and(|(key, _)| !is(key)) {
            self.loaded = None;
            if std::mem::take(&mut self.sent.has_clip) {
                commands.push(Command::SetReference(None));
            }
        }
        if self
            .loading
            .as_ref()
            .is_some_and(|loading| !is(&loading.key))
        {
            self.loading = None;
        }
        let mut failure = None;
        if let Some(loading) = &self.loading {
            let result = match loading.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(trf!(
                    "{} : le décodeur s'est arrêté", "{}: the decoder has stopped";
                    file_name(&loading.key.0)
                ))),
            };
            if let Some(result) = result {
                let key = loading.key.clone();
                self.loading = None;
                let measured = match result {
                    Ok(prepared) => {
                        commands.push(Command::SetReference(Some(prepared.clip)));
                        self.sent.has_clip = true;
                        Some(prepared.measured)
                    }
                    Err(error) => {
                        failure = Some(error);
                        None
                    }
                };
                self.loaded = Some((key, measured));
            }
        } else if let (None, Some(path)) = (&self.loaded, wanted) {
            self.loading = Some(prepare((path.to_owned(), sample_rate), ctx));
        }
        let measured = self.measured();
        if wanted.is_none() || !allowed || (self.loaded.is_some() && measured.is_none()) {
            self.listening = false;
        }
        if let Some(measured) = measured {
            let (gain_db, _) = measured.level(mix);
            let close = |sent: f32| (sent - gain_db).abs() < STEP_DB;
            if !self.sent.gain_db.is_some_and(close) {
                self.sent.gain_db = Some(gain_db);
                commands.push(Command::SetReferenceGain(db_to_gain(gain_db)));
            }
        }
        if self.sent.listening != self.listening {
            self.sent.listening = self.listening;
            commands.push(Command::ListenReference(self.listening));
        }
        failure.map_or(Ok(commands), Err)
    }
}

/// Décode sur un thread de travail.
fn prepare(key: Key, ctx: &Context) -> Loading {
    let (sender, result) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (stop, ctx, asked) = (Arc::clone(&cancelled), ctx.clone(), key.clone());
    std::thread::spawn(move || {
        // Le récepteur a disparu si un autre fichier a été choisi entre-temps.
        let _ = sender.send(decode(&asked, &stop));
        ctx.request_repaint();
    });
    Loading {
        key,
        result,
        cancelled,
    }
}

fn decode((path, sample_rate): &Key, stop: &AtomicBool) -> Result<Prepared, String> {
    let mut loudness = Loudness::new(*sample_rate);
    let mut peak = TruePeakMeter::default();
    let observe = &mut |left: &[f32], right: &[f32]| {
        loudness.push(left, right);
        peak.push(left, right);
        if stop.load(Ordering::Relaxed) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let excerpt = load_excerpt(path, *sample_rate, Shape::default(), MAX_SECONDS, observe)
        .map_err(|error| format!("{} : {error}", file_name(path)))?;
    Ok(Prepared {
        measured: Measured {
            seconds: excerpt.clip.frames() as f64 / f64::from(*sample_rate),
            whole: excerpt.whole,
            loudness: loudness.integrated(),
            peak_db: gain_to_db(peak.finish()),
        },
        clip: Arc::new(excerpt.clip),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const RATE: u32 = 48_000;

    #[test]
    fn the_reference_takes_the_level_of_the_mix_without_clipping() {
        let measured = Measured {
            seconds: 60.0,
            whole: true,
            loudness: Some(-9.0),
            peak_db: -0.5,
        };
        assert_eq!(measured.level(Some(-14.0)), (-5.0, 0.0));
        // Plus fort qu'elle : ses crêtes l'arrêtent.
        assert_eq!(measured.level(Some(-7.0)), (0.5, 1.5));
        // Rien n'a encore joué.
        assert_eq!(measured.level(None), (0.0, 0.0));
    }

    #[test]
    fn a_chosen_file_is_loaded_heard_and_removed() {
        let path = std::env::temp_dir().join(format!("reference-{}.wav", std::process::id()));
        let fade = |i: u32| ((RATE * 2 - i) as f32 / 4_800.0).min(1.0);
        let tone = (0..RATE * 2).map(|i| (i as f32 * 0.13).sin() * 0.5 * fade(i));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        tone.for_each(|sample| writer.write_sample(sample).unwrap());
        writer.finalize().unwrap();

        let ctx = Context::default();
        let mut reference = Reference::default();
        let wait = |reference: &mut Reference, path: &Path| {
            let limit = Instant::now() + Duration::from_secs(20);
            loop {
                let update = reference.update(&ctx, Some(path), RATE, Some(-20.0), true);
                if !matches!(&update, Ok(commands) if commands.is_empty()) {
                    return update;
                }
                assert!(Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let commands = wait(&mut reference, &path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let measured = reference.measured().unwrap();
        let loudness = measured.loudness.unwrap();
        assert!((measured.peak_db + 6.02).abs() < 0.1 && measured.whole);
        let [
            Command::SetReference(Some(clip)),
            Command::SetReferenceGain(gain),
        ] = &commands[..]
        else {
            panic!("{commands:?}");
        };
        assert_eq!(clip.frames(), 96_000);
        assert!((f64::from(gain_to_db(*gain)) - (-20.0 - loudness)).abs() < 0.01);

        reference.listening = true;
        let commands = wait(&mut reference, &path).unwrap();
        assert!(matches!(commands[..], [Command::ListenReference(true)]));
        let gone = Path::new("introuvable.wav");
        let commands = wait(&mut reference, gone).unwrap();
        assert!(matches!(commands[..], [Command::SetReference(None)]));
        assert!(wait(&mut reference, gone).is_err());
        assert!(!reference.listening && reference.measured().is_none());
    }
}

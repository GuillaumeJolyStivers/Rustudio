//! Fichiers audio décodés, partagés par tous les clips qui les utilisent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::AudioClip;
use daw_io::load_clip;
use eframe::egui::Context;

use crate::waveform::Waveform;

/// Décodages simultanés : au-delà, la mémoire et le disque saturent.
const MAX_WORKERS: usize = 4;

/// Clip décodé au taux du moteur, avec sa forme d'onde.
pub struct LoadedAudio {
    pub clip: Arc<AudioClip>,
    pub waveform: Waveform,
    pub sample_rate: u32,
}

impl LoadedAudio {
    pub fn new(clip: AudioClip, sample_rate: u32) -> Self {
        Self {
            waveform: Waveform::new(&clip),
            clip: Arc::new(clip),
            sample_rate,
        }
    }

    pub fn duration(&self) -> f64 {
        self.clip.frames() as f64 / f64::from(self.sample_rate)
    }
}

enum Source {
    Queued,
    Loading(Receiver<Result<LoadedAudio, String>>),
    Ready(LoadedAudio),
    Failed,
}

#[derive(Default)]
pub struct Media {
    sample_rate: u32,
    sources: HashMap<PathBuf, Source>,
}

impl Media {
    /// Change le taux du moteur ; tout ce qui était décodé à un autre taux est
    /// remis en file.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            for source in self.sources.values_mut() {
                *source = Source::Queued;
            }
        }
    }

    /// Demande un fichier. Sans effet s'il est déjà là ; réessaie après un échec.
    pub fn request(&mut self, path: &Path) {
        let source = self
            .sources
            .entry(path.to_owned())
            .or_insert(Source::Queued);
        if matches!(source, Source::Failed) {
            *source = Source::Queued;
        }
    }

    /// Oublie tous les fichiers.
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    pub fn get(&self, path: &Path) -> Option<&LoadedAudio> {
        match self.sources.get(path) {
            Some(Source::Ready(audio)) => Some(audio),
            _ => None,
        }
    }

    pub fn has_failed(&self, path: &Path) -> bool {
        matches!(self.sources.get(path), Some(Source::Failed))
    }

    /// Fichiers encore en file ou en cours de décodage.
    pub fn pending(&self) -> usize {
        self.sources
            .values()
            .filter(|source| matches!(source, Source::Queued | Source::Loading(_)))
            .count()
    }

    /// Relève les décodages terminés, lance les suivants et renvoie les échecs.
    pub fn poll(&mut self, ctx: &Context) -> Vec<String> {
        let mut errors = Vec::new();
        let mut workers = 0;
        for (path, source) in &mut self.sources {
            let Source::Loading(receiver) = source else {
                continue;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    workers += 1;
                    continue;
                }
                Err(TryRecvError::Disconnected) => Err("le décodeur s'est arrêté".to_owned()),
            };
            *source = match result {
                Ok(audio) => Source::Ready(audio),
                Err(error) => {
                    errors.push(format!("{} : {error}", file_name(path)));
                    Source::Failed
                }
            };
        }
        for (path, source) in &mut self.sources {
            if workers >= MAX_WORKERS {
                break;
            }
            if matches!(source, Source::Queued) {
                *source = Source::Loading(spawn_decoder(path, self.sample_rate, ctx));
                workers += 1;
            }
        }
        errors
    }

    #[cfg(test)]
    pub fn insert(&mut self, path: &Path, audio: LoadedAudio) {
        self.sources.insert(path.to_owned(), Source::Ready(audio));
    }
}

/// Décode et calcule la forme d'onde sur un thread de travail.
fn spawn_decoder(
    path: &Path,
    sample_rate: u32,
    ctx: &Context,
) -> Receiver<Result<LoadedAudio, String>> {
    let (sender, receiver) = channel();
    let (path, ctx) = (path.to_owned(), ctx.clone());
    std::thread::spawn(move || {
        let loaded = load_clip(&path, sample_rate)
            .map(|clip| LoadedAudio::new(clip, sample_rate))
            .map_err(|error| error.to_string());
        // Le récepteur a disparu si le projet a été fermé entre-temps.
        let _ = sender.send(loaded);
        ctx.request_repaint();
    });
    receiver
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_fails_once_and_can_be_retried() {
        let ctx = Context::default();
        let path = Path::new("introuvable.wav");
        let mut media = Media::default();
        media.set_sample_rate(48_000);
        media.request(path);
        assert_eq!(media.pending(), 1);
        let errors = loop {
            let errors = media.poll(&ctx);
            if !errors.is_empty() {
                break errors;
            }
            std::thread::yield_now();
        };
        assert!(errors[0].starts_with("introuvable.wav : "), "{errors:?}");
        assert!(media.has_failed(path) && media.pending() == 0);
        assert!(media.poll(&ctx).is_empty());
        media.request(path);
        assert_eq!(media.pending(), 1);
    }
}

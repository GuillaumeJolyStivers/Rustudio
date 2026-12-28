//! Fichiers audio décodés, partagés par tous les clips qui les utilisent.

use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::{AudioClip, Drum};
use daw_io::load_clip;
use eframe::egui::Context;

use crate::detail::{Detail, Window};
use crate::kit::{Kit, Sound};
use crate::waveform::{BASE_BIN, Extent, Waveform, WaveformBuilder};

/// Décodages simultanés : au-delà, le disque sature.
const MAX_WORKERS: usize = 4;

/// Clip au taux du moteur, avec sa forme d'onde.
pub struct LoadedAudio {
    pub clip: Arc<AudioClip>,
    waveform: Waveform,
    detail: Detail,
    pub sample_rate: u32,
}

impl LoadedAudio {
    fn new(clip: AudioClip, waveform: Waveform, sample_rate: u32) -> Self {
        Self {
            clip: Arc::new(clip),
            waveform,
            detail: Detail::default(),
            sample_rate,
        }
    }

    #[cfg(test)]
    pub fn in_memory(clip: AudioClip, sample_rate: u32) -> Self {
        let mut waveform = WaveformBuilder::new();
        let (left, right) = clip.samples().unwrap();
        waveform.push(left, right);
        Self::new(clip, waveform.finish(), sample_rate)
    }

    /// Prépare le dessin de `frames` à raison de `step` échantillons par colonne.
    pub fn view(&self, frames: Range<usize>, step: f64, ctx: &Context) -> WaveformView<'_> {
        let close = step < BASE_BIN as f64 && self.clip.samples().is_none();
        WaveformView {
            audio: self,
            window: close
                .then(|| self.detail.window(&self.clip, frames, ctx))
                .flatten(),
        }
    }

    /// Crête de `frames`, tous canaux confondus.
    pub fn peak(&self, frames: Range<usize>) -> f32 {
        let Some((left, right)) = self.clip.samples() else {
            return self.waveform.peak(frames);
        };
        let end = frames.end.min(left.len());
        let range = frames.start.min(end)..end;
        let samples = left[range.clone()].iter().chain(&right[range]);
        samples.fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    pub fn duration(&self) -> f64 {
        self.clip.frames() as f64 / f64::from(self.sample_rate)
    }
}

/// Forme d'onde au meilleur niveau de détail disponible.
pub struct WaveformView<'a> {
    audio: &'a LoadedAudio,
    window: Option<Arc<Window>>,
}

impl WaveformView<'_> {
    /// Extrêmes sur `frames`, `None` hors du clip.
    pub fn extent(&self, frames: Range<usize>) -> Option<Extent> {
        if frames.len() < BASE_BIN {
            if let Some((left, right)) = self.audio.clip.samples() {
                let range = frames.start..frames.end.min(left.len());
                return (!range.is_empty())
                    .then(|| Extent::of_samples(&left[range.clone()], &right[range]));
            }
            if let Some(extent) = self.window.as_ref().and_then(|w| w.extent(frames.clone())) {
                return Some(extent);
            }
        }
        self.audio.waveform.extent(frames)
    }
}

/// Décodage en cours. Le détruire l'abandonne.
struct Loading {
    result: Receiver<Result<LoadedAudio, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

enum Source {
    Queued,
    Loading(Loading),
    Ready(LoadedAudio),
    Failed,
}

#[derive(Default)]
pub struct Media {
    sample_rate: u32,
    sources: HashMap<PathBuf, Source>,
    /// Sons calculés de la batterie intégrée.
    drums: HashMap<Drum, Arc<AudioClip>>,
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
            self.drums.clear();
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

    /// Prépare les sons d'un kit. Sans effet sur ceux qui sont déjà là ou qui ont
    /// échoué ; à appeler souvent.
    pub fn prepare(&mut self, kit: &Kit) {
        for pad in &kit.pads {
            match &pad.sound {
                Sound::File(path) => self.prepare_file(path),
                Sound::Drum(drum) => {
                    let rate = self.sample_rate;
                    let sound = self.drums.entry(*drum);
                    sound.or_insert_with(|| Arc::new(drum.render(rate)));
                }
            }
        }
    }

    /// Comme `request`, mais ne réessaie pas après un échec : à appeler souvent.
    pub fn prepare_file(&mut self, path: &Path) {
        if !self.sources.contains_key(path) {
            self.request(path);
        }
    }

    /// Son d'un kit, s'il est prêt et assez court pour être joué ainsi.
    pub fn sound(&self, sound: &Sound) -> Option<Arc<AudioClip>> {
        let clip = match sound {
            Sound::File(path) => &self.get(path)?.clip,
            Sound::Drum(drum) => self.drums.get(drum)?,
        };
        clip.samples().is_some().then(|| Arc::clone(clip))
    }

    /// Oublie un fichier.
    pub fn forget(&mut self, path: &Path) {
        self.sources.remove(path);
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
            let Source::Loading(loading) = source else {
                continue;
            };
            let result = match loading.result.try_recv() {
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
fn spawn_decoder(path: &Path, sample_rate: u32, ctx: &Context) -> Loading {
    let (sender, result) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancelled);
    let (path, ctx) = (path.to_owned(), ctx.clone());
    std::thread::spawn(move || {
        let mut waveform = WaveformBuilder::new();
        let loaded = load_clip(&path, sample_rate, &mut |left, right| {
            waveform.push(left, right);
            if stop.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        let loaded = loaded
            .map(|clip| LoadedAudio::new(clip, waveform.finish(), sample_rate))
            .map_err(|error| error.to_string());
        // Le récepteur a disparu si le projet a été fermé entre-temps.
        let _ = sender.send(loaded);
        ctx.request_repaint();
    });
    Loading { result, cancelled }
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

//! Fichiers audio décodés, partagés par tous les clips qui les utilisent.

use daw_core::tr;
use std::collections::{HashMap, HashSet};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::sound::SOURCES;
use daw_core::{AudioClip, Drum};
use daw_io::{Attack, AttackFinder, Shape, load_shaped};
use eframe::egui::Context;

use crate::detail::{Detail, Window};
use crate::kit::{Kit, Sound};
use crate::project::Clip;
use crate::sounds::SoundSlot;
use crate::waveform::{BASE_BIN, Extent, Waveform, WaveformBuilder};

/// Décodages simultanés : au-delà, le disque sature.
const MAX_WORKERS: usize = 4;

/// Clip au taux du moteur, avec sa forme d'onde.
pub struct LoadedAudio {
    pub clip: Arc<AudioClip>,
    waveform: Waveform,
    detail: Detail,
    /// Dans l'ordre.
    pub attacks: Vec<Attack>,
    pub sample_rate: u32,
}

impl LoadedAudio {
    fn new(clip: AudioClip, waveform: Waveform, attacks: Vec<Attack>, sample_rate: u32) -> Self {
        Self {
            clip: Arc::new(clip),
            waveform,
            detail: Detail::default(),
            attacks,
            sample_rate,
        }
    }

    #[cfg(test)]
    pub fn in_memory(clip: AudioClip, sample_rate: u32) -> Self {
        let mut waveform = WaveformBuilder::new();
        let (left, right) = clip.samples().unwrap();
        waveform.push(left, right);
        let mut finder = AttackFinder::new(sample_rate);
        finder.push(left, right);
        Self::new(clip, waveform.finish(), finder.finish(), sample_rate)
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

/// Un fichier, d'abord tel quel, puis avec chaque durée et hauteur demandées.
type Variants = Vec<(Shape, Source)>;

#[derive(Default)]
pub struct Media {
    sample_rate: u32,
    sources: HashMap<PathBuf, Variants>,
    /// Sons calculés de la batterie intégrée.
    drums: HashMap<Drum, Arc<AudioClip>>,
}

impl Media {
    /// Change le taux du moteur ; tout ce qui était décodé à un autre taux est
    /// remis en file.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            for (_, source) in self.sources.values_mut().flatten() {
                *source = Source::Queued;
            }
            self.drums.clear();
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Demande un fichier. Sans effet s'il est déjà là ; réessaie après un échec.
    pub fn request(&mut self, path: &Path) {
        let variants = self.sources.entry(path.to_owned());
        let variants = variants.or_insert_with(|| vec![(Shape::default(), Source::Queued)]);
        for (_, source) in variants {
            if matches!(source, Source::Failed) {
                *source = Source::Queued;
            }
        }
    }

    /// Prépare les sons étirés de ces clips, sans réessayer après un échec, et oublie ceux
    /// qui ne servent plus. À appeler souvent.
    pub fn prepare_shapes<'a>(&mut self, clips: impl Iterator<Item = &'a Clip>) {
        let mut used = HashSet::new();
        for (path, shape) in clips.flat_map(Clip::sounds) {
            if !shape.is_plain() && used.insert((path, shape.clone())) {
                self.prepare_file(path);
                if let Some(variants) = self.sources.get_mut(path)
                    && !variants.iter().any(|(known, _)| *known == shape)
                {
                    variants.push((shape, Source::Queued));
                }
            }
        }
        for (path, variants) in &mut self.sources {
            if variants.len() > 1 {
                variants.retain(|(shape, _)| {
                    shape.is_plain() || used.contains(&(path.as_path(), shape.clone()))
                });
            }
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

    /// De même pour les fichiers d'un son.
    pub fn prepare_sound(&mut self, slot: &SoundSlot) {
        for path in slot.files() {
            self.prepare_file(path);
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

    /// Fichiers qu'un son joue, s'ils sont prêts et assez courts.
    pub fn clips_of(&self, slot: &SoundSlot) -> [Option<Arc<AudioClip>>; SOURCES] {
        std::array::from_fn(|rank| {
            let clip = &self.get(slot.played_file(rank)?)?.clip;
            clip.samples().is_some().then(|| Arc::clone(clip))
        })
    }

    /// Oublie un fichier.
    pub fn forget(&mut self, path: &Path) {
        self.sources.remove(path);
    }

    /// Oublie tous les fichiers.
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    fn source(&self, path: &Path, shape: &Shape) -> Option<&Source> {
        let mut variants = self.sources.get(path)?.iter();
        variants.find(|(known, _)| known == shape).map(|(_, s)| s)
    }

    fn variant(&self, path: &Path, shape: &Shape) -> Option<&LoadedAudio> {
        match self.source(path, shape) {
            Some(Source::Ready(audio)) => Some(audio),
            _ => None,
        }
    }

    /// Le fichier tel quel.
    pub fn get(&self, path: &Path) -> Option<&LoadedAudio> {
        self.variant(path, &Shape::default())
    }

    /// Le son que joue un clip audio, à sa durée et à sa hauteur.
    pub fn of_clip(&self, clip: &Clip) -> Option<&LoadedAudio> {
        self.variant(&clip.source, &clip.stretch.shape())
    }

    /// Durée du fichier d'un clip, une fois étiré.
    pub fn sound_of(&self, clip: &Clip) -> Option<f64> {
        let audio = self.get(&clip.source)?;
        Some(clip.stretch.lasting(audio.duration()))
    }

    /// Vrai si seul l'étirement du clip manque encore.
    pub fn is_stretching(&self, clip: &Clip) -> bool {
        let shape = clip.stretch.shape();
        !clip.is_midi()
            && !shape.is_plain()
            && self.get(&clip.source).is_some()
            && !matches!(
                self.source(&clip.source, &shape),
                Some(Source::Ready(_) | Source::Failed)
            )
    }

    pub fn has_failed(&self, path: &Path) -> bool {
        let variants = self.sources.get(path);
        let mut variants = variants.into_iter().flatten();
        variants.any(|(_, source)| matches!(source, Source::Failed))
    }

    /// Fichiers encore en file ou en cours de décodage.
    pub fn pending(&self) -> usize {
        self.sources
            .values()
            .flatten()
            .filter(|(_, source)| matches!(source, Source::Queued | Source::Loading(_)))
            .count()
    }

    /// Relève les décodages terminés, lance les suivants et renvoie les échecs.
    pub fn poll(&mut self, ctx: &Context) -> Vec<String> {
        let mut errors = Vec::new();
        let mut workers = 0;
        let sources = self.sources.iter_mut();
        for (path, source) in
            sources.flat_map(|(path, all)| all.iter_mut().map(move |v| (path, &mut v.1)))
        {
            let Source::Loading(loading) = source else {
                continue;
            };
            let result = match loading.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    workers += 1;
                    continue;
                }
                Err(TryRecvError::Disconnected) => {
                    Err(tr!("le décodeur s'est arrêté", "the decoder has stopped").to_owned())
                }
            };
            *source = match result {
                Ok(audio) => Source::Ready(audio),
                Err(error) => {
                    let error = format!("{} : {error}", file_name(path));
                    // Le fichier et ses variantes échouent ensemble.
                    if !errors.contains(&error) {
                        errors.push(error);
                    }
                    Source::Failed
                }
            };
        }
        // Les fichiers d'abord, puis ce qu'on en tire.
        let mut queued: Vec<_> = self
            .sources
            .iter_mut()
            .flat_map(|(path, all)| all.iter_mut().map(move |v| (path, v)))
            .filter(|(_, (_, source))| matches!(source, Source::Queued))
            .collect();
        queued.sort_by_key(|(_, (shape, _))| !shape.is_plain());
        for (path, (shape, source)) in queued {
            if workers < MAX_WORKERS {
                *source =
                    Source::Loading(spawn_decoder(path, self.sample_rate, shape.clone(), ctx));
                workers += 1;
            }
        }
        errors
    }

    #[cfg(test)]
    pub fn insert(&mut self, path: &Path, audio: LoadedAudio) {
        self.insert_shaped(path, Shape::default(), audio);
    }

    #[cfg(test)]
    pub fn insert_shaped(&mut self, path: &Path, shape: Shape, audio: LoadedAudio) {
        let variants = self.sources.entry(path.to_owned()).or_default();
        variants.retain(|(known, _)| *known != shape);
        variants.push((shape, Source::Ready(audio)));
    }
}

/// Décode et calcule la forme d'onde sur un thread de travail.
fn spawn_decoder(path: &Path, sample_rate: u32, shape: Shape, ctx: &Context) -> Loading {
    let (sender, result) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancelled);
    let (path, ctx) = (path.to_owned(), ctx.clone());
    std::thread::spawn(move || {
        let mut waveform = WaveformBuilder::new();
        let mut finder = AttackFinder::new(sample_rate);
        let loaded = load_shaped(&path, sample_rate, shape, &mut |left, right| {
            waveform.push(left, right);
            finder.push(left, right);
            if stop.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        let loaded = loaded
            .map(|clip| LoadedAudio::new(clip, waveform.finish(), finder.finish(), sample_rate))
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

/// Nom acceptable pour un fichier sur les trois systèmes.
pub fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(60)
        .collect();
    // Windows refuse aussi un point final.
    name.trim().trim_end_matches('.').to_owned()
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

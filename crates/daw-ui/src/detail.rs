//! Échantillons d'un clip sur disque pour l'affichage très agrandi, lus en
//! arrière-plan : l'interface n'attend jamais le disque.

use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use daw_core::AudioClip;
use eframe::egui::Context;

use crate::waveform::Extent;

/// Passages gardés : plusieurs clips peuvent montrer le même fichier.
const MAX_WINDOWS: usize = 8;

pub struct Window {
    start: usize,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Window {
    fn covers(&self, frames: &Range<usize>) -> bool {
        self.start <= frames.start && frames.end <= self.start + self.left.len()
    }

    /// `None` hors du passage.
    pub fn extent(&self, frames: Range<usize>) -> Option<Extent> {
        let end = frames.end.min(self.start + self.left.len());
        let range = frames.start.checked_sub(self.start)?..end.checked_sub(self.start)?;
        let (left, right) = (self.left.get(range.clone())?, self.right.get(range)?);
        (!left.is_empty()).then(|| Extent::of_samples(left, right))
    }
}

#[derive(Default)]
struct State {
    /// Du plus ancien au plus récent.
    windows: Vec<Arc<Window>>,
    loading: bool,
    /// Après une erreur de lecture, les cases suffisent.
    failed: bool,
}

#[derive(Default)]
pub struct Detail(Arc<Mutex<State>>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Detail {
    /// Passage contenant `frames`. S'il n'est pas encore lu, le demande et renvoie
    /// `None` ; l'écran sera redessiné à son arrivée.
    pub fn window(
        &self,
        clip: &Arc<AudioClip>,
        frames: Range<usize>,
        ctx: &Context,
    ) -> Option<Arc<Window>> {
        let frames = frames.start..frames.end.min(clip.frames());
        if frames.is_empty() {
            return None;
        }
        let mut state = lock(&self.0);
        if let Some(index) = state.windows.iter().position(|w| w.covers(&frames)) {
            let window = state.windows.remove(index);
            state.windows.push(Arc::clone(&window));
            return Some(window);
        }
        if !state.loading && !state.failed {
            state.loading = true;
            // Une marge de chaque côté, pour défiler sans relire à chaque image.
            let start = frames.start.saturating_sub(frames.len());
            let range = start..frames.end + frames.len();
            let (shared, clip, ctx) = (Arc::clone(&self.0), Arc::clone(clip), ctx.clone());
            std::thread::spawn(move || {
                let read = clip.read_disk(range);
                let mut state = lock(&shared);
                state.loading = false;
                if let Some(Ok((left, right))) = read {
                    if state.windows.len() >= MAX_WINDOWS {
                        state.windows.remove(0);
                    }
                    state.windows.push(Arc::new(Window { start, left, right }));
                } else {
                    state.failed = true;
                }
                drop(state);
                ctx.request_repaint();
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::SampleSource;
    use std::io;

    struct Ramp;

    impl SampleSource for Ramp {
        fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()> {
            for (index, sample) in samples.iter_mut().enumerate() {
                *sample = (frame as usize + index) as f32;
            }
            Ok(())
        }
    }

    #[test]
    fn a_window_arrives_later_and_serves_its_neighbours() {
        let clip = Arc::new(AudioClip::from_disk(Arc::new(Ramp), 10_000, 1));
        let (detail, ctx) = (Detail::default(), Context::default());
        assert!(detail.window(&clip, 9_000..9_900, &ctx).is_none());
        let window = loop {
            if let Some(window) = detail.window(&clip, 9_000..9_900, &ctx) {
                break window;
            }
            std::thread::yield_now();
        };
        let extent = window.extent(9_500..9_503).unwrap();
        assert_eq!((extent.min, extent.max), (9_500.0, 9_502.0));
        assert!(window.extent(10_000..10_001).is_none());
        // La marge couvre un défilement, jusqu'à la fin du clip.
        assert!(detail.window(&clip, 8_500..12_000, &ctx).is_some());
        assert!(detail.window(&clip, 100..200, &ctx).is_none());
    }
}

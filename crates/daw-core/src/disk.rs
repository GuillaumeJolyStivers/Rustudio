//! Clip lu depuis le disque : seules quelques pages sont en mémoire.
//!
//! Un thread disque remplit les pages ; le thread audio les copie sans jamais
//! attendre. Chaque page porte une étiquette relue après la copie : si la page a
//! été recyclée entre-temps, la lecture est rejetée. Les échantillons sont des
//! atomiques, donc aucun `unsafe` ni verrou n'est nécessaire côté audio.

use std::fmt;
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const PAGE_FRAMES: usize = 8192;
/// Plafond par clip : 32 Mo en stéréo, jamais atteint par une lecture ordinaire.
const MAX_SLOTS: usize = 512;

/// Accès bloquant à des échantillons, au taux du moteur.
pub trait SampleSource: Send + Sync {
    /// Remplit `samples`, entrelacés, à partir de l'échantillon `frame`.
    fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()>;
}

/// Emplacement mémoire d'une page.
struct Slot {
    /// 0 : en cours d'écriture. Sinon page + 1 en bas, version en haut : la même
    /// page rechargée n'a pas la même étiquette.
    tag: AtomicU64,
    samples: Box<[AtomicU32]>,
}

/// Contenu d'un emplacement, vu du thread disque.
struct Owner {
    page: usize,
    version: u32,
    wanted_at: Instant,
}

/// Résultat d'une demande de page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fetch {
    AlreadyThere,
    Loaded,
    /// Toutes les pages en mémoire sont encore utiles.
    Full,
}

pub(crate) struct DiskClip {
    source: Arc<dyn SampleSource>,
    frames: usize,
    channels: usize,
    /// Pour chaque page, son emplacement + 1, ou 0 si elle est absente.
    table: Box<[AtomicU32]>,
    /// Alloués au besoin, par le thread disque seulement.
    slots: Box<[OnceLock<Slot>]>,
    /// Jamais verrouillé par le thread audio.
    owners: Mutex<Vec<Owner>>,
}

impl fmt::Debug for DiskClip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiskClip")
            .field("frames", &self.frames)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl DiskClip {
    pub fn new(source: Arc<dyn SampleSource>, frames: usize, channels: usize) -> Self {
        let pages = frames.div_ceil(PAGE_FRAMES);
        Self {
            source,
            frames,
            channels: channels.clamp(1, 2),
            table: (0..pages).map(|_| AtomicU32::new(0)).collect(),
            slots: (0..pages.min(MAX_SLOTS)).map(|_| OnceLock::new()).collect(),
            owners: Mutex::new(Vec::new()),
        }
    }

    /// Même fichier, mais ses propres pages : un export ne dérange pas la lecture.
    pub fn detached(&self) -> Self {
        Self::new(Arc::clone(&self.source), self.frames, self.channels)
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Pages qui recouvrent `frames`.
    pub fn pages(frames: Range<usize>) -> Range<usize> {
        frames.start / PAGE_FRAMES..frames.end.div_ceil(PAGE_FRAMES)
    }

    pub fn page_start(page: usize) -> usize {
        page * PAGE_FRAMES
    }

    /// Emplacement d'une page et son étiquette, si elle est en mémoire. Temps réel.
    fn find(&self, page: usize) -> Option<(&Slot, u64)> {
        let index = self.table.get(page)?.load(Ordering::Acquire) as usize;
        let slot = self.slots.get(index.checked_sub(1)?)?.get()?;
        let tag = slot.tag.load(Ordering::Acquire);
        (tag as u32 as usize == page + 1).then_some((slot, tag))
    }

    /// Temps réel.
    pub fn is_ready(&self, frames: Range<usize>) -> bool {
        Self::pages(frames).all(|page| self.find(page).is_some())
    }

    /// Copie à partir de `from`. Une page absente donne du silence. Temps réel.
    pub fn read(&self, from: usize, left: &mut [f32], right: &mut [f32]) {
        let mut done = 0;
        while done < left.len() {
            let (page, first) = ((from + done) / PAGE_FRAMES, (from + done) % PAGE_FRAMES);
            let count = (PAGE_FRAMES - first).min(left.len() - done);
            let left = &mut left[done..done + count];
            let right = &mut right[done..done + count];
            if !self.read_page(page, first, left, right) {
                left.fill(0.0);
                right.fill(0.0);
            }
            done += count;
        }
    }

    fn read_page(&self, page: usize, first: usize, left: &mut [f32], right: &mut [f32]) -> bool {
        let Some((slot, tag)) = self.find(page) else {
            return false;
        };
        let load = |sample: &AtomicU32| f32::from_bits(sample.load(Ordering::Relaxed));
        let samples = slot.samples[first * self.channels..].chunks_exact(self.channels);
        for ((left, right), frame) in left.iter_mut().zip(right).zip(samples) {
            *left = load(&frame[0]);
            *right = frame.get(1).map_or(*left, load);
        }
        // Les copies ci-dessus précèdent cette relecture.
        fence(Ordering::Acquire);
        slot.tag.load(Ordering::Relaxed) == tag
    }

    /// Lit directement le fichier, sans passer par les pages. Bloquant.
    pub fn read_source(&self, frames: Range<usize>) -> io::Result<(Vec<f32>, Vec<f32>)> {
        let end = frames.end.min(self.frames);
        let start = frames.start.min(end);
        let mut samples = vec![0.0; (end - start) * self.channels];
        self.source.read(start as u64, &mut samples)?;
        let channel = |index| samples.iter().skip(index).step_by(self.channels);
        let left = channel(0).copied().collect();
        Ok((left, channel(self.channels - 1).copied().collect()))
    }

    /// Garantit la présence d'une page. Bloquant. Ne recycle que des pages qui ne
    /// sont plus demandées depuis `hold`. Après une erreur de lecture la page est
    /// installée, silencieuse : la lecture ne doit pas l'attendre sans fin.
    pub fn fetch(&self, page: usize, now: Instant, hold: Duration) -> io::Result<Fetch> {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        let index = self.table[page].load(Ordering::Relaxed) as usize;
        if index > 0 {
            owners[index - 1].wanted_at = now;
            return Ok(Fetch::AlreadyThere);
        }
        let oldest = owners
            .iter()
            .enumerate()
            .filter(|(_, owner)| now.saturating_duration_since(owner.wanted_at) > hold)
            .min_by_key(|(_, owner)| owner.wanted_at)
            .map(|(index, _)| index);
        let index = match oldest {
            Some(index) => index,
            None if owners.len() < self.slots.len() => owners.len(),
            None => return Ok(Fetch::Full),
        };

        let first = Self::page_start(page);
        let count = PAGE_FRAMES.min(self.frames - first) * self.channels;
        let mut samples = vec![0.0; count];
        let result = self.source.read(first as u64, &mut samples);
        if result.is_err() {
            samples.fill(0.0);
        }

        let slot = self.slots[index].get_or_init(|| Slot {
            tag: AtomicU64::new(0),
            samples: (0..PAGE_FRAMES * self.channels)
                .map(|_| AtomicU32::new(0))
                .collect(),
        });
        let mut version = 0;
        if let Some(owner) = owners.get(index) {
            self.table[owner.page].store(0, Ordering::Relaxed);
            version = owner.version.wrapping_add(1);
        }
        slot.tag.store(0, Ordering::Relaxed);
        // Un lecteur qui voit un nouvel échantillon verra aussi l'étiquette à 0.
        fence(Ordering::Release);
        for (target, sample) in slot.samples.iter().zip(&samples) {
            target.store(sample.to_bits(), Ordering::Relaxed);
        }
        let tag = u64::from(version) << 32 | (page as u64 + 1);
        slot.tag.store(tag, Ordering::Release);
        self.table[page].store(index as u32 + 1, Ordering::Release);

        let owner = Owner {
            page,
            version,
            wanted_at: now,
        };
        match owners.get_mut(index) {
            Some(old) => *old = owner,
            None => owners.push(owner),
        }
        result.map(|()| Fetch::Loaded)
    }

    #[cfg(test)]
    pub fn slots_in_use(&self) -> usize {
        self.owners.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Chaque échantillon vaut sa position ; à droite, l'opposé.
    struct Ramp;

    impl SampleSource for Ramp {
        fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()> {
            for (index, pair) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                pair[0] = (frame + index as u64) as f32;
                pair[1] = -pair[0];
            }
            Ok(())
        }
    }

    #[test]
    fn pages_are_recycled_only_when_unwanted() {
        let clip = DiskClip::new(Arc::new(Ramp), PAGE_FRAMES * 10 + 5, 2);
        let start = Instant::now();
        let hold = Duration::from_millis(100);
        assert!(!clip.is_ready(0..1));
        for page in 0..3 {
            assert_eq!(clip.fetch(page, start, hold).unwrap(), Fetch::Loaded);
        }
        let later = start + hold * 2;
        assert_eq!(clip.fetch(1, later, hold).unwrap(), Fetch::AlreadyThere);
        assert_eq!(clip.fetch(10, later, hold).unwrap(), Fetch::Loaded);
        assert_eq!(clip.fetch(9, later, hold).unwrap(), Fetch::Loaded);
        assert_eq!(clip.slots_in_use(), 3);
        assert!(clip.is_ready(PAGE_FRAMES..PAGE_FRAMES * 2));
        assert!(clip.is_ready(PAGE_FRAMES * 9..PAGE_FRAMES * 10 + 5));
        assert!(!clip.is_ready(0..1) && !clip.is_ready(PAGE_FRAMES * 2..PAGE_FRAMES * 2 + 1));

        // À cheval sur une page absente et une page présente.
        let (mut left, mut right) = ([9.0; 4], [9.0; 4]);
        clip.read(PAGE_FRAMES - 2, &mut left, &mut right);
        let first = PAGE_FRAMES as f32;
        assert_eq!(left, [0.0, 0.0, first, first + 1.0]);
        assert_eq!(right, [0.0, 0.0, -first, -first - 1.0]);
    }

    /// Un lecteur et un thread disque qui recycle sans cesse le même emplacement :
    /// chaque lecture est soit exacte, soit silencieuse, jamais un mélange.
    #[test]
    fn a_recycled_page_is_never_read_as_another() {
        let clip = DiskClip::new(Arc::new(Ramp), PAGE_FRAMES * 4, 2);
        let done = AtomicBool::new(false);
        let mut hits = 0;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                for step in 0..4_000 {
                    let now = start + Duration::from_millis(step);
                    clip.fetch(step as usize % 4, now, Duration::ZERO).unwrap();
                }
                done.store(true, Ordering::Relaxed);
            });
            let mut from = 1;
            while !done.load(Ordering::Relaxed) {
                from = (from * 7 + 13) % (PAGE_FRAMES * 4 - 128);
                let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
                clip.read(from, &mut left, &mut right);
                for (index, (left, right)) in left.iter().zip(&right).enumerate() {
                    let expected = (from + index) as f32;
                    assert!(*left == expected || *left == 0.0, "{left} pour {expected}");
                    assert_eq!(*right, -left);
                    hits += usize::from(*left == expected);
                }
            }
        });
        assert_eq!(clip.slots_in_use(), 1);
        assert!(hits > 0);
    }
}

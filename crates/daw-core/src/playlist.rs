use crate::tr;
use std::f32::consts::FRAC_PI_2;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::clip::AudioClip;
use crate::control::{ControlPoint, Lane, lanes};
use crate::disk::{DiskClip, Fetch};
use crate::engine::INTERNAL_BLOCK;
use crate::synth::Note;
use crate::volume::VolumeLine;

/// Fondu appliqué aux bords créés par une coupe ou un rognage.
const EDGE_FADE_FRAMES: usize = 128;

/// Portion d'un clip placée sur la timeline. Positions en échantillons.
#[derive(Debug, Clone)]
pub struct Region {
    pub clip: Arc<AudioClip>,
    /// Position sur la timeline.
    pub start: u64,
    /// Premier échantillon lu dans le clip.
    pub offset: usize,
    pub length: usize,
    /// Durée des fondus choisis par l'utilisateur ; 0 : aucun.
    pub fade_in: usize,
    pub fade_out: usize,
    /// Négatif : le signal est aussi inversé.
    pub gain: f32,
    /// Volume dessiné, compté depuis le début du clip audio.
    pub volume: Option<Arc<VolumeLine>>,
}

/// Gain d'un fondu selon son avancement, de 0 à 1. Puissance constante : deux
/// clips différents qui se croisent gardent le même volume.
pub fn fade_curve(progress: f32) -> f32 {
    if progress >= 1.0 {
        1.0
    } else {
        (progress.max(0.0) * FRAC_PI_2).sin()
    }
}

impl Region {
    fn end(&self) -> u64 {
        self.start.saturating_add(self.length as u64)
    }

    /// Vrai si `next` prolonge exactement cette région (clip coupé en deux).
    /// Un échantillon d'écart est toléré : il vient des arrondis.
    fn continues_into(&self, next: &Region) -> bool {
        Arc::ptr_eq(&self.clip, &next.clip)
            && self.gain == next.gain
            && self.volume == next.volume
            && next.start.abs_diff(self.end()) <= 1
            && next.offset.abs_diff(self.offset + self.length) <= 1
    }
}

#[derive(Debug, Clone)]
struct PlacedRegion {
    region: Region,
    /// Fondu très court contre les clics, à défaut de fondu choisi.
    soft_start: bool,
    soft_end: bool,
}

/// Contenu d'une piste, immuable : modifier une piste, c'est lui donner une
/// nouvelle liste. Les régions qui se chevauchent sont additionnées.
#[derive(Debug)]
pub struct Playlist {
    regions: Vec<PlacedRegion>,
    /// Triées par départ.
    notes: Vec<Note>,
    /// Fin de la dernière note, 0 s'il n'y en a pas. Calculée ici, et non sur le
    /// thread audio.
    notes_end: u64,
    lanes: Vec<Lane>,
    end: u64,
}

impl Playlist {
    /// Ramène chaque région aux limites de son clip et choisit les fondus de bord :
    /// aucun aux extrémités naturelles d'un fichier ni entre deux moitiés
    /// restées jointives, pour que couper un clip soit inaudible.
    pub fn new(mut regions: Vec<Region>) -> Self {
        for region in &mut regions {
            region.offset = region.offset.min(region.clip.frames());
            region.length = region.length.min(region.clip.frames() - region.offset);
            // Un fondu choisi mais minuscule ne doit pas réintroduire un clic.
            for fade in [&mut region.fade_in, &mut region.fade_out] {
                if *fade > 0 {
                    *fade = (*fade).max(EDGE_FADE_FRAMES);
                }
            }
        }
        regions.retain(|region| region.length > 0);
        let placed = regions
            .iter()
            .map(|region| PlacedRegion {
                soft_start: region.offset > 0
                    && !regions.iter().any(|other| other.continues_into(region)),
                soft_end: region.offset + region.length < region.clip.frames()
                    && !regions.iter().any(|other| region.continues_into(other)),
                region: region.clone(),
            })
            .collect();
        Self {
            regions: placed,
            notes: Vec::new(),
            notes_end: 0,
            lanes: Vec::new(),
            end: regions.iter().map(Region::end).max().unwrap_or(0),
        }
    }

    /// Ajoute des notes, jouées par l'instrument de la piste.
    pub fn with_notes(mut self, mut notes: Vec<Note>) -> Self {
        notes.retain(|note| note.length > 0);
        notes.sort_by_key(|note| note.start);
        self.notes_end = notes.iter().map(Note::end).max().unwrap_or(0);
        self.notes = notes;
        self
    }

    /// Ajoute les courbes des contrôleurs, suivies par l'instrument de la piste.
    pub fn with_controls(mut self, points: Vec<ControlPoint>) -> Self {
        self.lanes = lanes(points);
        self
    }

    pub(crate) fn lanes(&self) -> &[Lane] {
        &self.lanes
    }

    pub(crate) fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// Un clip entier, à partir de `start`.
    pub fn single(clip: Arc<AudioClip>, start: u64) -> Self {
        let length = clip.frames();
        Self::new(vec![Region {
            clip,
            start,
            offset: 0,
            length,
            fade_in: 0,
            fade_out: 0,
            gain: 1.0,
            volume: None,
        }])
    }

    pub(crate) fn reads_disk(&self) -> bool {
        self.regions
            .iter()
            .any(|placed| placed.region.clip.as_disk().is_some())
    }

    /// Clips sur disque recouvrant `range`, et la partie qui en sera lue.
    fn disk_parts(
        &self,
        range: &Range<u64>,
    ) -> impl Iterator<Item = (&Region, &DiskClip, Range<usize>)> {
        let range = range.clone();
        self.regions.iter().filter_map(move |placed| {
            let region = &placed.region;
            let clip = region.clip.as_disk()?;
            let from = range.start.max(region.start);
            let to = range.end.min(region.end());
            let frame = |position: u64| region.offset + (position - region.start) as usize;
            (from < to).then(|| (region, clip, frame(from)..frame(to)))
        })
    }

    /// Vrai si tout ce que `range` demande est en mémoire. Temps réel.
    pub(crate) fn is_ready(&self, range: &Range<u64>) -> bool {
        self.disk_parts(range)
            .all(|(_, clip, frames)| clip.is_ready(frames))
    }

    /// Énumère les pages utiles à `range`, avec leur distance depuis son début.
    pub(crate) fn disk_pages<'a>(
        &'a self,
        range: &Range<u64>,
        mut visit: impl FnMut(&'a DiskClip, usize, u64),
    ) {
        for (region, clip, frames) in self.disk_parts(range) {
            for page in DiskClip::pages(frames) {
                let first = DiskClip::page_start(page).saturating_sub(region.offset);
                let position = region.start + first as u64;
                visit(clip, page, position.saturating_sub(range.start));
            }
        }
    }

    /// Charge tout ce que `range` demande. Bloquant.
    pub(crate) fn load(&self, range: &Range<u64>) -> io::Result<()> {
        let now = Instant::now();
        for (_, clip, frames) in self.disk_parts(range) {
            for page in DiskClip::pages(frames) {
                if clip.fetch(page, now, Duration::ZERO)? == Fetch::Full {
                    return Err(io::Error::other(tr!(
                        "trop de clips superposés",
                        "too many overlapping clips"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Copie dont les clips sur disque ont leurs propres pages.
    pub(crate) fn detached(&self) -> Self {
        let mut copies: Vec<(*const AudioClip, Arc<AudioClip>)> = Vec::new();
        let mut regions = self.regions.clone();
        for placed in &mut regions {
            let clip = &mut placed.region.clip;
            let original = Arc::as_ptr(clip);
            if let Some((_, copy)) = copies.iter().find(|(from, _)| *from == original) {
                *clip = Arc::clone(copy);
            } else if let Some(copy) = clip.detached() {
                *clip = Arc::new(copy);
                copies.push((original, Arc::clone(clip)));
            }
        }
        Self {
            regions,
            notes: self.notes.clone(),
            notes_end: self.notes_end,
            lanes: self.lanes.clone(),
            end: self.end,
        }
    }

    /// Première position après la dernière région, ou après la dernière note si
    /// elle met `note_tail` échantillons à s'éteindre.
    pub fn end(&self, note_tail: u64) -> u64 {
        if self.notes.is_empty() {
            self.end
        } else {
            self.end.max(self.notes_end.saturating_add(note_tail))
        }
    }

    /// Ajoute aux tampons ce qui recouvre le bloc commençant à `position`.
    /// Renvoie faux si rien ne le recouvre. Temps réel.
    pub(crate) fn render(&self, position: u64, left: &mut [f32], right: &mut [f32]) -> bool {
        let block_end = position.saturating_add(left.len() as u64);
        let mut found = false;
        for placed in &self.regions {
            let region = &placed.region;
            let from = position.max(region.start);
            let to = block_end.min(region.end());
            if from >= to {
                continue;
            }
            found = true;

            let first = (from - region.start) as usize;
            let count = (to - from) as usize;
            let target = (from - position) as usize;
            let left = &mut left[target..target + count];
            let right = &mut right[target..target + count];
            let source = region.offset + first;
            if let Some((in_left, in_right)) = region.clip.samples() {
                let input = (
                    &in_left[source..source + count],
                    &in_right[source..source + count],
                );
                placed.mix(first, input, left, right);
            } else if let Some(clip) = region.clip.as_disk() {
                let blocks = left
                    .chunks_mut(INTERNAL_BLOCK)
                    .zip(right.chunks_mut(INTERNAL_BLOCK));
                for (index, (left, right)) in blocks.enumerate() {
                    let done = index * INTERNAL_BLOCK;
                    let (mut in_left, mut in_right) =
                        ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
                    let input = (&mut in_left[..left.len()], &mut in_right[..left.len()]);
                    clip.read(source + done, input.0, input.1);
                    placed.mix(first + done, (input.0, input.1), left, right);
                }
            }
        }
        found
    }
}

impl PlacedRegion {
    /// Ajoute `input`, qui commence à l'échantillon `first` de la région.
    fn mix(&self, first: usize, input: (&[f32], &[f32]), left: &mut [f32], right: &mut [f32]) {
        if let Some(volume) = &self.region.volume {
            return self.mix_drawn(volume, first, input, left, right);
        }
        let output = left.iter_mut().zip(right);
        for (index, ((out_left, out_right), (in_left, in_right))) in
            output.zip(input.0.iter().zip(input.1)).enumerate()
        {
            let gain = self.edge_gain(first + index);
            *out_left += in_left * gain;
            *out_right += in_right * gain;
        }
    }

    /// De même, en suivant le volume dessiné.
    fn mix_drawn(
        &self,
        volume: &VolumeLine,
        first: usize,
        input: (&[f32], &[f32]),
        left: &mut [f32],
        right: &mut [f32],
    ) {
        for from in (0..left.len()).step_by(INTERNAL_BLOCK) {
            let range = from..(from + INTERNAL_BLOCK).min(left.len());
            let mut gains = [1.0; INTERNAL_BLOCK];
            let gains = &mut gains[..range.len()];
            volume.apply(self.region.offset + first + from, gains);
            for (index, gain) in range.zip(gains) {
                let gain = *gain * self.edge_gain(first + index);
                left[index] += input.0[index] * gain;
                right[index] += input.1[index] * gain;
            }
        }
    }

    #[inline]
    fn edge_gain(&self, frame: usize) -> f32 {
        let edge = |distance: usize, fade: usize, soft: bool| {
            if fade > 0 {
                fade_curve(distance as f32 / fade as f32)
            } else if soft {
                (distance as f32 / EDGE_FADE_FRAMES as f32).min(1.0)
            } else {
                1.0
            }
        };
        let region = &self.region;
        region.gain
            * edge(frame, region.fade_in, self.soft_start)
            * edge(region.length - 1 - frame, region.fade_out, self.soft_end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(clip: &Arc<AudioClip>, start: u64, offset: usize, length: usize) -> Region {
        Region {
            clip: Arc::clone(clip),
            start,
            offset,
            length,
            fade_in: 0,
            fade_out: 0,
            gain: 1.0,
            volume: None,
        }
    }

    fn render(playlist: &Playlist, frames: usize) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        playlist.render(0, &mut left, &mut right);
        assert_eq!(left, right);
        left
    }

    #[test]
    fn a_region_has_its_own_gain_and_joins_another_without_a_click() {
        let clip = Arc::new(AudioClip::mono(vec![0.5; 2_000]));
        let louder = Region {
            gain: -2.0,
            ..region(&clip, 1_000, 1_000, 1_000)
        };
        let output = render(
            &Playlist::new(vec![region(&clip, 0, 0, 1_000), louder]),
            2_000,
        );
        assert_eq!((output[0], output[1_500], output[1_999]), (0.5, -1.0, -1.0));
        let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        assert!(steps.fold(0.0, f32::max) < 0.01);
    }

    #[test]
    fn splitting_a_clip_changes_nothing() {
        let samples: Vec<f32> = (0..2_000).map(|i| (i as f32 * 0.05).sin()).collect();
        let clip = Arc::new(AudioClip::mono(samples));
        let whole = render(&Playlist::single(Arc::clone(&clip), 100), 2_500);
        let halves = vec![region(&clip, 100, 0, 700), region(&clip, 800, 700, 1_300)];
        assert_eq!(render(&Playlist::new(halves), 2_500), whole);
    }

    #[test]
    fn a_drawn_volume_survives_a_cut() {
        let samples: Vec<f32> = (0..2_000).map(|i| (i as f32 * 0.05).sin()).collect();
        let clip = Arc::new(AudioClip::mono(samples.clone()));
        let line = VolumeLine::new(vec![(200.0, 0.0), (1_000.0, -12.0), (1_500.0, 6.0)]);
        let volume = Some(Arc::new(line.clone()));
        let drawn = |region: Region| Region {
            volume: volume.clone(),
            ..region
        };
        let whole = drawn(region(&clip, 100, 0, 2_000));
        let whole = render(&Playlist::new(vec![whole]), 2_500);
        let halves = [region(&clip, 100, 0, 700), region(&clip, 800, 700, 1_300)];
        let halves = halves.map(drawn).to_vec();
        assert_eq!(render(&Playlist::new(halves), 2_500), whole);
        for frame in (0..2_000).step_by(64) {
            let expected = samples[frame] * line.gain_at(frame as f64);
            assert!((whole[100 + frame] - expected).abs() < 1.0e-6, "{frame}");
        }
    }

    #[test]
    fn trimmed_edges_are_faded() {
        let clip = Arc::new(AudioClip::mono(vec![1.0; 2_000]));
        let output = render(&Playlist::new(vec![region(&clip, 0, 500, 1_000)]), 1_100);
        let step = output
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.01, "saut de {step}");
        assert_eq!(output[500], 1.0);
        assert_eq!(output[1_000], 0.0);
    }

    #[test]
    fn chosen_fades_follow_the_curve() {
        let clip = Arc::new(AudioClip::mono(vec![1.0; 10_000]));
        let faded = Region {
            fade_in: 4_000,
            fade_out: 2_000,
            ..region(&clip, 0, 0, 10_000)
        };
        let output = render(&Playlist::new(vec![faded]), 10_000);
        assert_eq!((output[0], output[5_000], output[9_999]), (0.0, 1.0, 0.0));
        // À mi-parcours : -3 dB.
        assert!((output[2_000] - 0.5_f32.sqrt()).abs() < 1.0e-4);
        assert!((output[8_999] - 0.5_f32.sqrt()).abs() < 1.0e-4);
    }

    #[test]
    fn overlaps_add_up_and_bounds_are_clamped() {
        let clip = Arc::new(AudioClip::mono(vec![0.25; 100]));
        let playlist = Playlist::new(vec![
            region(&clip, 0, 0, 5_000),
            region(&clip, 50, 0, 100),
            region(&clip, 0, 900, 10),
        ]);
        assert_eq!(playlist.end(0), 150);
        let output = render(&playlist, 200);
        assert_eq!((output[49], output[50], output[100]), (0.25, 0.5, 0.25));
        assert_eq!(output[150], 0.0);
    }
}

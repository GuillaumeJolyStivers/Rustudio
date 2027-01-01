//! Prises : plusieurs versions d'un même passage, dont le clip joue une seule.
//!
//! Le montage se fait par morceaux : couper le clip laisse toutes ses prises de chaque
//! côté, et chaque morceau garde son choix. Rien n'est jamais effacé du disque.

use std::cmp::Ordering;
use std::ops::Range;
use std::path::{Path, PathBuf};

use daw_core::{Controller, Region};
use daw_io::{Performance, RecordedControl, RecordedNote};
use serde::{Deserialize, Serialize};

use crate::curve::{Curve, Point};
use crate::media::Media;
use crate::project::{Clip, MIN_CLIP_SECONDS, MIN_NOTE_SECONDS, Note, Project, Selection, Track};
use crate::stretch::Stretch;

/// Écart sous lequel deux instants sont le même, en secondes.
const SAME: f64 = 1.0e-6;
/// Moitié du fondu croisé entre deux prises, de part et d'autre de la jonction.
const JOINT_SECONDS: f64 = 0.005;
/// En deçà, ce fondu ne vaut pas mieux que celui des bords d'un clip coupé.
const MIN_JOINT_FRAMES: usize = 64;
/// Un dernier passage plus court vient d'un arrêt un peu tardif : il est ignoré.
const MIN_PASS_SECONDS: f64 = 0.5;
/// Une note tenue, attaquée un peu avant le retour de la boucle, est le premier temps du
/// passage suivant.
const EARLY_SECONDS: f64 = 0.1;

/// Une prise d'un clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipTake {
    /// Vide pour un clip MIDI.
    #[serde(default)]
    pub source: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<Note>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curves: Vec<Curve>,
    /// Instant du fichier qui tombe au même endroit pour toutes les prises du clip.
    /// Toujours 0 pour des notes.
    #[serde(default)]
    pub origin: f64,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub inverted: bool,
    /// Comme celui du clip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volume: Vec<Point>,
    #[serde(default, skip_serializing_if = "Stretch::is_default")]
    pub stretch: Stretch,
}

/// Contenu à poser sur la timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub source: PathBuf,
    pub notes: Option<Vec<Note>>,
    pub curves: Vec<Curve>,
    /// Instant du projet où tombe le début du contenu ; peut être négatif.
    pub shift: f64,
    pub gain_db: f32,
    pub inverted: bool,
    pub volume: Vec<Point>,
    pub stretch: Stretch,
}

impl Version {
    pub fn audio(source: PathBuf, shift: f64) -> Self {
        Self {
            source,
            notes: None,
            curves: Vec::new(),
            shift,
            gain_db: 0.0,
            inverted: false,
            volume: Vec::new(),
            stretch: Stretch::default(),
        }
    }

    /// Notes et molettes jouées, datées depuis le début du projet.
    pub fn midi(played: &Performance, start: f64) -> Self {
        let mut curves: Vec<Curve> = Vec::new();
        for control in &played.controls {
            let known = curves
                .iter()
                .position(|curve| curve.controller == control.controller);
            let index = known.unwrap_or_else(|| {
                curves.push(Curve::new(control.controller));
                curves.len() - 1
            });
            curves[index].points.push(Point {
                time: (control.time - start).max(0.0),
                value: control.value,
            });
        }
        curves.sort_by_key(|curve| curve.controller);
        let notes = played.notes.iter().map(|note| Note {
            start: (note.start - start).max(0.0),
            length: note.length.max(MIN_NOTE_SECONDS),
            pitch: note.pitch,
            velocity: note.velocity,
        });
        Self {
            source: PathBuf::new(),
            notes: Some(notes.collect()),
            curves,
            shift: start,
            gain_db: 0.0,
            inverted: false,
            volume: Vec::new(),
            stretch: Stretch::default(),
        }
    }

    /// Faux pour un clip MIDI vide : il ne vaut pas une prise.
    fn is_worth_keeping(&self) -> bool {
        let Some(notes) = &self.notes else {
            return true;
        };
        !notes.is_empty() || self.curves.iter().any(|curve| !curve.points.is_empty())
    }

    /// Compte le contenu depuis `shift` au lieu de l'instant d'origine.
    fn recounted(mut self, shift: f64) -> Self {
        let ahead = self.shift - shift;
        if ahead.abs() < SAME {
            return self;
        }
        for note in self.notes.iter_mut().flatten() {
            note.start += ahead;
        }
        for point in self.curves.iter_mut().flat_map(|curve| &mut curve.points) {
            point.time += ahead;
        }
        // Ce qui précède le clip ne s'entendait pas.
        if let Some(notes) = &mut self.notes {
            notes.retain(|note| note.start >= -SAME);
        }
        for curve in &mut self.curves {
            curve.points.retain(|point| point.time >= -SAME);
        }
        self.shift = shift;
        self
    }

    fn into_take(self, shift: f64) -> ClipTake {
        let (moved, origin) = if self.notes.is_some() {
            (self.recounted(shift), 0.0)
        } else {
            let origin = -self.shift;
            (self, origin)
        };
        ClipTake {
            source: moved.source,
            notes: moved.notes,
            curves: moved.curves,
            origin,
            gain_db: moved.gain_db,
            inverted: moved.inverted,
            volume: moved.volume,
            stretch: moved.stretch,
        }
    }
}

impl Clip {
    /// Range dans sa prise ce que le clip joue : il a pu être modifié depuis.
    fn stow(&mut self) {
        if let Some(take) = self.takes.get_mut(self.take) {
            take.notes.clone_from(&self.notes);
            take.curves.clone_from(&self.curves);
            (take.gain_db, take.inverted) = (self.gain_db, self.inverted);
            take.volume.clone_from(&self.volume);
            take.stretch.clone_from(&self.stretch);
        }
    }

    /// Joue une autre prise, au même endroit.
    pub fn choose_take(&mut self, index: usize) {
        if index == self.take || index >= self.takes.len() {
            return;
        }
        self.stow();
        let shown = self.takes[self.take].origin;
        self.take = index;
        self.load_take(shown);
    }

    /// Copie la prise choisie dans le clip. `origin` : celle du contenu actuel.
    fn load_take(&mut self, origin: f64) {
        let take = &self.takes[self.take];
        self.offset += take.origin - origin;
        self.source.clone_from(&take.source);
        self.notes.clone_from(&take.notes);
        self.curves.clone_from(&take.curves);
        (self.gain_db, self.inverted) = (take.gain_db, take.inverted);
        self.volume.clone_from(&take.volume);
        self.stretch.clone_from(&take.stretch);
    }

    /// Ce que le clip jouerait avec une autre prise.
    pub fn with_take(&self, index: usize) -> Self {
        let mut clip = self.clone();
        clip.choose_take(index);
        clip
    }

    /// Oublie les prises non choisies. Leurs fichiers restent sur le disque.
    pub fn flatten(&mut self) {
        self.takes.clear();
        self.take = 0;
    }

    /// Toutes les prises, ou le contenu du clip s'il n'en a pas.
    fn versions(&self) -> Vec<Version> {
        let mut clip = self.clone();
        clip.stow();
        let version = |clip: &Self| Version {
            source: clip.source.clone(),
            notes: clip.notes.clone(),
            curves: clip.curves.clone(),
            shift: clip.start - clip.offset,
            gain_db: clip.gain_db,
            inverted: clip.inverted,
            volume: clip.volume.clone(),
            stretch: clip.stretch.clone(),
        };
        if clip.takes.is_empty() {
            return vec![version(&clip)];
        }
        let takes = 0..clip.takes.len();
        takes.map(|take| version(&clip.with_take(take))).collect()
    }

    /// Clip fait de ces versions, jouant celle de rang `chosen`.
    fn from_versions(
        id: u64,
        place: Range<f64>,
        shift: f64,
        versions: Vec<Version>,
        chosen: usize,
    ) -> Self {
        let takes = versions.into_iter().map(|version| version.into_take(shift));
        let mut clip = Self {
            takes: takes.collect(),
            take: chosen,
            length: place.end - place.start,
            ..Self::audio(id, PathBuf::new(), place.start)
        };
        // L'origine d'une prise audio est comptée depuis le début du projet.
        let midi = clip.takes[chosen].notes.is_some();
        clip.offset = place.start - if midi { shift } else { 0.0 };
        clip.load_take(0.0);
        if clip.takes.len() == 1 {
            clip.flatten();
        }
        clip
    }

    /// Vrai si `next` est la suite du même montage, avec la même prise.
    fn is_continued_by(&self, next: &Self) -> bool {
        let gap = next.start - self.end();
        let drift = (next.offset - self.offset) - (next.start - self.start);
        gap.abs() < SAME
            && drift.abs() < SAME
            && !self.takes.is_empty()
            && self.take == next.take
            && self.fade_out == 0.0
            && next.fade_in == 0.0
            && self.has_takes_of(next)
    }

    /// Vrai si les deux clips ont les mêmes prises, calées de la même façon.
    fn has_takes_of(&self, other: &Self) -> bool {
        let base = |clip: &Self| clip.takes.get(clip.take).map_or(0.0, |take| take.origin);
        let (mine, theirs) = (base(self), base(other));
        let alike = |(a, b): (&ClipTake, &ClipTake)| {
            // Recalculées, les origines diffèrent d'un arrondi.
            ((a.origin - mine) - (b.origin - theirs)).abs() < SAME
                && (&a.source, &a.notes, &a.curves) == (&b.source, &b.notes, &b.curves)
                && (a.gain_db, a.inverted, &a.stretch) == (b.gain_db, b.inverted, &b.stretch)
                && a.volume == b.volume
        };
        self.takes.len() == other.takes.len() && self.takes.iter().zip(&other.takes).all(alike)
    }
}

/// Ce que des clips MIDI font entendre ensemble, compté depuis `start`.
fn heard(clips: &[Clip], start: f64) -> Version {
    let mut notes = Vec::new();
    let mut curves: Vec<Curve> = Vec::new();
    for clip in clips {
        let window = clip.offset - SAME..clip.offset + clip.length - SAME;
        let shift = clip.start - clip.offset - start;
        let inside = clip.notes.iter().flatten();
        let inside = inside.filter(|note| window.contains(&note.start));
        notes.extend(inside.map(|note| Note {
            start: (note.start + shift).max(0.0),
            length: note.length.min(clip.offset + clip.length - note.start),
            ..*note
        }));
        for curve in clip.curves.iter().filter(|curve| !curve.points.is_empty()) {
            let first = Point {
                time: clip.start - start,
                value: curve.value_at(clip.offset),
            };
            let rest = curve.points.iter();
            let rest = rest.filter(|p| p.time > clip.offset && window.contains(&p.time));
            let points = std::iter::once(first).chain(rest.map(|point| Point {
                time: point.time + shift,
                value: point.value,
            }));
            match curves.iter_mut().find(|c| c.controller == curve.controller) {
                Some(known) => known.points.extend(points),
                None => curves.push(Curve {
                    controller: curve.controller,
                    points: points.collect(),
                }),
            }
        }
    }
    curves.sort_by_key(|curve| curve.controller);
    for curve in &mut curves {
        curve.points.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
    Version {
        source: PathBuf::new(),
        notes: Some(notes),
        curves,
        shift: start,
        gain_db: 0.0,
        inverted: false,
        volume: Vec::new(),
        stretch: Stretch::default(),
    }
}

impl Track {
    /// Régions à jouer. Deux prises différentes qui se touchent se croisent dans un
    /// fondu très court, pris dans ce que chacune a enregistré au-delà de la jonction.
    pub fn regions(&self, media: &Media) -> Vec<Region> {
        let mut placed: Vec<(&Clip, Region, f64)> = self
            .clips
            .iter()
            .filter_map(|clip| {
                let audio = media.of_clip(clip)?;
                let region = clip.region(audio);
                Some((clip, region, f64::from(audio.sample_rate)))
            })
            .collect();
        for left in 0..placed.len() {
            for right in 0..placed.len() {
                let joined = {
                    let ((a, first, _), (b, second, _)) = (&placed[left], &placed[right]);
                    if a.takes.is_empty() && b.takes.is_empty() {
                        continue;
                    }
                    let end = first.start + first.length as u64;
                    let same = first.gain == second.gain
                        && (&a.source, &a.stretch) == (&b.source, &b.stretch)
                        && (first.offset + first.length).abs_diff(second.offset) <= 1;
                    left != right
                        && !same
                        && end.abs_diff(second.start) <= 1
                        && a.fade_out == 0.0
                        && b.fade_in == 0.0
                };
                if !joined {
                    continue;
                }
                let first = &placed[left].1;
                let second = &placed[right].1;
                let after =
                    first.clip.frames() - (first.offset + first.length).min(first.clip.frames());
                let half = [
                    (JOINT_SECONDS * placed[left].2) as usize,
                    after,
                    second.offset,
                    second.start as usize,
                    first.length / 2,
                    second.length / 2,
                ];
                let half = half.into_iter().min().unwrap_or(0);
                if half < MIN_JOINT_FRAMES {
                    continue;
                }
                let first = &mut placed[left].1;
                first.length += half;
                first.fade_out = 2 * half;
                let second = &mut placed[right].1;
                second.start -= half as u64;
                second.offset -= half;
                second.length += half;
                second.fade_in = 2 * half;
            }
        }
        placed.into_iter().map(|(_, region, _)| region).collect()
    }

    pub fn has_takes(&self) -> bool {
        self.clips.iter().any(|clip| !clip.takes.is_empty())
    }

    /// Nombre de prises du passage qui en a le plus.
    pub fn take_count(&self) -> usize {
        let counts = self.clips.iter().map(|clip| clip.takes.len());
        counts.max().unwrap_or(0)
    }

    /// Coupe les clips qui traversent `time`.
    fn cut(&mut self, time: f64, next_id: &mut u64) {
        let mut created = Vec::new();
        for clip in &mut self.clips {
            if clip.can_split(time) {
                created.push(clip.split(time, *next_id));
                *next_id += 1;
            }
        }
        self.clips.append(&mut created);
    }

    /// Recolle les morceaux voisins qui jouent la même prise, aux seules jonctions que
    /// touche `place` : ailleurs, c'est l'utilisateur qui a coupé.
    fn join_takes(&mut self, place: &Range<f64>) {
        let place = place.start - SAME..=place.end + SAME;
        for clip in &mut self.clips {
            clip.stow();
        }
        let mut index = 0;
        while index < self.clips.len() {
            let clip = &self.clips[index];
            let next = self
                .clips
                .iter()
                .position(|next| place.contains(&next.start) && clip.is_continued_by(next));
            let Some(next) = next else {
                index += 1;
                continue;
            };
            let next = self.clips.remove(next);
            if let Some(clip) = self
                .clips
                .iter_mut()
                .find(|clip| clip.is_continued_by(&next))
            {
                clip.length = next.end() - clip.start;
                clip.fade_out = next.fade_out;
            }
            index = 0;
        }
    }

    /// Enlève ce qui se trouve dans `place`.
    pub fn without(&self, place: &Range<f64>) -> Self {
        let mut track = self.clone();
        let mut next_id = track.clips.iter().map(|clip| clip.id).max().unwrap_or(0) + 1;
        track.cut(place.start, &mut next_id);
        track.cut(place.end, &mut next_id);
        track.clips.retain(|clip| !is_inside(clip, place));
        track
    }
}

/// Vrai si le milieu du clip est dans `place`, à qui le clip a été ajusté.
fn is_inside(clip: &Clip, place: &Range<f64>) -> bool {
    place.contains(&(clip.start + clip.length / 2.0))
}

impl Project {
    /// Joue la prise `take` de cette piste entre deux instants, et rien de changé
    /// ailleurs.
    pub fn choose_take(&mut self, track: usize, place: Range<f64>, take: usize) {
        let mut next_id = self.next_id();
        let Some(track) = self.tracks.get_mut(track) else {
            return;
        };
        // Un clip qui n'a pas cette prise ne doit pas être coupé pour rien.
        let (mut concerned, others) = std::mem::take(&mut track.clips)
            .into_iter()
            .partition::<Vec<_>, _>(|clip| take < clip.takes.len());
        std::mem::swap(&mut track.clips, &mut concerned);
        track.cut(place.start, &mut next_id);
        track.cut(place.end, &mut next_id);
        for clip in &mut track.clips {
            if is_inside(clip, &place) {
                clip.choose_take(take);
            }
        }
        track.join_takes(&place);
        track.clips.extend(others);
    }

    /// Ajoute des prises d'un même passage. Ce qui s'y trouvait déjà devient les
    /// premières prises ; `chosen` est le rang, parmi les nouvelles, de celle à jouer.
    /// Renvoie les clips du passage.
    pub fn add_takes(
        &mut self,
        track: usize,
        place: Range<f64>,
        versions: &[Version],
        chosen: usize,
    ) -> Selection {
        let mut next_id = self.next_id();
        let midi = versions.iter().any(|version| version.notes.is_some());
        let Some(track) = self.tracks.get_mut(track).filter(|t| t.is_midi() == midi) else {
            return Selection::new();
        };
        if chosen >= versions.len() || place.end - place.start < MIN_CLIP_SECONDS {
            return Selection::new();
        }
        track.cut(place.start, &mut next_id);
        track.cut(place.end, &mut next_id);
        let (mut inside, outside) = std::mem::take(&mut track.clips)
            .into_iter()
            .partition::<Vec<_>, _>(|clip| is_inside(clip, &place));
        track.clips = outside;
        inside.sort_by(|a, b| a.start.total_cmp(&b.start));

        if midi {
            // Une note ne traverse pas une coupe : le passage reste d'un seul tenant.
            inside = Self::single_midi_clip(inside, &place);
        }
        // Des clips qui se chevauchent deviennent des prises du même morceau : on coupe
        // partout où l'un d'eux commence ou finit.
        let edges = inside.iter().flat_map(|clip| [clip.start, clip.end()]);
        let mut edges: Vec<f64> = edges
            .filter(|edge| {
                *edge - place.start >= MIN_CLIP_SECONDS && place.end - *edge >= MIN_CLIP_SECONDS
            })
            .collect();
        edges.sort_by(f64::total_cmp);
        edges.dedup_by(|later, earlier| *later - *earlier < MIN_CLIP_SECONDS);
        edges.insert(0, place.start);
        edges.push(place.end);

        for piece in edges.windows(2) {
            let piece = piece[0]..piece[1];
            let middle = (piece.start + piece.end) / 2.0;
            let old = inside
                .iter()
                .filter(|clip| clip.start <= middle && middle < clip.end());
            let shift = old.clone().next().map(|clip| clip.start - clip.offset);
            let shift = shift.unwrap_or(piece.start);
            let mut takes: Vec<Version> = old
                .flat_map(Clip::versions)
                .filter(Version::is_worth_keeping)
                .collect();
            let first = takes.len();
            takes.extend(versions.iter().cloned());
            let clip = Clip::from_versions(next_id, piece, shift, takes, first + chosen);
            next_id += 1;
            track.clips.push(clip);
        }
        track.join_takes(&place);
        let clips = track.clips.iter();
        clips
            .filter(|clip| is_inside(clip, &place))
            .map(|clip| clip.id)
            .collect()
    }

    /// Réunit des clips MIDI en un seul qui couvre `place`, avec leurs prises si ce sont
    /// les morceaux d'un même montage, sinon avec ce qu'ils font entendre.
    fn single_midi_clip(clips: Vec<Clip>, place: &Range<f64>) -> Vec<Clip> {
        if clips.is_empty() {
            return clips;
        }
        let mut montage = Track {
            clips: clips.clone(),
            ..Default::default()
        };
        for clip in &mut montage.clips {
            clip.choose_take(0);
        }
        montage.join_takes(place);
        if let [only] = &montage.clips[..]
            && (only.start - place.start).abs() < MIN_CLIP_SECONDS
            && (only.end() - place.end).abs() < MIN_CLIP_SECONDS
        {
            return montage.clips;
        }
        let versions = vec![heard(&clips, place.start)];
        vec![Clip::from_versions(
            0,
            place.clone(),
            place.start,
            versions,
            0,
        )]
    }
}

/// Notes posées sur une piste.
#[derive(Debug, Default)]
pub struct Placed {
    pub clips: Selection,
    pub notes: usize,
    pub moves: usize,
    pub passes: usize,
}

impl Project {
    /// Pose la prise audio `path`, dont le premier échantillon tombe à `start`.
    pub fn add_recorded(
        &mut self,
        track: usize,
        path: &Path,
        start: f64,
        found: &Passes,
    ) -> Selection {
        let version = |pass: &Pass| Version::audio(path.to_owned(), start - pass.back);
        let mut clips = Selection::new();
        if let Some(lead) = &found.lead {
            let place = lead.start..lead.end;
            clips.extend(self.add_takes(track, place, &[version(lead)], 0));
        }
        if !found.turns.is_empty() {
            let turns: Vec<_> = found.turns.iter().map(version).collect();
            clips.extend(self.add_takes(track, found.place.clone(), &turns, found.chosen));
        }
        clips
    }

    /// Pose ce qui a été joué au clavier. Un seul passage s'ajoute aux notes déjà là ;
    /// plusieurs deviennent des prises, sauf ceux où rien n'a été joué.
    pub fn add_played(
        &mut self,
        track: usize,
        played: &Performance,
        from: f64,
        looped: Option<Looped>,
        zone: Option<Range<f64>>,
    ) -> Placed {
        let found = passes(from, played.end, looped, zone);
        let margin = looped.map_or(0.0, |looped| EARLY_SECONDS.min(looped.length / 8.0));
        let mut placed = Placed::default();
        let mut count = |played: &Performance| {
            placed.notes += played.notes.len();
            placed.moves += played.controls.len();
        };
        let mut merged = Vec::new();
        if let Some(lead) = &found.lead {
            let after = if found.turns.is_empty() { 0.0 } else { margin };
            let part = played_during(played, lead, 0.0, after);
            count(&part);
            merged.push(part);
        }
        let mut turns = Vec::new();
        for (rank, pass) in found.turns.iter().enumerate() {
            let first = rank == 0 && found.lead.is_none();
            let before = if first { 0.0 } else { margin };
            let last = rank + 1 == found.turns.len();
            let part = played_during(played, pass, before, if last { 0.0 } else { margin });
            if !(part.notes.is_empty() && part.controls.is_empty()) {
                count(&part);
                turns.push((part, found.is_complete(pass)));
            }
        }
        placed.passes = turns.len();
        if turns.len() == 1 {
            merged.extend(turns.pop().map(|(part, _)| part));
        }
        for part in &merged {
            placed.clips.extend(self.record(track, part));
        }
        if !turns.is_empty() {
            let place = found.place.clone();
            let versions = turns.iter();
            let versions: Vec<_> = versions
                .map(|(part, _)| Version::midi(part, place.start))
                .collect();
            let chosen = turns.iter().rposition(|(_, complete)| *complete);
            let chosen = chosen.unwrap_or(versions.len() - 1);
            placed
                .clips
                .extend(self.add_takes(track, place, &versions, chosen));
        }
        placed
    }
}

/// Boucle lue pendant une prise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Looped {
    pub start: f64,
    pub end: f64,
    /// Durée exacte d'un tour, arrondie à l'échantillon comme dans le moteur.
    pub length: f64,
}

/// Un passage sur le même endroit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pass {
    /// Partie du projet qui a été enregistrée.
    pub start: f64,
    pub end: f64,
    /// À retrancher aux instants de la prise, qui met les passages bout à bout.
    pub back: f64,
}

/// Ce qu'une prise a enregistré d'utile.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Passes {
    /// Avant la boucle, ou toute la prise si elle n'y est pas revenue.
    pub lead: Option<Pass>,
    /// Passages de la boucle, s'il y en a plusieurs, et leur place commune.
    pub turns: Vec<Pass>,
    pub place: Range<f64>,
    /// Rang du passage à jouer : le dernier complet.
    pub chosen: usize,
}

impl Passes {
    /// Vrai si ce passage est aussi long que le plus long.
    fn is_complete(&self, pass: &Pass) -> bool {
        let lengths = self.turns.iter().map(|pass| pass.end - pass.start);
        pass.end - pass.start > lengths.fold(0.0, f64::max) - 1.0e-3
    }
}

/// Découpe une prise qui va de `from` à `stop`, ses passages mis bout à bout.
/// `zone` : seule partie du projet à garder.
pub fn passes(from: f64, stop: f64, looped: Option<Looped>, zone: Option<Range<f64>>) -> Passes {
    let keep = |start: f64, end: f64, back: f64| {
        let (start, end) = match &zone {
            Some(zone) => (start.max(zone.start), end.min(zone.end)),
            None => (start, end),
        };
        (end - start >= MIN_CLIP_SECONDS).then_some(Pass { start, end, back })
    };
    let looped = looped.filter(|looped| looped.length > 0.0 && from < looped.end);
    let Some(looped) = looped else {
        return Passes {
            lead: keep(from, stop, 0.0),
            ..Default::default()
        };
    };
    let shortest = MIN_PASS_SECONDS.min(looped.length / 2.0);
    let turns = (0..)
        .map(|turn| f64::from(turn) * looped.length)
        .take_while(|back| looped.start + back < stop);
    let turns: Vec<Pass> = turns
        .filter_map(|back| {
            let start = if back == 0.0 {
                from.max(looped.start)
            } else {
                looped.start
            };
            let pass = keep(start, looped.end.min(stop - back), back)?;
            (pass.end - pass.start >= shortest).then_some(pass)
        })
        .collect();
    if turns.len() < 2 {
        // Un seul passage utile : une prise ordinaire. Le début compte même s'il est court.
        let only = turns.first().filter(|pass| pass.back > 0.0).copied();
        return Passes {
            lead: only.or_else(|| keep(from, stop.min(looped.end), 0.0)),
            ..Default::default()
        };
    }
    let mut found = Passes {
        lead: keep(from, looped.start, 0.0),
        turns,
        place: looped.start..looped.end,
        chosen: 0,
    };
    let last = found.turns.iter().rposition(|pass| found.is_complete(pass));
    found.chosen = last.unwrap_or(0);
    found
}

/// Ce qui a été joué pendant ce passage, daté depuis le début du projet. `before` et
/// `after` : marge avant son début et avant sa fin, 0 s'il n'y a pas là d'autre passage.
fn played_during(played: &Performance, pass: &Pass, before: f64, after: f64) -> Performance {
    let notes = played.notes.iter().filter_map(|note| {
        let start = note.start - pass.back;
        let end = start + note.length;
        // Commencée juste avant le passage et tenue : elle en est le premier temps.
        let pulled = start < pass.start && start >= pass.start - before;
        let left = start >= pass.end - after && end > pass.end;
        let mine = if start < pass.start {
            pulled && end > pass.start
        } else {
            start < pass.end && !left
        };
        let start = start.max(pass.start);
        mine.then(|| RecordedNote {
            start,
            length: end.min(pass.end) - start,
            ..*note
        })
    });
    let mut controls: Vec<RecordedControl> = Vec::new();
    for controller in Controller::all() {
        let moves = played.controls.iter();
        let moves = moves.filter(|control| control.controller == controller);
        let shifted = moves.map(|control| RecordedControl {
            time: control.time - pass.back,
            ..*control
        });
        // La molette garde au départ la position où elle était.
        let earlier = shifted.clone().take_while(|c| c.time <= pass.start).last();
        controls.extend(
            earlier
                .filter(|control| control.value != controller.rest())
                .map(|control| RecordedControl {
                    time: pass.start,
                    ..control
                }),
        );
        controls.extend(shifted.filter(|c| c.time > pass.start && c.time < pass.end));
    }
    controls.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(Ordering::Equal));
    Performance {
        notes: notes.collect(),
        controls,
        end: pass.end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use daw_core::{AudioClip, Command, Playlist, render_offline};
    use std::sync::Arc;

    const RATE: u32 = 48_000;

    fn looped(start: f64, end: f64) -> Option<Looped> {
        Some(Looped {
            start,
            end,
            length: end - start,
        })
    }

    /// Place et retour de chaque passage.
    fn turns(found: &Passes) -> Vec<(f64, f64, f64)> {
        let turns = found.turns.iter();
        turns
            .map(|pass| (pass.start, pass.end, pass.back))
            .collect()
    }

    #[test]
    fn a_take_is_cut_into_passes() {
        // Départ dans la boucle, arrêt au milieu du cinquième passage.
        let found = passes(2.0, 19.0, looped(2.0, 6.0), None);
        let all = [0.0, 4.0, 8.0, 12.0].map(|back| (2.0, 6.0, back));
        assert_eq!(turns(&found)[..4], all);
        assert_eq!(turns(&found)[4], (2.0, 3.0, 16.0));
        assert_eq!((found.lead, found.chosen, found.place), (None, 3, 2.0..6.0));

        // De l'élan avant la boucle, et un arrêt à peine tardif.
        let found = passes(1.0, 10.1, looped(2.0, 6.0), None);
        let lead = found.lead.unwrap();
        assert_eq!((lead.start, lead.end), (1.0, 2.0));
        assert_eq!(turns(&found), [(2.0, 6.0, 0.0), (2.0, 6.0, 4.0)]);
        // Le même élan, hors de la région à enregistrer.
        let found = passes(1.0, 10.1, looped(2.0, 6.0), Some(2.0..6.0));
        assert_eq!((found.lead, found.turns.len()), (None, 2));

        // Jamais revenue : une prise ordinaire.
        let single = |from, stop, looped, zone| {
            let found = passes(from, stop, looped, zone);
            assert!(found.turns.is_empty());
            found.lead.map(|pass| (pass.start, pass.end, pass.back))
        };
        assert_eq!(
            single(1.0, 5.0, looped(2.0, 6.0), None),
            Some((1.0, 5.0, 0.0))
        );
        assert_eq!(
            single(1.0, 6.2, looped(2.0, 6.0), None),
            Some((1.0, 6.0, 0.0))
        );
        // Partie juste avant le retour : seul le passage entier compte.
        assert_eq!(
            single(5.9, 9.9, looped(2.0, 6.0), None),
            Some((2.0, 5.9, 4.0))
        );
        // Après la boucle, elle ne joue plus.
        assert_eq!(
            single(7.0, 9.0, looped(2.0, 6.0), None),
            Some((7.0, 9.0, 0.0))
        );
        // Entre deux points, sans boucle.
        assert_eq!(
            single(1.0, 9.0, None, Some(3.0..5.0)),
            Some((3.0, 5.0, 0.0))
        );
        assert_eq!(
            single(1.0, 4.0, None, Some(3.0..5.0)),
            Some((3.0, 4.0, 0.0))
        );
        assert_eq!(single(1.0, 2.5, None, Some(3.0..5.0)), None);
    }

    /// Signal continu dont chaque échantillon dit d'où il vient.
    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| frame as f32 / frames as f32)
            .collect()
    }

    fn sine(frames: usize, frequency: f64) -> Vec<f32> {
        let wave =
            |frame| (frame as f64 * frequency * std::f64::consts::TAU / f64::from(RATE)).sin();
        (0..frames).map(|frame| wave(frame) as f32 * 0.5).collect()
    }

    fn media(files: &[(&str, Vec<f32>)]) -> Media {
        let mut media = Media::default();
        for (name, samples) in files {
            let audio = LoadedAudio::in_memory(AudioClip::mono(samples.clone()), RATE);
            media.insert(Path::new(name), audio);
        }
        media
    }

    /// Son de la première piste, au gain unité.
    fn sound(project: &Project, media: &Media) -> Vec<f32> {
        let playlist = Playlist::new(project.tracks[0].regions(media));
        let setup = [Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        }];
        let mut output = Vec::new();
        render_offline(RATE, setup, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    }

    fn pieces(project: &Project) -> Vec<(f64, f64, usize)> {
        let mut clips = project.tracks[0].clips.clone();
        clips.sort_by(|a, b| a.start.total_cmp(&b.start));
        clips.iter().map(|c| (c.start, c.end(), c.take)).collect()
    }

    /// Quatre passages de 2 s d'une boucle qui commence à 1 s, dans un seul fichier
    /// commencé 0,25 s plus tôt.
    fn four_passes() -> Project {
        let mut project = project(vec![vec![]]);
        let found = passes(1.0, 9.05, looped(1.0, 3.0), None);
        let clips = project.add_recorded(0, Path::new("prise.wav"), 0.75, &found);
        assert_eq!(clips.len(), 1);
        project
    }

    #[test]
    fn four_passes_give_four_aligned_takes() {
        let project = four_passes();
        assert_eq!(pieces(&project), [(1.0, 3.0, 3)]);
        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.takes.len(), 4);
        for take in 0..4 {
            let shown = clip.with_take(take);
            // Chaque prise commence là où son passage commence dans le fichier.
            assert!((shown.offset - (0.25 + 2.0 * take as f64)).abs() < 1.0e-9);
            assert_eq!((shown.start, shown.length), (1.0, 2.0));
        }
        // Et cela s'entend : l'échantillon 1,5 s de la troisième vient de 4,75 s.
        let frames = 8 * RATE as usize + RATE as usize / 2;
        let media = media(&[("prise.wav", ramp(frames))]);
        let mut third = project.clone();
        third.choose_take(0, 1.0..3.0, 2);
        let heard = sound(&third, &media)[RATE as usize * 3 / 2];
        assert!((heard * 8.5 - 4.75).abs() < 1.0e-3, "{heard}");
    }

    #[test]
    fn a_montage_has_no_click_and_heals_when_undone() {
        let mut project = four_passes();
        let frames = 9 * RATE as usize;
        let media = media(&[("prise.wav", sine(frames, 330.3))]);
        let before = sound(&project, &media);
        project.choose_take(0, 1.5..2.0, 0);
        project.choose_take(0, 2.0..2.5, 1);
        assert_eq!(
            pieces(&project),
            [(1.0, 1.5, 3), (1.5, 2.0, 0), (2.0, 2.5, 1), (2.5, 3.0, 3)]
        );
        let steps = |sound: &[f32], from: f64, to: f64| {
            let range = (from * f64::from(RATE)) as usize..(to * f64::from(RATE)) as usize;
            let steps = sound[range].windows(2).map(|w| (w[1] - w[0]).abs());
            steps.fold(0.0, f32::max)
        };
        let montage = sound(&project, &media);
        // Le signal seul varie d'au plus 0,0216 par échantillon ; un fondu croisé de deux
        // sons y ajoute jusqu'à la moitié.
        let step = steps(&montage, 1.1, 2.9);
        assert!(step < 0.034, "saut de {step}");
        // Le son ne s'interrompt pas à la jonction.
        let joint = (1.5 * f64::from(RATE)) as usize;
        let around = &montage[joint - 160..joint + 160];
        assert!(around.iter().fold(0.0_f32, |peak, s| peak.max(s.abs())) > 0.3);

        // Le même choix partout recolle les morceaux : rien ne reste du montage.
        project.choose_take(0, 1.2..2.8, 3);
        assert_eq!(pieces(&project), [(1.0, 3.0, 3)]);
        assert_eq!(sound(&project, &media), before);
    }

    #[test]
    fn a_cut_made_by_hand_stays() {
        let mut project = four_passes();
        for time in [1.5, 2.0, 2.5] {
            project.split_at(time, &Selection::new());
        }
        project.choose_take(0, 1.0..1.5, 1);
        assert_eq!(
            pieces(&project),
            [(1.0, 1.5, 1), (1.5, 2.0, 3), (2.0, 2.5, 3), (2.5, 3.0, 3)]
        );
        // Une prise que ce morceau n'a pas ne change rien.
        let same = project.clone();
        project.choose_take(0, 1.2..1.4, 9);
        assert_eq!(project, same);
    }

    #[test]
    fn recording_over_a_clip_keeps_it_as_a_take() {
        let mut project = project(vec![vec![clip(1, 0.0, 4.0)]]);
        project.tracks[0].clips[0].gain_db = 6.0;
        let found = passes(1.0, 3.0, None, None);
        project.add_recorded(0, Path::new("voix.wav"), 0.5, &found);
        assert_eq!(
            pieces(&project),
            [(0.0, 1.0, 0), (1.0, 3.0, 1), (3.0, 4.0, 0)]
        );
        let middle = project.tracks[0].clips.iter().find(|c| c.start == 1.0);
        let middle = middle.unwrap();
        // Le nouveau son ne prend pas le gain de l'ancien, qui le retrouve.
        assert_eq!((middle.gain_db, middle.offset), (0.0, 0.5));
        let old = middle.with_take(0);
        assert_eq!((old.gain_db, old.offset), (6.0, 1.0));
        assert_eq!(old.source, Path::new("clip.wav"));

        // Rejouer la même boucle ajoute à la suite, quel que soit le montage.
        let mut project = four_passes();
        project.choose_take(0, 1.5..2.0, 0);
        let found = passes(1.0, 5.0, looped(1.0, 3.0), None);
        project.add_recorded(0, Path::new("autre.wav"), 1.0, &found);
        assert_eq!(pieces(&project), [(1.0, 3.0, 5)]);
        assert_eq!(project.tracks[0].clips[0].takes.len(), 6);
        assert_eq!(
            project.files().filter(|f| f.ends_with("prise.wav")).count(),
            4
        );
    }

    #[test]
    fn overlapping_clips_become_takes_of_the_same_piece() {
        let mut other = clip(2, 2.0, 4.0);
        other.source = "autre.wav".into();
        let mut project = project(vec![vec![clip(1, 0.0, 3.0), other]]);
        let found = passes(1.0, 5.0, None, None);
        project.add_recorded(0, Path::new("voix.wav"), 1.0, &found);
        let counts: Vec<usize> = {
            let mut clips = project.tracks[0].clips.clone();
            clips.sort_by(|a, b| a.start.total_cmp(&b.start));
            clips.iter().map(|clip| clip.takes.len()).collect()
        };
        assert_eq!(counts, [0, 2, 3, 2, 0]);
        // Nulle part deux clips à la fois.
        assert_eq!(
            pieces(&project)
                .iter()
                .map(|p| (p.0, p.1))
                .collect::<Vec<_>>(),
            [(0.0, 1.0), (1.0, 2.0), (2.0, 3.0), (3.0, 5.0), (5.0, 6.0)]
        );
    }

    #[test]
    fn a_take_that_starts_late_is_silent_before() {
        // Départ au milieu de la boucle : la première prise n'en a que la fin.
        let mut project = project(vec![vec![]]);
        let found = passes(2.0, 5.0, looped(1.0, 3.0), None);
        project.add_recorded(0, Path::new("prise.wav"), 2.0, &found);
        project.choose_take(0, 1.0..3.0, 0);
        assert_eq!(project.tracks[0].clips[0].offset, -1.0);
        let media = media(&[("prise.wav", vec![0.5; 3 * RATE as usize])]);
        let heard = sound(&project, &media);
        let at = |time: f64| heard[(time * f64::from(RATE)) as usize];
        assert_eq!((at(1.2), at(1.95)), (0.0, 0.0));
        assert!((at(2.05) - 0.5).abs() < 1.0e-6);
        // Enregistré puis rouvert, le calage est le même.
        let path = std::env::temp_dir().join(format!("rustudio-prises-{}", std::process::id()));
        project.save(&path).unwrap();
        let opened = Project::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let clip = &opened.tracks[0].clips[0];
        assert_eq!((clip.offset, clip.take, clip.takes.len()), (-1.0, 0, 2));
    }

    fn note(start: f64, length: f64, pitch: u8) -> RecordedNote {
        RecordedNote {
            start,
            length,
            pitch,
            velocity: 0.8,
        }
    }

    #[test]
    fn played_passes_become_takes_and_the_first_beat_is_not_lost() {
        let mut project = project(vec![]);
        project.add_midi_track();
        let wheel = |time, value| RecordedControl {
            time,
            controller: Controller::MODULATION,
            value,
        };
        let played = Performance {
            notes: vec![
                note(1.0, 0.5, 60),
                // Une avance de 40 ms sur le retour : premier temps du passage suivant.
                note(2.96, 0.54, 62),
                // Un coup bref juste avant le retour reste où il est.
                note(4.95, 0.02, 63),
                note(5.0, 9.0, 64),
            ],
            controls: vec![wheel(1.5, 1.0), wheel(3.5, 0.25)],
            end: 7.0,
        };
        let placed = project.add_played(0, &played, 1.0, looped(1.0, 3.0), None);
        assert_eq!((placed.passes, placed.notes, placed.clips.len()), (3, 4, 1));
        let clip = project.tracks[0].clips[0].clone();
        assert_eq!((clip.start, clip.length, clip.take), (1.0, 2.0, 2));
        let notes = |take: usize| -> Vec<(f64, f64, u8)> {
            let round = |time: f64| (time * 1.0e6).round() / 1.0e6;
            let shown = clip.with_take(take);
            let notes = shown.notes.unwrap();
            let shown = notes.iter();
            shown
                .map(|n| (round(n.start), round(n.length), n.pitch))
                .collect()
        };
        assert_eq!(notes(0), [(0.0, 0.5, 60)]);
        assert_eq!(notes(1), [(0.0, 0.5, 62), (1.95, 0.02, 63)]);
        assert_eq!(notes(2), [(0.0, 2.0, 64)]);
        // La molette garde sa position d'un passage à l'autre.
        let start = |take: usize| {
            let shown = clip.with_take(take);
            shown.curve(Controller::MODULATION).unwrap().points[0]
        };
        assert_eq!((start(1).time, start(1).value), (0.0, 1.0));
        assert_eq!((start(2).time, start(2).value), (0.0, 0.25));

        // Une note corrigée dans une prise y est encore après un détour par une autre.
        let id = clip.id;
        project.clip_mut(id).unwrap().notes.as_mut().unwrap()[0].pitch = 70;
        project.choose_take(0, 1.0..3.0, 0);
        project.choose_take(0, 1.0..3.0, 2);
        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.notes.as_ref().unwrap()[0].pitch, 70);
        // Changer le tempo déplace toutes les prises ensemble.
        project.set_tempo_at(0.0, 60.0);
        let clip = &project.tracks[0].clips[0];
        assert!((clip.start - 2.0).abs() < 1.0e-9 && (clip.length - 4.0).abs() < 1.0e-9);
        let second = clip.with_take(1).notes.unwrap()[1];
        assert!((second.start - 3.9).abs() < 1.0e-6, "{second:?}");
    }

    #[test]
    fn one_played_pass_joins_the_notes_already_there() {
        let mut project = project(vec![]);
        project.add_midi_track();
        let played = |pitch: u8| Performance {
            notes: vec![note(1.0, 0.5, pitch), note(4.5, 0.2, 90)],
            controls: Vec::new(),
            end: 5.0,
        };
        // Entre deux points : ce qui est joué dehors n'est pas gardé.
        let placed = project.add_played(0, &played(60), 0.0, None, Some(1.0..2.0));
        assert_eq!((placed.notes, placed.passes), (1, 0));
        project.add_played(0, &played(64), 0.0, None, Some(1.0..2.0));
        assert_eq!(project.clips().count(), 1);
        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.notes.as_ref().unwrap().len(), 2);
        assert!(clip.takes.is_empty());

        // En boucle par-dessus : les anciennes notes sont la première prise.
        let two = Performance {
            notes: vec![note(0.5, 0.2, 70), note(2.5, 0.2, 71)],
            controls: Vec::new(),
            end: 4.0,
        };
        project.add_played(0, &two, 0.0, looped(0.0, 2.0), None);
        let clip = &project.tracks[0].clips[0];
        assert_eq!((clip.takes.len(), clip.take), (3, 2));
        assert_eq!(clip.with_take(0).notes.unwrap().len(), 2);
    }
}

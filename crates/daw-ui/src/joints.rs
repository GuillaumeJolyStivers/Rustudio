//! Bords des clips : fondu enchaîné entre deux clips audio voisins, et clip répété.
//!
//! Un fondu enchaîné n'est pas un objet à part : les deux clips se chevauchent, et leurs
//! fondus durent autant que ce chevauchement.

use daw_core::TempoMap;

use crate::project::{Clip, MIN_CLIP_SECONDS, Project, Selection};

const SAME: f64 = 1.0e-6;
/// Écart sous lequel deux clips se touchent.
const TOUCH: f64 = 1.0e-3;
/// Durée d'un fondu enchaîné à sa création.
const CROSSFADE: f64 = 0.25;
/// En deçà, un fondu enchaîné ne s'entend pas.
const MIN_CROSSFADE: f64 = 0.005;
/// Copies faites en un geste, au plus.
const MAX_COPIES: usize = 1_000;

/// Durée du son sous un clip, une fois étiré, depuis le début de son fichier.
pub trait Sounds: Fn(&Clip) -> Option<f64> {}
impl<F: Fn(&Clip) -> Option<f64>> Sounds for F {}

fn overlap(left: &Clip, right: &Clip) -> f64 {
    left.end() - right.start
}

/// Vrai si `right` suit `left` et le touche ou le chevauche.
fn follows(left: &Clip, right: &Clip) -> bool {
    left.id != right.id
        && !left.is_midi()
        && !right.is_midi()
        && right.start > left.start + SAME
        && right.end() > left.end() + SAME
        && overlap(left, right) > -TOUCH
}

/// Vrai si `right` joue la suite exacte de `left` : il n'y a rien à fondre.
fn continues(left: &Clip, right: &Clip) -> bool {
    let drift = (right.offset - left.offset) - (right.start - left.start);
    (&left.source, &left.stretch, left.gain()) == (&right.source, &right.stretch, right.gain())
        && left.volume == right.volume
        && drift.abs() < 1.0e-4
}

fn is_crossed(left: &Clip, right: &Clip) -> bool {
    let shared = overlap(left, right);
    let fits = |fade: f64| (fade - shared).abs() < TOUCH;
    follows(left, right) && shared >= MIN_CROSSFADE && fits(left.fade_out) && fits(right.fade_in)
}

/// Donne aux deux clips des fondus de la durée de leur chevauchement.
fn match_fades(left: &mut Clip, right: &mut Clip) {
    let shared = overlap(left, right).max(0.0);
    let shared = shared.min(left.length).min(right.length);
    // L'autre fondu du clip cède la place, au besoin.
    left.fade_in = left.fade_in.min(left.length - shared);
    left.fade_out = shared;
    right.fade_in = shared;
    right.limit_fades();
}

/// Fondu enchaîné de `duration` autour de `joint`, pris dans ce que chaque fichier
/// contient au-delà de la jonction. `sound` : durée du son de `left`. Faux s'il ne reste
/// pas de quoi le faire : les clips se touchent alors sans se fondre.
fn cross(left: &mut Clip, right: &mut Clip, joint: f64, duration: f64, sound: f64) -> bool {
    let end = right.end();
    left.length = joint - left.start;
    right.offset += joint - right.start;
    right.start = joint;
    right.length = end - joint;
    let after = (sound - left.offset - left.length).min(right.length / 2.0);
    let before = right.offset.min(left.length / 2.0);
    let half = duration / 2.0;
    // Un côté court est compensé par l'autre.
    let early = half.min(before).max(0.0);
    let late = (duration - early).min(after).max(0.0);
    let early = (duration - late).min(before).max(0.0);
    let enough = early + late >= MIN_CROSSFADE;
    if enough {
        left.length += late;
        right.start -= early;
        right.offset -= early;
        right.length += early;
    }
    match_fades(left, right);
    enough
}

/// Fondu enchaîné tenu par un de ses bords, avant le geste.
#[derive(Clone)]
pub struct Crossed {
    left: Clip,
    right: Clip,
    /// Le bord tenu est celui du clip de gauche.
    by_left: bool,
}

impl Crossed {
    /// Celui qui commence (`at_start`) ou finit ce clip.
    pub fn find(project: &Project, id: u64, at_start: bool) -> Option<Self> {
        let (track, index) = project.find(id)?;
        let clips = &project.tracks[track].clips;
        let clip = &clips[index];
        let pair = |other: &Clip| {
            let (left, right) = if at_start {
                (other, clip)
            } else {
                (clip, other)
            };
            is_crossed(left, right).then(|| Self {
                left: left.clone(),
                right: right.clone(),
                by_left: !at_start,
            })
        };
        clips.iter().find_map(pair)
    }

    /// Règle la durée en tirant un fondu : son milieu ne bouge pas.
    pub fn resize(&self, project: &mut Project, moved: f64, sounds: impl Sounds) {
        let (mut left, mut right) = (self.left.clone(), self.right.clone());
        let shared = overlap(&left, &right);
        let joint = right.start + shared / 2.0;
        let moved = if self.by_left { -moved } else { moved };
        let duration = (shared + 2.0 * moved).max(0.0);
        let sound = sounds(&left).unwrap_or(left.offset + left.length);
        cross(&mut left, &mut right, joint, duration, sound);
        self.place(project, left, right);
    }

    /// Le bord tenu a été rogné : les fondus suivent.
    pub fn trimmed(&self, project: &mut Project, clip: Clip) {
        let (mut left, mut right) = if self.by_left {
            (clip, self.right.clone())
        } else {
            (self.left.clone(), clip)
        };
        match_fades(&mut left, &mut right);
        self.place(project, left, right);
    }

    fn place(&self, project: &mut Project, left: Clip, right: Clip) {
        for fresh in [left, right] {
            if let Some(clip) = project.clip_mut(fresh.id) {
                *clip = fresh;
            }
        }
    }
}

impl Project {
    /// Fond l'un dans l'autre les clips audio voisins : ceux de la sélection, ou le clip
    /// choisi avec ses voisins. Renvoie le nombre de fondus faits.
    pub fn crossfade(&mut self, selection: &Selection, sounds: impl Sounds) -> usize {
        let mut pairs: Vec<(usize, u64, u64)> = Vec::new();
        for (rank, track) in self.tracks.iter().enumerate() {
            for left in &track.clips {
                let next = track.clips.iter().filter(|right| follows(left, right));
                if let Some(right) = next.min_by(|a, b| a.start.total_cmp(&b.start)) {
                    pairs.push((rank, left.id, right.id));
                }
            }
        }
        let chosen = |id: &u64| selection.contains(id);
        let both = |pair: &(usize, u64, u64)| chosen(&pair.1) && chosen(&pair.2);
        if pairs.iter().any(both) {
            pairs.retain(both);
        } else {
            pairs.retain(|pair| chosen(&pair.1) || chosen(&pair.2));
        }
        let mut done = 0;
        for (track, left, right) in pairs {
            let find = |id| {
                self.tracks[track]
                    .clips
                    .iter()
                    .position(|clip| clip.id == id)
            };
            let (Some(first), Some(second)) = (find(left), find(right)) else {
                continue;
            };
            let clips = &mut self.tracks[track].clips;
            let (mut left, mut right) = (clips[first].clone(), clips[second].clone());
            if continues(&left, &right) || is_crossed(&left, &right) {
                continue;
            }
            // Déjà l'un sur l'autre : le fondu prend cette place.
            let shared = overlap(&left, &right);
            let (joint, duration) = if shared >= MIN_CROSSFADE {
                (right.start + shared / 2.0, shared)
            } else {
                (right.start, CROSSFADE)
            };
            let sound = sounds(&left).unwrap_or(left.offset + left.length);
            if cross(&mut left, &mut right, joint, duration, sound) {
                clips[first] = left;
                clips[second] = right;
                done += 1;
            }
        }
        done
    }

    /// Répète un clip juste après lui-même jusqu'à `end`, la dernière copie étant coupée
    /// là. Renvoie les copies.
    pub fn repeat(&mut self, id: u64, end: f64, map: &TempoMap) -> Vec<u64> {
        let Some((track, index)) = self.find(id) else {
            return Vec::new();
        };
        let mut next_id = self.next_id();
        let original = self.tracks[track].clips[index].clone();
        let period = map.quarters(original.end()) - map.quarters(original.start);
        let mut start = original.end();
        let mut made = Vec::new();
        while end - start >= MIN_CLIP_SECONDS && made.len() < MAX_COPIES {
            let mut copy = original.clone();
            copy.id = next_id;
            if copy.is_midi() && !map.is_steady() {
                // Garde sa durée en temps, même sous un autre tempo.
                let ahead = period * (made.len() + 1) as f64;
                copy.remap(|time| map.seconds(map.quarters(time) + ahead));
            } else {
                copy.follow(start, map);
            }
            start = copy.end();
            if start > end + SAME {
                copy.length = end - copy.start;
                copy.fade_out = 0.0;
                copy.limit_fades();
            }
            made.push(copy.id);
            next_id += 1;
            self.tracks[track].clips.push(copy);
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{LoadedAudio, Media};
    use crate::project::Note;
    use crate::project::tests::{clip, project};
    use daw_core::{AudioClip, Command, Playlist, render_offline};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1.0e-6, "{a} au lieu de {b}");
    }

    /// Deux clips qui se touchent à 2 s, chacun pris au milieu d'un fichier de 4 s.
    fn pair() -> Project {
        let mut left = clip(1, 0.0, 2.0);
        left.offset = 1.0;
        let mut right = clip(2, 2.0, 2.0);
        right.offset = 1.0;
        right.source = PathBuf::from("autre.wav");
        project(vec![vec![left, right]])
    }

    fn four(_: &Clip) -> Option<f64> {
        Some(4.0)
    }

    fn both(project: &Project) -> (&Clip, &Clip) {
        let clips = &project.tracks[0].clips;
        (&clips[0], &clips[1])
    }

    #[test]
    fn touching_clips_overlap_around_their_joint() {
        let mut project = pair();
        assert_eq!(project.crossfade(&[1, 2].into(), four), 1);
        let (left, right) = both(&project);
        close(left.end(), 2.125);
        close(right.start, 1.875);
        close(right.offset, 0.875);
        close(right.end(), 4.0);
        close(left.fade_out, 0.25);
        close(right.fade_in, 0.25);
        // Une seconde fois : rien à faire.
        let before = project.clone();
        assert_eq!(project.crossfade(&[1].into(), four), 0);
        assert_eq!(project, before);
    }

    #[test]
    fn a_missing_side_is_taken_from_the_other() {
        let mut project = pair();
        // Rien après la fin du premier clip.
        assert_eq!(project.crossfade(&[1].into(), |_| Some(3.0)), 1);
        let (left, right) = both(&project);
        close(left.end(), 2.0);
        close(right.start, 1.75);
        // Rien non plus avant le second : impossible, et rien ne bouge.
        let mut project = pair();
        project.tracks[0].clips[1].offset = 0.0;
        let before = project.clone();
        assert_eq!(project.crossfade(&[1].into(), |_| Some(3.0)), 0);
        assert_eq!(project, before);
    }

    #[test]
    fn the_two_halves_of_a_cut_are_left_alone() {
        let mut project = project(vec![vec![clip(1, 0.0, 4.0)]]);
        project.split_at(2.0, &Selection::new());
        assert_eq!(project.crossfade(&[1, 2].into(), |_| Some(10.0)), 0);
    }

    #[test]
    fn a_crossfade_is_resized_and_follows_a_trim() {
        let mut project = pair();
        project.crossfade(&[1, 2].into(), four);
        let held = Crossed::find(&project, 2, true).unwrap();
        held.resize(&mut project, 0.25, four);
        let (left, right) = both(&project);
        close(left.end() - right.start, 0.75);
        close(left.fade_out, 0.75);
        close(right.fade_in, 0.75);
        close((left.end() + right.start) / 2.0, 2.0);
        // Refermé, il laisse deux clips qui se touchent.
        held.resize(&mut project, -1.0, four);
        let (left, right) = both(&project);
        close(left.end(), right.start);
        assert_eq!((left.fade_out, right.fade_in), (0.0, 0.0));

        let mut shorter = held.right.clone();
        shorter.start += 0.1;
        shorter.offset += 0.1;
        shorter.length -= 0.1;
        held.trimmed(&mut project, shorter);
        let (left, right) = both(&project);
        close(left.end() - right.start, 0.15);
        close(left.fade_out, 0.15);
        close(right.fade_in, 0.15);
        assert!(Crossed::find(&project, 1, false).is_some());
        assert!(Crossed::find(&project, 1, true).is_none());
    }

    /// Deux bruits sans rapport : le niveau ne doit ni creuser ni bosser au milieu.
    #[test]
    fn a_crossfade_keeps_the_level() {
        let noise = |seed: u32| {
            let mut state = seed;
            let samples = (0..4 * 48_000).map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (f64::from(state) / f64::from(u32::MAX) - 0.5) as f32
            });
            LoadedAudio::in_memory(AudioClip::mono(samples.collect()), 48_000)
        };
        let mut media = Media::default();
        media.insert(Path::new("clip.wav"), noise(1));
        media.insert(Path::new("autre.wav"), noise(77));
        let mut project = pair();
        project.crossfade(&[1, 2].into(), four);
        let playlist = Playlist::new(project.tracks[0].regions(&media));
        let setup = [Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        }];
        let mut sound = Vec::new();
        render_offline(48_000, setup, 1.0, |left, _| {
            sound.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        let level = |from: f64, to: f64| {
            let part = &sound[(from * 48_000.0) as usize..(to * 48_000.0) as usize];
            let power = part.iter().map(|sample| f64::from(sample * sample));
            (power.sum::<f64>() / part.len() as f64).sqrt()
        };
        let steady = level(0.5, 1.5);
        for step in 0..5 {
            let from = 1.875 + 0.05 * f64::from(step);
            let ratio = level(from, from + 0.05) / steady;
            assert!((0.93..1.07).contains(&ratio), "{ratio} à {from}");
        }
    }

    #[test]
    fn a_clip_repeats_up_to_the_mouse() {
        let mut project = pair();
        project.tracks[0].clips.pop();
        let map = project.tempo_map();
        let made = project.repeat(1, 7.0, &map);
        assert_eq!(made.len(), 3);
        let places: Vec<_> = project.tracks[0]
            .clips
            .iter()
            .map(|clip| (clip.start, clip.offset, clip.length))
            .collect();
        assert_eq!(
            places,
            [
                (0.0, 1.0, 2.0),
                (2.0, 1.0, 2.0),
                (4.0, 1.0, 2.0),
                (6.0, 1.0, 1.0)
            ]
        );
        // Pas plus loin que lui : aucune copie.
        assert!(project.repeat(1, 1.0, &map).is_empty());
    }

    #[test]
    fn repeated_notes_stay_on_the_beat_when_the_tempo_changes() {
        let mut midi = clip(1, 0.0, 2.0);
        midi.notes = Some(vec![Note {
            start: 1.0,
            length: 0.5,
            pitch: 60,
            velocity: 1.0,
        }]);
        let mut project = project(vec![vec![midi]]);
        project.set_tempo_at(8.0, 60.0);
        let map = project.tempo_map();
        project.repeat(1, map.seconds(16.0), &map);
        let mut beats: Vec<_> = project
            .clips()
            .flat_map(|clip| clip.placed_notes(48_000))
            .map(|note| map.quarters(note.start as f64 / 48_000.0).round())
            .collect();
        beats.sort_by(f64::total_cmp);
        assert_eq!(beats, [2.0, 6.0, 10.0, 14.0]);
    }
}

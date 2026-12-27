//! Recopie le projet vers le moteur en n'envoyant que les différences. Annuler,
//! rétablir ou ouvrir un projet n'a donc besoin d'aucun code particulier.

use std::sync::Arc;

use daw_core::{Command, MAX_TRACKS, Playlist};

use crate::media::Media;
use crate::project::{Clip, Project, Track, fader_gain};

/// Dernier état connu du moteur pour une piste.
#[derive(Default)]
struct SentTrack {
    settings: Track,
    /// Clips dont l'audio était disponible lors de l'envoi.
    ready: Vec<bool>,
}

pub struct EngineSync {
    tempo: Option<f32>,
    tracks: [SentTrack; MAX_TRACKS],
}

impl EngineSync {
    /// Suppose un moteur neuf.
    pub fn new() -> Self {
        Self {
            tempo: None,
            tracks: std::array::from_fn(|_| SentTrack::default()),
        }
    }

    /// Envoie les différences. `include_clips` est faux pendant un geste, car
    /// changer le contenu d'une piste interrompt brièvement le son. Si l'envoi
    /// échoue, le reste sera retenté au prochain appel.
    pub fn update<E>(
        &mut self,
        project: &Project,
        media: &Media,
        include_clips: bool,
        mut send: impl FnMut(Command) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.tempo != Some(project.tempo) {
            send(Command::SetTempo(project.tempo))?;
            self.tempo = Some(project.tempo);
        }
        let empty = Track::default();
        for (index, sent) in self.tracks.iter_mut().enumerate() {
            let track = project.tracks.get(index).unwrap_or(&empty);
            let is_ready = |clip: &Clip| media.get(&clip.source).is_some();
            if include_clips
                && (track.clips != sent.settings.clips
                    || !track
                        .clips
                        .iter()
                        .map(is_ready)
                        .eq(sent.ready.iter().copied()))
            {
                send(playlist_command(index, track, media))?;
                sent.settings.clips.clone_from(&track.clips);
                sent.ready = track.clips.iter().map(is_ready).collect();
            }
            if track.gain_db != sent.settings.gain_db {
                send(gain_command(index, track))?;
                sent.settings.gain_db = track.gain_db;
            }
            if track.pan != sent.settings.pan {
                send(pan_command(index, track))?;
                sent.settings.pan = track.pan;
            }
            if track.muted != sent.settings.muted {
                send(mute_command(index, track))?;
                sent.settings.muted = track.muted;
            }
            if track.soloed != sent.settings.soloed {
                send(solo_command(index, track))?;
                sent.settings.soloed = track.soloed;
            }
        }
        Ok(())
    }
}

/// Toutes les commandes décrivant le projet, pour un rendu hors ligne.
pub fn full_setup(project: &Project, media: &Media) -> Vec<Command> {
    let tracks = project.tracks.iter().enumerate();
    tracks
        .flat_map(|(index, track)| {
            [
                playlist_command(index, track, media),
                gain_command(index, track),
                pan_command(index, track),
                mute_command(index, track),
                solo_command(index, track),
            ]
        })
        .collect()
}

fn playlist_command(index: usize, track: &Track, media: &Media) -> Command {
    let regions: Vec<_> = track
        .clips
        .iter()
        .filter_map(|clip| Some(clip.region(media.get(&clip.source)?)))
        .collect();
    Command::SetPlaylist {
        track: index,
        playlist: (!regions.is_empty()).then(|| Arc::new(Playlist::new(regions))),
    }
}

fn gain_command(track: usize, settings: &Track) -> Command {
    Command::SetTrackGain {
        track,
        gain: fader_gain(settings.gain_db),
    }
}

fn pan_command(track: usize, settings: &Track) -> Command {
    Command::SetTrackPan {
        track,
        pan: settings.pan,
    }
}

fn mute_command(track: usize, settings: &Track) -> Command {
    Command::SetTrackMute {
        track,
        muted: settings.muted,
    }
}

fn solo_command(track: usize, settings: &Track) -> Command {
    Command::SetTrackSolo {
        track,
        soloed: settings.soloed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use daw_core::{AudioClip, render_offline};
    use std::path::Path;

    fn changes(
        sync: &mut EngineSync,
        project: &Project,
        media: &Media,
        clips: bool,
    ) -> Vec<Command> {
        let mut sent = Vec::new();
        sync.update(project, media, clips, |command| {
            sent.push(command);
            Ok::<(), ()>(())
        })
        .unwrap();
        sent
    }

    #[test]
    fn only_differences_are_sent() {
        let mut media = Media::default();
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)], vec![]]);
        let mut sync = EngineSync::new();
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetTempo(_),
                Command::SetPlaylist {
                    track: 0,
                    playlist: None
                }
            ]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        // L'audio arrive après coup.
        let audio = LoadedAudio::new(AudioClip::mono(vec![0.5; 48_000]), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetPlaylist {
                track: 0,
                playlist: Some(_)
            }]
        ));

        // Pendant un geste : les réglages passent, les clips attendent.
        project.tracks[1].pan = 0.5;
        project.tracks[0].clips[0].start = 2.0;
        assert!(matches!(
            changes(&mut sync, &project, &media, false)[..],
            [Command::SetTrackPan { track: 1, .. }]
        ));
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);

        // Piste supprimée : son emplacement redevient neutre.
        project.tracks.clear();
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
    }

    #[test]
    fn a_failed_send_is_retried() {
        let project = project(vec![vec![]]);
        let mut sync = EngineSync::new();
        let media = Media::default();
        assert!(sync.update(&project, &media, true, |_| Err(())).is_err());
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
    }

    #[test]
    fn splitting_and_moving_apart_plays_the_right_samples() {
        let mut media = Media::default();
        let ramp = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        media.insert(
            Path::new("clip.wav"),
            LoadedAudio::new(AudioClip::mono(ramp), 48_000),
        );
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        let render = |project: &Project| {
            let mut output = Vec::new();
            render_offline(48_000, full_setup(project, &media), 1.0, |left, _| {
                output.extend_from_slice(left);
                Ok::<(), ()>(())
            })
            .unwrap();
            output
        };
        let whole = render(&project);
        project.split_at(0.25, &Default::default());
        assert_eq!(render(&project), whole, "couper est inaudible");

        project.clip_mut(2).unwrap().start = 1.0;
        let moved = render(&project);
        assert_eq!(moved.len(), 48_000 + 36_000);
        assert_eq!(moved[30_000], 0.0);
        assert_eq!(moved[60_000], 0.5);
    }
}

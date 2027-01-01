//! Recopie le projet vers le moteur en n'envoyant que les différences. Annuler,
//! rétablir ou ouvrir un projet n'a donc besoin d'aucun code particulier.

use std::ops::Range;
use std::sync::Arc;

use daw_core::effects::EffectSettings;
use daw_core::{
    ArpSettings, Automation, AutomationLane, Command, LimiterSettings, MAX_BUSES, MAX_TRACKS,
    Playlist, Region, SideOutputs, Space, Strip, TempoMap,
};

use crate::automation;
use crate::kit::Pad;
use crate::media::{LoadedAudio, Media};
use crate::project::{Bus, Clip, MasterStrip, Project, Track, fader_gain};
use daw_core::sound::{SOURCES, Sound, SoundPlayer};

/// Dernier état connu du moteur pour une piste.
#[derive(Default)]
struct SentTrack {
    settings: Track,
    /// Arpège des touches ; `settings` a celui des clips, qui attend la fin d'un geste.
    live_arp: ArpSettings,
    /// Clips dont l'audio était disponible lors de l'envoi.
    ready: Vec<bool>,
    /// L'instrument est un plugin, même absent : le synthétiseur se tait.
    external: bool,
    outputs: Vec<(usize, usize)>,
    /// Sons du kit prêts lors de l'envoi.
    sounds: Vec<bool>,
    /// Fichiers du moteur de sons prêts lors de l'envoi.
    files: [bool; SOURCES],
    curves: Vec<AutomationLane>,
    /// Tempos suivis par l'arpège des clips.
    arp_tempo: Option<TempoMap>,
    /// La mémoire de l'écho et de la réverbération est en place.
    space: bool,
    /// Celle des voix du moteur de sons aussi.
    player: bool,
}

pub struct EngineSync {
    sample_rate: u32,
    tempo: Option<TempoMap>,
    loop_range: Option<Range<u64>>,
    /// Sur le tas : trop gros pour la pile. De même pour les bus.
    tracks: Vec<SentTrack>,
    buses: Vec<Bus>,
    bus_curves: Vec<Vec<AutomationLane>>,
    bus_spaces: [bool; MAX_BUSES],
    limiter: LimiterSettings,
    master_effects: EffectSettings,
    master_curves: Vec<AutomationLane>,
    master_space: bool,
}

impl EngineSync {
    /// Suppose un moteur neuf.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            tempo: None,
            loop_range: None,
            tracks: (0..MAX_TRACKS).map(|_| SentTrack::default()).collect(),
            buses: vec![Bus::default(); MAX_BUSES],
            bus_curves: vec![Vec::new(); MAX_BUSES],
            bus_spaces: Default::default(),
            limiter: LimiterSettings::default(),
            master_effects: EffectSettings::default(),
            master_curves: Vec::new(),
            master_space: false,
        }
    }

    /// Fait taire une piste audio dans `place`, le temps de l'y enregistrer. La
    /// prochaine mise à jour, une fois la prise posée, lui rend ses clips.
    pub fn mute_part<E>(
        &mut self,
        project: &Project,
        index: usize,
        place: &Range<f64>,
        media: &Media,
        mut send: impl FnMut(Command) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(track) = project.tracks.get(index).filter(|t| t.frozen.is_none()) else {
            return Ok(());
        };
        let kept = track.without(place);
        let tempo = project.tempo_map();
        if kept.clips != track.clips {
            send(playlist_command(
                index,
                &kept,
                media,
                &tempo,
                self.sample_rate,
            ))?;
            self.tracks[index].settings.clips = kept.clips;
        }
        Ok(())
    }

    /// Envoie les différences. `settled` est faux pendant un geste :
    /// les clips attendent, car changer le contenu d'une piste interrompt
    /// brièvement le son, et la boucle aussi, car elle pourrait éjecter la lecture. Si l'envoi
    /// échoue, le reste sera retenté au prochain appel.
    pub fn update<E>(
        &mut self,
        project: &Project,
        media: &Media,
        settled: bool,
        mut send: impl FnMut(Command) -> Result<(), E>,
    ) -> Result<(), E> {
        let tempo = project.tempo_map();
        if self.tempo.as_ref() != Some(&tempo) {
            send(Command::SetTempo(Arc::new(tempo.clone())))?;
            self.tempo = Some(tempo.clone());
        }
        let loop_range = project.loop_range.frames(self.sample_rate);
        if settled && self.loop_range != loop_range {
            send(Command::SetLoop(loop_range.clone()))?;
            self.loop_range = loop_range;
        }
        if project.limiter != self.limiter {
            send(Command::SetLimiter(project.limiter))?;
            self.limiter = project.limiter;
        }
        let empty = Track::default();
        for (index, sent) in self.tracks.iter_mut().enumerate() {
            let track = project.tracks.get(index).unwrap_or(&empty);
            let (muted, soloed) = project.heard(index);
            let track = &*track.played(media);
            let is_ready = |clip: &Clip| clip.is_midi() || media.of_clip(clip).is_some();
            // L'ancienne version joue tant que l'étirement n'est pas calculé.
            let waits = !sent.settings.clips.is_empty()
                && track.clips.iter().any(|clip| media.is_stretching(clip));
            if settled
                && !waits
                && (track.clips != sent.settings.clips
                    || track.written_arp() != sent.settings.written_arp()
                    || (sent.arp_tempo.is_some() && sent.arp_tempo.as_ref() != Some(&tempo))
                    || !track
                        .clips
                        .iter()
                        .map(is_ready)
                        .eq(sent.ready.iter().copied()))
            {
                send(playlist_command(
                    index,
                    track,
                    media,
                    &tempo,
                    self.sample_rate,
                ))?;
                sent.settings.clips.clone_from(&track.clips);
                sent.ready = track.clips.iter().map(is_ready).collect();
                sent.arp_tempo = track.written_arp().map(|_| tempo.clone());
                sent.settings.arp = track.arp;
            }
            if track.arp != sent.live_arp {
                send(Command::SetArp {
                    track: index,
                    settings: track.arp,
                })?;
                sent.live_arp = track.arp;
            }
            let external = track.instrument_plugin.is_some();
            if (track.instrument, external) != (sent.settings.instrument, sent.external) {
                send(instrument_command(index, track))?;
                sent.settings.instrument = track.instrument;
                sent.external = external;
            }
            // Comme les clips, un nouveau chemin interrompt brièvement la piste.
            let outputs: Vec<_> = track.side_outputs().collect();
            if settled && outputs != sent.outputs {
                send(side_outputs_command(index, &outputs))?;
                sent.outputs = outputs;
            }
            let kit = track.kit.as_ref().filter(|_| !external);
            let is_ready = |pad: &Pad| media.sound(&pad.sound).is_some();
            let ready = kit.iter().flat_map(|kit| kit.pads.iter().map(is_ready));
            if kit != sent.settings.kit.as_ref() || !ready.clone().eq(sent.sounds.iter().copied()) {
                send(bank_command(index, track, media))?;
                sent.sounds = ready.collect();
                sent.settings.kit = kit.cloned();
            }
            let sound = track.sound.as_ref().filter(|_| !external);
            if sound.is_some() && !sent.player {
                send(sound_player_command(index, self.sample_rate))?;
                sent.player = true;
            }
            let files = sound.map_or([false; SOURCES], |slot| {
                media.clips_of(slot).map(|clip| clip.is_some())
            });
            if sound != sent.settings.sound.as_ref() || files != sent.files {
                send(sound_command(index, track, media))?;
                sent.files = files;
                sent.settings.sound = sound.cloned();
            }
            if track.gain_db != sent.settings.gain_db {
                send(gain_command(index, track))?;
                sent.settings.gain_db = track.gain_db;
            }
            if track.pan != sent.settings.pan {
                send(pan_command(index, track))?;
                sent.settings.pan = track.pan;
            }
            if muted != sent.settings.muted {
                send(Command::SetTrackMute {
                    track: index,
                    muted,
                })?;
                sent.settings.muted = muted;
            }
            if soloed != sent.settings.soloed {
                send(Command::SetTrackSolo {
                    track: index,
                    soloed,
                })?;
                sent.settings.soloed = soloed;
            }
            if track.effects.uses_space() && !sent.space {
                send(space_command(Strip::Track(index), self.sample_rate))?;
                sent.space = true;
            }
            if track.effects != sent.settings.effects {
                send(effects_command(Strip::Track(index), track.effects))?;
                sent.settings.effects = track.effects;
            }
            if track.output != sent.settings.output {
                send(output_command(index, track))?;
                sent.settings.output = track.output;
            }
            for bus in 0..MAX_BUSES {
                if track.send_db(bus) != sent.settings.send_db(bus) {
                    send(send_command(index, track, bus))?;
                    sent.settings.set_send(bus, track.send_db(bus));
                }
            }
            let curves = track_curves(track, self.sample_rate);
            if curves != sent.curves {
                send(automation_command(Strip::Track(index), &curves))?;
                sent.curves = curves;
            }
        }
        let empty = Bus::default();
        for (index, sent) in self.buses.iter_mut().enumerate() {
            let bus = project.buses.get(index).unwrap_or(&empty);
            if bus.effects.uses_space() && !self.bus_spaces[index] {
                send(space_command(Strip::Bus(index), self.sample_rate))?;
                self.bus_spaces[index] = true;
            }
            if bus.effects != sent.effects {
                send(effects_command(Strip::Bus(index), bus.effects))?;
                sent.effects = bus.effects;
            }
            if (bus.gain_db, bus.pan, bus.muted) != (sent.gain_db, sent.pan, sent.muted) {
                send(bus_command(index, bus))?;
                (sent.gain_db, sent.pan, sent.muted) = (bus.gain_db, bus.pan, bus.muted);
            }
            if bus.output != sent.output {
                send(bus_output_command(index, bus))?;
                sent.output = bus.output;
            }
            for to in 0..MAX_BUSES {
                if bus.send_db(to) != sent.send_db(to) {
                    send(bus_send_command(index, bus, to))?;
                    sent.set_send(to, bus.send_db(to));
                }
            }
            let curves = bus_curves(bus, self.sample_rate);
            if curves != self.bus_curves[index] {
                send(automation_command(Strip::Bus(index), &curves))?;
                self.bus_curves[index] = curves;
            }
        }
        let master = &project.master;
        if master.effects.uses_space() && !self.master_space {
            send(space_command(Strip::Master, self.sample_rate))?;
            self.master_space = true;
        }
        if master.effects != self.master_effects {
            send(effects_command(Strip::Master, master.effects))?;
            self.master_effects = master.effects;
        }
        let curves = master_curves(master, self.sample_rate);
        if curves != self.master_curves {
            send(automation_command(Strip::Master, &curves))?;
            self.master_curves = curves;
        }
        Ok(())
    }
}

/// Commandes qui jouent ce seul clip dès le début, sans sa piste.
pub fn part_setup(clip: &Clip, audio: &LoadedAudio) -> Vec<Command> {
    let region = Region {
        start: 0,
        ..clip.region(audio)
    };
    vec![Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(Playlist::new(vec![region]))),
    }]
}

/// Toutes les commandes décrivant le projet, pour un rendu hors ligne. Sans la
/// boucle : l'export lit le projet une seule fois, du début à la fin.
pub fn full_setup(project: &Project, media: &Media, sample_rate: u32) -> Vec<Command> {
    let mut commands = vec![
        Command::SetTempo(Arc::new(project.tempo_map())),
        Command::SetLimiter(project.limiter),
    ];
    let tempo = project.tempo_map();
    let played: Vec<_> = project
        .tracks
        .iter()
        .map(|track| track.played(media))
        .collect();
    let tracks = played.iter().map(|track| &track.effects);
    let tracks = tracks.enumerate();
    let tracks = tracks.map(|(index, effects)| (Strip::Track(index), effects));
    let buses = project.buses.iter().map(|bus| &bus.effects).enumerate();
    let buses = buses.map(|(index, effects)| (Strip::Bus(index), effects));
    let master = [(Strip::Master, &project.master.effects)];
    for (strip, effects) in tracks.chain(buses).chain(master) {
        if effects.uses_space() {
            commands.push(space_command(strip, sample_rate));
        }
    }
    for (index, track) in played.iter().enumerate() {
        let (muted, soloed) = project.heard(index);
        commands.extend([
            playlist_command(index, track, media, &tempo, sample_rate),
            instrument_command(index, track),
            bank_command(index, track, media),
            gain_command(index, track),
            pan_command(index, track),
            Command::SetTrackMute {
                track: index,
                muted,
            },
            Command::SetTrackSolo {
                track: index,
                soloed,
            },
            effects_command(Strip::Track(index), track.effects),
            output_command(index, track),
            automation_command(Strip::Track(index), &track_curves(track, sample_rate)),
        ]);
        if track.sound.is_some() {
            commands.extend([
                sound_player_command(index, sample_rate),
                sound_command(index, track, media),
            ]);
        }
        let outputs: Vec<_> = track.side_outputs().collect();
        if !outputs.is_empty() {
            commands.push(side_outputs_command(index, &outputs));
        }
        commands.extend((0..project.buses.len()).map(|bus| send_command(index, track, bus)));
    }
    for (index, bus) in project.buses.iter().enumerate() {
        commands.extend([
            bus_command(index, bus),
            bus_output_command(index, bus),
            effects_command(Strip::Bus(index), bus.effects),
            automation_command(Strip::Bus(index), &bus_curves(bus, sample_rate)),
        ]);
        commands.extend((0..project.buses.len()).map(|to| bus_send_command(index, bus, to)));
    }
    commands.extend([
        effects_command(Strip::Master, project.master.effects),
        automation_command(Strip::Master, &master_curves(&project.master, sample_rate)),
    ]);
    commands
}

fn master_curves(master: &MasterStrip, sample_rate: u32) -> Vec<AutomationLane> {
    automation::lanes(&master.automation, None, &master.plugins, sample_rate)
}

fn track_curves(track: &Track, sample_rate: u32) -> Vec<AutomationLane> {
    let instrument = track.instrument_plugin.as_ref();
    automation::lanes(&track.automation, instrument, &track.plugins, sample_rate)
}

fn bus_curves(bus: &Bus, sample_rate: u32) -> Vec<AutomationLane> {
    automation::lanes(&bus.automation, None, &bus.plugins, sample_rate)
}

fn automation_command(strip: Strip, curves: &[AutomationLane]) -> Command {
    Command::SetAutomation {
        strip,
        automation: (!curves.is_empty()).then(|| Box::new(Automation::new(curves.iter().cloned()))),
    }
}

fn playlist_command(
    index: usize,
    track: &Track,
    media: &Media,
    tempo: &TempoMap,
    sample_rate: u32,
) -> Command {
    let regions = track.regions(media);
    let notes = track.placed_notes(tempo, sample_rate);
    let controls = track.placed_controls(sample_rate);
    // Sans notes, les courbes règlent encore l'instrument joué en direct.
    let has_content = !(regions.is_empty() && notes.is_empty() && controls.is_empty());
    Command::SetPlaylist {
        track: index,
        playlist: has_content.then(|| {
            let playlist = Playlist::new(regions).with_notes(notes);
            Arc::new(playlist.with_controls(controls))
        }),
    }
}

fn instrument_command(track: usize, settings: &Track) -> Command {
    Command::SetInstrument {
        track,
        settings: settings
            .instrument_plugin
            .is_none()
            .then(|| settings.instrument.unwrap_or_default()),
    }
}

fn side_outputs_command(track: usize, outputs: &[(usize, usize)]) -> Command {
    Command::SetSideOutputs {
        track,
        outputs: (!outputs.is_empty()).then(|| Box::new(SideOutputs::new(outputs.iter().copied()))),
    }
}

/// Un plugin, même absent, fait taire l'échantillonneur.
fn bank_command(track: usize, settings: &Track, media: &Media) -> Command {
    let kit = settings.kit.as_ref();
    let kit = kit.filter(|_| settings.instrument_plugin.is_none());
    Command::SetBank {
        track,
        bank: kit.map(|kit| kit.bank(media)),
    }
}

fn sound_player_command(track: usize, sample_rate: u32) -> Command {
    Command::SetSoundPlayer {
        track,
        player: Some(Box::new(SoundPlayer::new(sample_rate))),
    }
}

/// Un plugin fait taire le moteur de sons aussi.
fn sound_command(track: usize, settings: &Track, media: &Media) -> Command {
    let slot = settings.sound.as_ref();
    let slot = slot.filter(|_| settings.instrument_plugin.is_none());
    Command::SetSound {
        track,
        sound: slot.map(|slot| {
            let clips = media.clips_of(slot);
            Arc::new(Sound::new(slot.settings.clone(), clips))
        }),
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

fn space_command(strip: Strip, sample_rate: u32) -> Command {
    Command::SetSpace {
        strip,
        space: Some(Box::new(Space::new(sample_rate))),
    }
}

fn effects_command(strip: Strip, effects: EffectSettings) -> Command {
    Command::SetEffects { strip, effects }
}

fn output_command(track: usize, settings: &Track) -> Command {
    Command::SetTrackOutput {
        track,
        bus: settings.output,
    }
}

fn send_command(track: usize, settings: &Track, bus: usize) -> Command {
    Command::SetTrackSend {
        track,
        bus,
        gain: fader_gain(settings.send_db(bus)),
    }
}

fn bus_command(bus: usize, settings: &Bus) -> Command {
    Command::SetBus {
        bus,
        gain: fader_gain(settings.gain_db),
        pan: settings.pan,
        muted: settings.muted,
    }
}

fn bus_output_command(bus: usize, settings: &Bus) -> Command {
    Command::SetBusOutput {
        bus,
        output: settings.output,
    }
}

fn bus_send_command(bus: usize, settings: &Bus, to: usize) -> Command {
    Command::SetBusSend {
        bus,
        to,
        gain: fader_gain(settings.send_db(to)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::Target;
    use crate::curve::Point;
    use crate::kit::Kit;
    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use crate::project::{GAIN_FLOOR_DB, LoopRange, Note};
    use daw_core::{AudioClip, render_offline};
    use daw_io::Shape;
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
    fn separate_outputs_are_sent_once_outside_gestures() {
        let media = Media::default();
        let mut project = project(vec![vec![]]);
        project.add_bus();
        project.tracks[0].instrument_plugin = Some(crate::plugins::missing(1));
        let mut sync = EngineSync::new(48_000);
        let mut paths = |project: &Project, settled: bool| {
            let sent = changes(&mut sync, project, &media, settled).into_iter();
            sent.filter_map(|command| match command {
                Command::SetSideOutputs { track: 0, outputs } => Some(format!("{outputs:?}")),
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        assert!(paths(&project, true).is_empty());
        let slot = project.tracks[0].instrument_plugin.as_mut().unwrap();
        slot.outputs.insert(1, 0);
        assert!(paths(&project, false).is_empty());
        assert_eq!(paths(&project, true), ["Some([(1, 0)])"]);
        assert!(paths(&project, true).is_empty());
        let setup = full_setup(&project, &media, 48_000);
        let is_path = |command: &&Command| matches!(command, Command::SetSideOutputs { .. });
        assert_eq!(setup.iter().filter(is_path).count(), 1);
        project.tracks[0].instrument_plugin = None;
        assert_eq!(paths(&project, true), ["None"]);
    }

    #[test]
    fn only_differences_are_sent() {
        let mut media = Media::default();
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)], vec![]]);
        let mut sync = EngineSync::new(48_000);
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetTempo(_),
                Command::SetLimiter(_),
                Command::SetPlaylist {
                    track: 0,
                    playlist: None
                }
            ]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        // L'audio arrive après coup.
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 48_000]), 48_000);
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

        // La boucle aussi attend la fin du geste.
        project.loop_range = LoopRange::between(1.0, 2.0).unwrap();
        assert!(changes(&mut sync, &project, &media, false).is_empty());
        assert!(matches!(
            &changes(&mut sync, &project, &media, true)[..],
            [Command::SetLoop(Some(range))] if *range == (48_000..96_000)
        ));
        // Et l'export l'ignore.
        assert!(
            !full_setup(&project, &media, 48_000)
                .iter()
                .any(|command| matches!(command, Command::SetLoop(_)))
        );

        // Piste supprimée : son emplacement redevient neutre.
        project.tracks.clear();
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
    }

    #[test]
    fn a_replaced_part_is_silent_until_the_take_is_placed() {
        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 96_000]), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        let project = project(vec![vec![clip(1, 0.0, 2.0)]]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        let mut sent = Vec::new();
        let mut mute = |place: Range<f64>, sync: &mut EngineSync| {
            sync.mute_part(&project, 0, &place, &media, |command| {
                sent.push(command);
                Ok::<(), ()>(())
            })
            .unwrap();
            std::mem::take(&mut sent)
        };
        // Rien à taire là : rien n'est interrompu.
        assert!(mute(3.0..4.0, &mut sync).is_empty());
        let commands = mute(0.5..1.0, &mut sync);
        let mut heard = Vec::new();
        render_offline(48_000, commands, 1.0, |left, _| {
            heard.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        assert_eq!(
            (heard[12_000], heard[36_000], heard[60_000]),
            (0.5, 0.0, 0.5)
        );
        // Pendant la prise, la piste reste ainsi ; après, elle retrouve ses clips.
        assert!(changes(&mut sync, &project, &media, false).is_empty());
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
    }

    #[test]
    fn the_old_sound_plays_until_the_new_one_is_ready() {
        let mut media = Media::default();
        let path = Path::new("clip.wav");
        let audio = |seconds: usize| {
            LoadedAudio::in_memory(AudioClip::mono(vec![0.5; seconds * 48_000]), 48_000)
        };
        media.insert(path, audio(1));
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.tracks[0].clips[0].scale(2.0);
        assert!(changes(&mut sync, &project, &media, true).is_empty());
        media.insert_shaped(path, Shape::new(2.0, 0.0), audio(2));
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        // Dans un projet qu'on vient d'ouvrir, il n'y a rien d'ancien à garder.
        media.clear();
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
    }

    #[test]
    fn buses_and_effects_reach_the_engine_and_the_export() {
        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 48_000]), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.add_bus();
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        project.tracks[0].output = Some(0);
        project.tracks[0].set_send(0, 0.0);
        project.tracks[0].effects.eq.enabled = true;
        project.buses[0].gain_db = GAIN_FLOOR_DB;
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 4);
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        let mut peak = 0.0_f32;
        render_offline(
            48_000,
            full_setup(&project, &media, 48_000),
            1.0,
            |left, _| {
                peak = left.iter().fold(peak, |peak, s| peak.max(s.abs()));
                Ok::<(), std::io::Error>(())
            },
        )
        .unwrap();
        assert_eq!(peak, 0.0, "le bus est coupé");

        // Un second bus reçoit le premier.
        project.add_bus();
        project.buses[0].output = Some(1);
        project.buses[0].set_send(1, -6.0);
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        project.remove_bus(0);
        // Sorties, départs et volume du bus reviennent à l'état neutre.
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 5);
    }

    #[test]
    fn an_echo_brings_its_memory_once_and_the_export_keeps_its_tempo() {
        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![2.0; 4_800]), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        let mut project = project(vec![vec![clip(1, 0.0, 0.1)]]);
        project.add_bus();
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.buses[0].effects.echo.enabled = true;
        project.tracks[0].output = Some(0);
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetTrackOutput { .. },
                Command::SetSpace { .. },
                Command::SetEffects { .. }
            ]
        ));
        project.buses[0].effects.echo.mix = 1.0;
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);

        // Trois quarts de temps à 60 BPM.
        project.tempo = 60.0;
        let mut output = Vec::new();
        render_offline(
            48_000,
            full_setup(&project, &media, 48_000),
            1.0,
            |left, _| {
                output.extend_from_slice(left);
                Ok::<(), std::io::Error>(())
            },
        )
        .unwrap();
        let first = output.iter().position(|sample| sample.abs() > 0.01);
        assert!((36_000..36_010).contains(&first.unwrap()));
        assert!(output.iter().all(|sample| sample.abs() < 0.9), "limité");
    }

    #[test]
    fn a_frozen_track_sounds_like_the_original() {
        let render = |project: &Project, media: &Media| {
            let (mut left, mut right) = (Vec::new(), Vec::new());
            render_offline(48_000, full_setup(project, media, 48_000), 1.0, |l, r| {
                left.extend_from_slice(l);
                right.extend_from_slice(r);
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
            (left, right)
        };
        let mut media = Media::default();
        media.set_sample_rate(48_000);
        let mut project = Project::default();
        project.add_midi_track();
        let clip = project.add_midi_clip(0, 0.25, 1.0).unwrap();
        project.clip_mut(clip).unwrap().notes = Some(vec![Note {
            start: 0.0,
            length: 0.3,
            pitch: 60,
            velocity: 0.8,
        }]);
        let track = &mut project.tracks[0];
        (track.gain_db, track.pan) = (-6.0, 0.4);
        track.effects.compressor.enabled = true;
        track.effects.echo.enabled = true;
        // Un pilote muet, dont le rendu gelé doit garder l'effet.
        track.effects.compressor.threshold_db = -40.0;
        track.effects.compressor.key = Some(1);
        project.add_midi_track();
        let driver = project.add_midi_clip(1, 0.35, 1.0).unwrap();
        project.clip_mut(driver).unwrap().notes = Some(vec![Note {
            start: 0.0,
            length: 0.1,
            pitch: 40,
            velocity: 1.0,
        }]);
        project.tracks[1].muted = true;
        let original = render(&project, &media);

        let source = project.to_freeze(0).unwrap();
        let (left, right) = render(&source, &media);
        let audio = LoadedAudio::in_memory(AudioClip::stereo(left, right), 48_000);
        media.insert(Path::new("gel.wav"), audio);
        assert!(project.freeze(&source, "gel.wav".into()));
        let frozen = render(&project, &media);
        assert!(original.0.iter().any(|sample| sample.abs() > 0.05));
        for (before, after) in [(&original.0, &frozen.0), (&original.1, &frozen.1)] {
            let length = before.len().max(after.len());
            let at = |samples: &[f32], index: usize| samples.get(index).copied().unwrap_or(0.0);
            let worst = (0..length)
                .map(|index| (at(before, index) - at(after, index)).abs())
                .fold(0.0, f32::max);
            assert!(worst < 1.0e-3, "{worst}");
        }
    }

    #[test]
    fn a_folder_mutes_and_solos_its_tracks_in_one_click() {
        let media = Media::default();
        let mut project = project(vec![Vec::new(); 4]);
        project.tracks[1].muted = true;
        let id = project.add_folder("Dossier".into(), &[1, 2]).0.unwrap();
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.folder_mut(id).unwrap().muted = true;
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetTrackMute {
                track: 2,
                muted: true
            }]
        ));
        // La piste déjà muette le reste quand le dossier ne l'est plus.
        let folder = project.folder_mut(id).unwrap();
        (folder.muted, folder.soloed) = (false, true);
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetTrackSolo {
                    track: 1,
                    soloed: true
                },
                Command::SetTrackMute {
                    track: 2,
                    muted: false
                },
                Command::SetTrackSolo {
                    track: 2,
                    soloed: true
                }
            ]
        ));
        let setup = full_setup(&project, &media, 48_000);
        let solos = setup
            .iter()
            .filter(|command| matches!(command, Command::SetTrackSolo { soloed: true, .. }));
        assert_eq!(solos.count(), 2);
        // Geler une piste d'un dossier muet rend tout de même son son.
        let folder = project.folder_mut(id).unwrap();
        (folder.muted, folder.soloed) = (true, true);
        project.tracks[2].effects.compressor.enabled = true;
        project.tracks[2].effects.compressor.key = Some(1);
        let source = project.to_freeze(2).unwrap();
        assert_eq!(source.heard(0), (false, false));
        assert_eq!(source.heard(1), (true, false));
    }

    #[test]
    fn the_master_strip_sends_only_what_changed() {
        let media = Media::default();
        let mut project = project(vec![]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.master.effects.reverb.enabled = true;
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetSpace {
                    strip: Strip::Master,
                    ..
                },
                Command::SetEffects {
                    strip: Strip::Master,
                    ..
                }
            ]
        ));
        project.master.automation = vec![automation::Automation {
            target: Target::Effect(daw_core::effects::EffectParam::ReverbMix),
            points: vec![Point {
                time: 0.0,
                value: 0.5,
            }],
        }];
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetAutomation {
                strip: Strip::Master,
                automation: Some(_)
            }]
        ));
        project.master = MasterStrip::default();
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
        assert!(changes(&mut sync, &project, &media, true).is_empty());
    }

    #[test]
    fn an_arpeggio_follows_the_tempo_and_waits_for_the_end_of_a_drag() {
        let media = Media::default();
        let mut project = Project::default();
        project.add_midi_track();
        let id = project.add_midi_clip(0, 0.0, 4.0).unwrap();
        let (_, clip) = project.find(id).unwrap();
        let held = |pitch| crate::project::Note {
            start: 0.0,
            length: 2.0,
            pitch,
            velocity: 0.8,
        };
        project.tracks[0].clips[clip].notes = Some(vec![held(60), held(64)]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.tracks[0].arp.enabled = true;
        assert!(matches!(
            changes(&mut sync, &project, &media, false)[..],
            [Command::SetArp { .. }]
        ));
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetPlaylist { .. }]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());
        // Retenir les touches ne concerne pas les clips.
        project.tracks[0].arp.hold = true;
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetArp { .. }]
        ));
        project.tempo *= 2.0;
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetTempo(_), Command::SetPlaylist { .. }]
        ));
        project.tracks[0].arp.enabled = false;
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
        project.tempo /= 2.0;
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
    }

    #[test]
    fn a_kit_waits_for_its_sounds_and_yields_to_a_plugin() {
        let mut media = Media::default();
        media.set_sample_rate(48_000);
        let mut project = Project::default();
        project.add_midi_track();
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        let mut kit = Kit::default();
        kit.add(vec!["kick.wav".into()], Some(36));
        project.tracks[0].kit = Some(kit);
        let is_bank = |sent: &[Command], full: bool| matches!(sent, [Command::SetBank { bank, .. }] if bank.is_some() == full);
        assert!(is_bank(&changes(&mut sync, &project, &media, true), true));
        assert!(changes(&mut sync, &project, &media, true).is_empty());
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 480]), 48_000);
        media.insert(Path::new("kick.wav"), audio);
        assert!(is_bank(&changes(&mut sync, &project, &media, true), true));
        assert!(changes(&mut sync, &project, &media, true).is_empty());
        project.tracks[0].kit = None;
        assert!(is_bank(&changes(&mut sync, &project, &media, true), false));
        assert!(changes(&mut sync, &project, &media, true).is_empty());
    }

    #[test]
    fn a_sound_is_sent_once_and_yields_to_the_others() {
        let media = Media::default();
        let mut project = Project::default();
        project.add_midi_track();
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.tracks[0].sound = Some(Default::default());
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [
                Command::SetSoundPlayer { .. },
                Command::SetSound { sound: Some(_), .. }
            ]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());
        project.tracks[0].sound = None;
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetSound { sound: None, .. }]
        ));
        // Un fichier audio arrive après le son qui s'en sert.
        let mut slot = crate::sounds::SoundSlot::default();
        slot.settings.sources[1] = crate::sound_params::Family::Sample.kind();
        slot.files[1] = Some("a.wav".into());
        project.tracks[0].sound = Some(slot);
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
        let mut loaded = Media::default();
        let clip = daw_core::AudioClip::mono(vec![0.5; 100]);
        let audio = crate::media::LoadedAudio::in_memory(clip, 48_000);
        loaded.insert(std::path::Path::new("a.wav"), audio);
        assert_eq!(changes(&mut sync, &project, &loaded, true).len(), 1);
        assert!(changes(&mut sync, &project, &loaded, true).is_empty());
        project.tracks[0].sound = None;
        changes(&mut sync, &project, &media, true);
        // La mémoire des voix reste, pour le prochain son.
        project.tracks[0].sound = Some(Default::default());
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 1);
    }

    #[test]
    fn midi_reaches_the_engine_and_the_export() {
        let media = Media::default();
        let mut project = Project::default();
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        project.add_midi_track();
        let id = project.add_midi_clip(0, 0.5, 1.0).unwrap();
        // L'instrument est encore celui par défaut du moteur, mais il est nommé.
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
        project.clip_mut(id).unwrap().notes = Some(vec![Note {
            start: 0.0,
            length: 0.5,
            pitch: 60,
            velocity: 1.0,
        }]);
        assert!(matches!(
            changes(&mut sync, &project, &media, true)[..],
            [Command::SetPlaylist {
                track: 0,
                playlist: Some(_)
            }]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        let mut output = Vec::new();
        let setup = full_setup(&project, &media, 48_000);
        render_offline(48_000, setup, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        let first = output.iter().position(|sample| *sample != 0.0).unwrap();
        assert!((24_000..24_010).contains(&first), "{first}");
        assert!(output.len() > 48_000);
    }

    #[test]
    fn curves_reach_the_engine_live_and_the_export() {
        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 96_000]), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        let mut project = project(vec![vec![clip(1, 0.0, 2.0)]]);
        let mut sync = EngineSync::new(48_000);
        changes(&mut sync, &project, &media, true);
        let point = |time, value| Point { time, value };
        project.tracks[0].automation.push(automation::Automation {
            target: Target::Volume,
            points: vec![point(0.0, 0.0), point(1.0, 0.0), point(1.1, GAIN_FLOOR_DB)],
        });
        // Même pendant un geste : la courbe s'entend pendant qu'on la dessine.
        assert!(matches!(
            changes(&mut sync, &project, &media, false)[..],
            [Command::SetAutomation {
                automation: Some(_),
                ..
            }]
        ));
        assert!(changes(&mut sync, &project, &media, true).is_empty());

        let mut output = Vec::new();
        let setup = full_setup(&project, &media, 48_000);
        render_offline(48_000, setup, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        assert_eq!((output[0], output[47_000]), (0.5, 0.5));
        assert_eq!(output[60_000], 0.0);

        project.tracks[0].automation.clear();
        assert!(matches!(
            changes(&mut sync, &project, &media, false)[..],
            [Command::SetAutomation {
                automation: None,
                ..
            }]
        ));
    }

    #[test]
    fn a_failed_send_is_retried() {
        let project = project(vec![vec![]]);
        let mut sync = EngineSync::new(48_000);
        let media = Media::default();
        assert!(sync.update(&project, &media, true, |_| Err(())).is_err());
        // Le tempo et le limiteur.
        assert_eq!(changes(&mut sync, &project, &media, true).len(), 2);
    }

    #[test]
    fn splitting_and_moving_apart_plays_the_right_samples() {
        let mut media = Media::default();
        let ramp = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        media.insert(
            Path::new("clip.wav"),
            LoadedAudio::in_memory(AudioClip::mono(ramp), 48_000),
        );
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        let render = |project: &Project| {
            let mut output = Vec::new();
            render_offline(
                48_000,
                full_setup(project, &media, 48_000),
                1.0,
                |left, _| {
                    output.extend_from_slice(left);
                    Ok::<(), std::io::Error>(())
                },
            )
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

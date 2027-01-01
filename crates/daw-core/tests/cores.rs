//! Un projet réparti sur plusieurs threads : même son, et aucune allocation nulle part.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::effects::EffectSettings;
use daw_core::synth::{Note, SynthSettings};
use daw_core::{
    AudioClip, Command, EngineHandle, Events, Helpers, PlayState, Playlist, Plugin, SideOutputs,
    Space, Strip, create_engine_with,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const TRACKS: usize = 40;

/// Instrument lent à deux sorties, qui compte les threads où il passe.
struct Slow {
    side: [[f32; 128]; 2],
    frame: u64,
    pitch: f32,
}

static ELSEWHERE: AtomicUsize = AtomicUsize::new(0);

impl Plugin for Slow {
    fn latency(&self) -> usize {
        37
    }

    fn extra_outputs(&self) -> usize {
        1
    }

    fn extra_output(&self, _output: usize) -> [&[f32]; 2] {
        let [left, right] = &self.side;
        [left, right]
    }

    fn process(&mut self, _: &PlayState, _: Events, left: &mut [f32], right: &mut [f32]) {
        if std::thread::current().name() == Some("rustudio-audio") {
            ELSEWHERE.fetch_add(1, Ordering::Relaxed);
        }
        for index in 0..left.len() {
            let turn = self.frame as f32 * self.pitch / RATE as f32;
            self.frame += 1;
            let wave = (1..60).fold(0.0, |sum, k| sum + (TAU * turn * k as f32).sin() / k as f32);
            (left[index], right[index]) = (wave * 0.03, wave * 0.02);
            (self.side[0][index], self.side[1][index]) = (wave * 0.01, -wave * 0.01);
        }
    }
}

/// Pistes, bus enchaînés, départs, pilotes et effets.
fn send_project(handle: &mut EngineHandle) {
    let mut send = |command| handle.send(command).unwrap();
    for track in 0..TRACKS {
        let strip = Strip::Track(track);
        let mut effects = EffectSettings::default();
        (effects.eq.enabled, effects.compressor.enabled) = (true, true);
        effects.chorus.enabled = track % 3 == 0;
        // Une chaîne de trois, et plusieurs pistes derrière le même pilote.
        effects.compressor.key = match track {
            4 => Some(9),
            9 => Some(2),
            20..30 => Some(9),
            _ => None,
        };
        effects.compressor.threshold_db = -40.0;
        send(Command::SetEffects { strip, effects });
        let notes = (0..8).map(|index| Note {
            start: index * 5_000 + track as u64 * 131,
            length: 4_000,
            pitch: 40 + track as u8,
            velocity: 0.7,
        });
        let wave = (0..40_000).map(|i| (TAU * (80 + 7 * track) as f32 * i as f32 / 48e3).sin());
        let playlist = if track % 4 == 0 {
            Playlist::single(
                Arc::new(AudioClip::mono(wave.map(|s| s * 0.1).collect())),
                77,
            )
        } else {
            Playlist::new(Vec::new()).with_notes(notes.collect())
        };
        let playlist = Some(Arc::new(playlist));
        send(Command::SetPlaylist { track, playlist });
        if track % 4 == 1 {
            let plugin = Slow {
                side: [[0.0; 128]; 2],
                frame: 0,
                pitch: 60.0 + track as f32,
            };
            let plugin: Option<Box<dyn Plugin>> = Some(Box::new(plugin));
            send(Command::SetInstrumentPlugin { track, plugin });
            let outputs = Some(Box::new(SideOutputs::new([(0, track % 5)])));
            send(Command::SetSideOutputs { track, outputs });
        } else {
            let settings = Some(SynthSettings::default());
            send(Command::SetInstrument { track, settings });
        }
        let bus = (track % 3 > 0).then_some(track % 6);
        send(Command::SetTrackOutput { track, bus });
        send(Command::SetTrackSend {
            track,
            bus: 7,
            gain: 0.31,
        });
    }
    for bus in 0..8 {
        let strip = Strip::Bus(bus);
        let mut effects = EffectSettings::default();
        effects.compressor.enabled = true;
        effects.compressor.key = (bus == 3).then_some(2);
        effects.reverb.enabled = true;
        let space = Some(Box::new(Space::new(RATE)));
        send(Command::SetSpace { strip, space });
        send(Command::SetEffects { strip, effects });
        let output = [
            Some(6),
            Some(6),
            Some(7),
            None,
            None,
            Some(6),
            Some(7),
            None,
        ][bus];
        send(Command::SetBusOutput { bus, output });
    }
    send(Command::Play);
}

/// Le même projet, joué par blocs de `block` échantillons.
fn play(helpers: Helpers, block: usize) -> Vec<[u32; 2]> {
    let (mut handle, mut processor) = create_engine_with(RATE, helpers);
    send_project(&mut handle);
    let mut sound = Vec::new();
    let (mut left, mut right) = (vec![0.0_f32; block], vec![0.0_f32; block]);
    while sound.len() < 48_000 {
        assert_no_alloc(|| processor.process(&mut left, &mut right));
        let pairs = left.iter().zip(&right);
        sound.extend(pairs.map(|(left, right)| [left.to_bits(), right.to_bits()]));
    }
    assert!(left.iter().any(|sample| *sample != 0.0));
    assert!(handle.load() > 0.0);
    assert!(handle.strip_load(Strip::Track(1)) > handle.strip_load(Strip::Track(100)));
    sound
}

#[test]
fn the_sound_does_not_depend_on_the_number_of_threads() {
    let alone = play(Helpers::NONE, 480);
    for count in [1, 3, 7] {
        let helpers = Helpers {
            count,
            start: |work| assert_no_alloc(work),
        };
        assert!(play(helpers, 480) == alone, "{count} aides");
    }
    assert!(
        ELSEWHERE.load(Ordering::Relaxed) > 0,
        "les aides n'ont rien fait"
    );
}

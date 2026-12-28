//! Plugins externes, remplacés ici par de faux plugins au comportement connu.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::synth::Note;
use daw_core::{
    AudioClip, AudioProcessor, Command, ControlPoint, Controller, EngineHandle, Events, MAX_BLOCK,
    MAX_PLUGIN_LATENCY, PlayState, Playlist, Plugin, Region, SideOutputs, Strip, create_engine,
    render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;

/// Retarde, puis répète le son `echoes` fois toutes les demi-secondes. Une note
/// tenue ajoute un signal constant, que la molette de hauteur change.
struct Fake {
    history: Vec<[f32; 2]>,
    position: usize,
    latency: usize,
    echoes: usize,
    held: i32,
    bend: f32,
    alive: Arc<AtomicUsize>,
}

impl Fake {
    fn boxed(latency: usize, echoes: usize, alive: &Arc<AtomicUsize>) -> Option<Box<dyn Plugin>> {
        alive.fetch_add(1, Ordering::Relaxed);
        Some(Box::new(Self {
            history: vec![[0.0; 2]; 1 << 18],
            position: 0,
            latency,
            echoes,
            held: 0,
            bend: 0.0,
            alive: Arc::clone(alive),
        }))
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Plugin for Fake {
    fn latency(&self) -> usize {
        self.latency
    }

    fn process(&mut self, _state: &PlayState, events: Events, left: &mut [f32], right: &mut [f32]) {
        let mask = self.history.len() - 1;
        let mut notes = events.notes.iter().peekable();
        let mut controls = events.controls.iter().peekable();
        for (index, (left, right)) in left.iter_mut().zip(right).enumerate() {
            while let Some(note) = notes.next_if(|note| note.time as usize == index) {
                self.held += if note.velocity.is_some() { 1 } else { -1 };
            }
            while let Some(event) = controls.next_if(|event| event.time as usize == index) {
                if event.controller == Controller::PITCH_BEND {
                    self.bend = event.value;
                }
            }
            self.history[self.position & mask] = [*left, *right];
            let mut output = [0.0; 2];
            for echo in 0..=self.echoes {
                let delay = self.latency + echo * RATE as usize / 2;
                let past = self.history[self.position.wrapping_sub(delay) & mask];
                output[0] += past[0] * 0.5_f32.powi(echo as i32);
                output[1] += past[1] * 0.5_f32.powi(echo as i32);
            }
            let tone = self.held as f32 * 0.25 * (1.0 + self.bend);
            [*left, *right] = [output[0] + tone, output[1] + tone];
            self.position += 1;
        }
        assert!(notes.next().is_none(), "note hors du bloc");
        assert!(controls.next().is_none(), "molette hors du bloc");
    }
}

fn run(processor: &mut AudioProcessor, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    assert_no_alloc(|| {
        for (left, right) in left.chunks_mut(512).zip(right.chunks_mut(512)) {
            processor.process(left, right);
        }
    });
    left
}

fn export(setup: Vec<Command>) -> Vec<f32> {
    let mut output = Vec::new();
    render_offline(RATE, setup, 1.0, |left, _| {
        output.extend_from_slice(left);
        Ok::<(), std::io::Error>(())
    })
    .unwrap();
    output
}

fn send(handle: &mut EngineHandle, commands: Vec<Command>) {
    for command in commands {
        handle.send(command).unwrap();
    }
}

/// Une impulsion à l'échantillon 1000.
fn impulse(track: usize) -> Command {
    let mut samples = vec![0.0; 2_000];
    samples[1_000] = 0.25;
    let clip = Arc::new(AudioClip::stereo(samples.clone(), samples));
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }
}

fn note(start: u64, length: u64) -> Command {
    let notes = vec![Note {
        start,
        length,
        pitch: 60,
        velocity: 1.0,
    }];
    let playlist = Playlist::new(Vec::<Region>::new()).with_notes(notes);
    Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(playlist)),
    }
}

#[test]
fn a_wheel_gesture_is_replayed_and_exported_sample_by_sample() {
    let alive = Arc::new(AtomicUsize::new(0));
    // Une montée puis une descente, à des instants quelconques.
    let points: Vec<_> = (0..100_u64)
        .map(|step| ControlPoint {
            time: 1_001 + 37 * step,
            controller: Controller::PITCH_BEND,
            value: (50 - step.abs_diff(50) as i32) as f32 / 50.0 * 0.5,
        })
        .collect();
    let content = |points: &[ControlPoint]| {
        let notes = vec![Note {
            start: 500,
            length: 20_000,
            pitch: 60,
            velocity: 1.0,
        }];
        let playlist = Playlist::new(Vec::<Region>::new())
            .with_notes(notes)
            .with_controls(points.to_vec());
        Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        }
    };
    let mut expected = vec![0.0; 10_000];
    let mut bend = 0.0;
    for (time, sample) in (0..).zip(&mut expected) {
        let point = points.iter().find(|point| point.time == time);
        bend = point.map_or(bend, |point| point.value);
        *sample = if time < 500 { 0.0 } else { 0.25 * (1.0 + bend) };
    }
    let instrument = || Command::SetInstrumentPlugin {
        track: 0,
        plugin: Fake::boxed(0, 0, &alive),
    };

    let exported = export(vec![content(&points), instrument()]);
    assert_eq!(exported[..10_000], expected);
    let (mut handle, mut processor) = create_engine(RATE);
    send(
        &mut handle,
        vec![content(&points), instrument(), Command::Play],
    );
    assert_eq!(run(&mut processor, 10_000)[500..], expected[500..]);
    // Revenir au milieu du geste retrouve sa valeur.
    send(&mut handle, vec![Command::Pause]);
    run(&mut processor, 2_000);
    send(&mut handle, vec![Command::Seek(3_000), Command::Play]);
    assert_eq!(run(&mut processor, 1_000)[500..], expected[3_500..4_000]);

    // Même molette jouée à la main, sur une note tenue.
    let mut live = handle.take_live_input().unwrap();
    send(
        &mut handle,
        vec![Command::Pause, Command::SetLiveTrack(Some(0))],
    );
    run(&mut processor, 2_000);
    live.play(60, 1.0);
    live.control(Controller::PITCH_BEND, -0.5);
    assert_eq!(run(&mut processor, 512)[..], [0.125; 512]);
    // La position de la molette ne reste pas sur la piste quittée.
    send(&mut handle, vec![Command::SetLiveTrack(None)]);
    run(&mut processor, 512);
    send(
        &mut handle,
        vec![Command::PlayNote {
            track: 0,
            pitch: 60,
            velocity: 1.0,
        }],
    );
    assert_eq!(run(&mut processor, 512)[..], [0.25; 512]);
}

fn effect(strip: Strip, slot: usize, plugin: Option<Box<dyn Plugin>>) -> Command {
    Command::SetPlugin {
        strip,
        slot,
        plugin,
    }
}

#[test]
fn slow_plugins_keep_every_track_aligned() {
    let alive = Arc::default();
    let output = export(vec![
        impulse(0),
        impulse(1),
        impulse(2),
        Command::SetTrackOutput {
            track: 2,
            bus: Some(0),
        },
        effect(Strip::Track(0), 0, Fake::boxed(300, 0, &alive)),
        effect(Strip::Track(0), 2, Fake::boxed(77, 0, &alive)),
        effect(Strip::Track(1), 0, Fake::boxed(5, 0, &alive)),
        effect(Strip::Bus(0), 0, Fake::boxed(MAX_PLUGIN_LATENCY, 0, &alive)),
    ]);
    let peak = output[1_000];
    assert!((peak - 0.75).abs() < 0.01, "{peak}");
    let elsewhere = output.iter().filter(|sample| sample.abs() > 1.0e-4);
    assert_eq!(elsewhere.count(), 1);
    assert_eq!(alive.load(Ordering::Relaxed), 0);
}

#[test]
fn an_instrument_plays_the_notes_to_the_sample() {
    let alive = Arc::default();
    let output = export(vec![
        note(1_000, 5_000),
        Command::SetInstrumentPlugin {
            track: 0,
            plugin: Fake::boxed(0, 0, &alive),
        },
    ]);
    assert_eq!(output[999], 0.0);
    assert!(output[1_000..6_000].iter().all(|sample| *sample > 0.2));
    assert!(output[6_000..].iter().all(|sample| *sample == 0.0));
}

#[test]
fn an_export_waits_for_the_echoes_and_not_more() {
    let alive = Arc::default();
    let plugin = Fake::boxed(0, 3, &alive);
    let output = export(vec![impulse(0), effect(Strip::Track(0), 0, plugin)]);
    // Dernier écho à 1,5 s, soit 73 000 échantillons.
    assert!((output[73_000] - 0.25 / 8.0).abs() < 1.0e-3);
    assert!(output.len() < 75_000, "{}", output.len());
}

#[test]
fn an_instrument_answers_while_stopped_and_a_missing_one_is_silent() {
    let alive = Arc::default();
    let (mut handle, mut processor) = create_engine(RATE);
    let press = || Command::PlayNote {
        track: 0,
        pitch: 60,
        velocity: 1.0,
    };
    let release = || Command::StopNote {
        track: 0,
        pitch: 60,
    };
    // L'instrument du projet n'a pas pu être chargé.
    send(
        &mut handle,
        vec![
            note(0, 48_000),
            Command::SetInstrument {
                track: 0,
                settings: None,
            },
            press(),
            Command::Play,
        ],
    );
    assert!(run(&mut processor, 4_096).iter().all(|s| *s == 0.0));
    send(
        &mut handle,
        vec![
            release(),
            Command::Pause,
            Command::SetInstrumentPlugin {
                track: 0,
                plugin: Fake::boxed(0, 0, &alive),
            },
            press(),
        ],
    );
    assert!(*run(&mut processor, 8_192).last().unwrap() > 0.2);
    send(&mut handle, vec![release()]);
    assert_eq!(*run(&mut processor, 8_192).last().unwrap(), 0.0);
}

#[test]
fn swapping_a_plugin_while_playing_is_clean_and_returns_the_old_one() {
    let alive = Arc::default();
    let (mut handle, mut processor) = create_engine(RATE);
    let clip = Arc::new(AudioClip::stereo(vec![0.5; 200_000], vec![0.5; 200_000]));
    let playlist = Some(Arc::new(Playlist::single(clip, 0)));
    let strip = Strip::Track(0);
    send(
        &mut handle,
        vec![
            Command::SetPlaylist { track: 0, playlist },
            effect(strip, 0, Fake::boxed(500, 0, &alive)),
            Command::Play,
        ],
    );
    let mut output = run(&mut processor, 8_192);
    send(
        &mut handle,
        vec![effect(strip, 0, Fake::boxed(40, 0, &alive))],
    );
    output.extend(run(&mut processor, 8_192));
    send(&mut handle, vec![effect(strip, 0, None)]);
    output.extend(run(&mut processor, 8_192));
    // Les anciens ne sont détruits qu'ici, par l'UI.
    assert_eq!(alive.load(Ordering::Relaxed), 1);
    handle.collect_garbage();
    assert_eq!(alive.load(Ordering::Relaxed), 0);
    let step = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    assert!(step.fold(0.0, f32::max) < 0.02);
    assert!(*output.last().unwrap() > 0.4);
    assert!(handle.transport().playing);
}

#[test]
fn closing_the_audio_frees_plugins_still_in_the_queue() {
    let alive = Arc::default();
    let (mut handle, mut processor) = create_engine(RATE);
    let strip = Strip::Bus(3);
    send(
        &mut handle,
        vec![effect(strip, 3, Fake::boxed(0, 0, &alive))],
    );
    run(&mut processor, 128);
    send(
        &mut handle,
        vec![effect(strip, 0, Fake::boxed(0, 0, &alive))],
    );
    drop(processor);
    drop(handle);
    assert_eq!(alive.load(Ordering::Relaxed), 0);
}

/// Instrument à trois sorties : chaque départ de note y met une impulsion, de 0,1, 0,2
/// puis 0,4, `latency` échantillons plus tard.
struct Multiple {
    due: Vec<i64>,
    extras: [[f32; MAX_BLOCK]; 2],
    latency: usize,
}

impl Multiple {
    fn boxed(latency: usize) -> Option<Box<dyn Plugin>> {
        Some(Box::new(Self {
            due: Vec::with_capacity(16),
            extras: [[0.0; MAX_BLOCK]; 2],
            latency,
        }))
    }
}

impl Plugin for Multiple {
    fn latency(&self) -> usize {
        self.latency
    }

    fn process(&mut self, _state: &PlayState, events: Events, left: &mut [f32], right: &mut [f32]) {
        let starts = events.notes.iter().filter(|note| note.velocity.is_some());
        self.due
            .extend(starts.map(|note| i64::from(note.time) + self.latency as i64));
        self.extras = [[0.0; MAX_BLOCK]; 2];
        let frames = left.len() as i64;
        for due in self.due.iter_mut() {
            if (0..frames).contains(due) {
                let index = *due as usize;
                (left[index], right[index]) = (0.1, 0.1);
                (self.extras[0][index], self.extras[1][index]) = (0.2, 0.4);
            }
            *due -= frames;
        }
        self.due.retain(|due| *due >= 0);
    }

    fn extra_outputs(&self) -> usize {
        2
    }

    fn extra_output(&self, index: usize) -> [&[f32]; 2] {
        [&self.extras[index]; 2]
    }
}

#[test]
fn separate_outputs_reach_their_bus_in_time_and_the_others_stay_in_the_track() {
    let alive = Arc::new(AtomicUsize::new(0));
    // La piste 0 a en plus un effet lent, la piste 1 est la plus lente de toutes.
    let setup = |track_gain: f32, muted: bool, routes: Vec<(usize, usize)>| {
        vec![
            note(1_000, 100),
            Command::SetInstrumentPlugin {
                track: 0,
                plugin: Multiple::boxed(300),
            },
            effect(Strip::Track(0), 0, Fake::boxed(500, 0, &alive)),
            effect(Strip::Track(1), 0, Fake::boxed(2_000, 0, &alive)),
            impulse(2),
            Command::SetSideOutputs {
                track: 0,
                outputs: Some(Box::new(SideOutputs::new(routes))),
            },
            Command::SetTrackGain {
                track: 0,
                gain: track_gain,
            },
            Command::SetTrackMute { track: 0, muted },
            Command::SetBus {
                bus: 3,
                gain: 0.5,
                pan: 0.0,
                muted: false,
            },
        ]
    };
    let heard = |setup: Vec<Command>| {
        let exported = export(setup);
        for (frame, sample) in exported.iter().enumerate() {
            assert!(
                frame == 1_000 || sample.abs() < 1.0e-6,
                "{frame} : {sample}"
            );
        }
        exported[1_000] - 0.25
    };
    let near = |value: f32, expected: f32| assert!((value - expected).abs() < 1.0e-6, "{value}");
    near(heard(setup(1.0, false, vec![])), 0.7);
    near(heard(setup(1.0, false, vec![(0, 3)])), 0.5 + 0.1);
    near(heard(setup(1.0, false, vec![(0, 3), (1, 3)])), 0.1 + 0.3);
    // Le volume de la piste ne touche pas la sortie séparée ; le mute, si.
    near(heard(setup(0.0, false, vec![(0, 3)])), 0.1);
    near(heard(setup(1.0, true, vec![(0, 3)])), 0.0);

    // Même chose en lecture, le chemin changé en route.
    let (mut handle, mut processor) = create_engine(RATE);
    send(&mut handle, setup(0.0, false, vec![]));
    send(&mut handle, vec![Command::Play]);
    run(&mut processor, 512);
    let outputs = Some(Box::new(SideOutputs::new([(1, 3)])));
    send(
        &mut handle,
        vec![Command::SetSideOutputs { track: 0, outputs }],
    );
    let played = run(&mut processor, 12_000);
    let peaks: Vec<f32> = played.into_iter().filter(|s| s.abs() > 1.0e-6).collect();
    assert_eq!(peaks.len(), 1);
    near(peaks[0], 0.25 + 0.2);
    drop(processor);
    drop(handle);
    assert_eq!(alive.load(Ordering::Relaxed), 0);
}

//! Courbes d'automation, vues de l'extérieur.

use std::sync::{Arc, Mutex};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::dsp::{db_to_gain, pan_gains};
use daw_core::effects::{
    BandParam, CompressorSettings, EchoSettings, EffectParam, EffectSettings, EqSettings,
    GateSettings, ReverbSettings, SaturationSettings,
};
use daw_core::{
    AudioClip, AudioProcessor, Automation, AutomationLane, Command, EngineHandle, Events,
    LimiterSettings, Param, PlayState, Playlist, Plugin, Space, Strip, create_engine,
    render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const FRAMES: usize = 96_000;

fn play(processor: &mut AudioProcessor, frames: usize, sizes: &[usize]) -> [Vec<f32>; 2] {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    let mut sizes = sizes.iter().cycle();
    let mut done = 0;
    assert_no_alloc(|| {
        while done < frames {
            let end = frames.min(done + sizes.next().unwrap());
            processor.process(&mut left[done..end], &mut right[done..end]);
            done = end;
        }
    });
    [left, right]
}

fn export(setup: Vec<Command>) -> [Vec<f32>; 2] {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    render_offline(RATE, setup, 1.0, |l, r| {
        left.extend_from_slice(l);
        right.extend_from_slice(r);
        Ok::<(), std::io::Error>(())
    })
    .unwrap();
    [left, right]
}

fn send(handle: &mut EngineHandle, commands: Vec<Command>) {
    for command in commands {
        handle.send(command).unwrap();
    }
}

fn content(track: usize, samples: Vec<f32>) -> Command {
    let playlist = Playlist::single(Arc::new(AudioClip::mono(samples)), 0);
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(playlist)),
    }
}

/// Muet pendant le fondu de départ, que l'export n'a pas.
fn tone() -> Vec<f32> {
    let silence = std::iter::repeat_n(0.0, 1_000);
    let sound =
        (1_000..FRAMES).map(|i| 0.5 * (i as f32 * 0.05).sin() + 0.1 * (i as f32 * 0.31).sin());
    silence.chain(sound).collect()
}

fn curves(strip: Strip, lanes: &[(Param, &[(u64, f64)])]) -> Command {
    let lanes = lanes
        .iter()
        .map(|(param, points)| AutomationLane::new(*param, false, points.to_vec()));
    Command::SetAutomation {
        strip,
        automation: Some(Box::new(Automation::new(lanes))),
    }
}

fn largest_step(samples: &[f32]) -> f32 {
    let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

fn largest_gap(a: &[f32], b: &[f32]) -> f32 {
    let gaps = a.iter().zip(b).map(|(a, b)| (a - b).abs());
    gaps.fold(0.0, f32::max)
}

const TRACK: Strip = Strip::Track(0);

/// Tout ce qui peut suivre une courbe, avec un compresseur qui anticipe : le son
/// arrive en retard au volume.
fn full_mix() -> Vec<Command> {
    let effects = EffectSettings {
        gate: GateSettings {
            enabled: true,
            ..Default::default()
        },
        eq: EqSettings {
            enabled: true,
            ..Default::default()
        },
        compressor: CompressorSettings {
            enabled: true,
            lookahead: true,
            ..Default::default()
        },
        saturation: SaturationSettings {
            enabled: true,
            ..Default::default()
        },
        echo: EchoSettings {
            enabled: true,
            ..Default::default()
        },
        reverb: ReverbSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let driven = EffectSettings {
        compressor: CompressorSettings {
            enabled: true,
            key: Some(0),
            ..Default::default()
        },
        ..Default::default()
    };
    vec![
        content(0, tone()),
        Command::SetSpace {
            strip: TRACK,
            space: Some(Box::new(Space::new(RATE))),
        },
        Command::SetLimiter(LimiterSettings {
            enabled: true,
            ceiling_db: -6.0,
            true_peak: false,
        }),
        Command::SetEffects {
            strip: TRACK,
            effects,
        },
        curves(
            TRACK,
            &[
                (Param::Gain, &[(5_000, 0.0), (30_000, -30.0), (31_000, 3.0)]),
                (Param::Pan, &[(0, -1.0), (90_000, 1.0)]),
                (Param::Send(1), &[(20_000, -60.0), (60_000, 0.0)]),
                (
                    Param::Effect(EffectParam::Band(3, BandParam::Frequency)),
                    &[(0, 200.0), (80_000, 8_000.0)],
                ),
                (
                    Param::Effect(EffectParam::Band(3, BandParam::Gain)),
                    &[(0, 0.0), (40_000, 15.0)],
                ),
                (
                    Param::Effect(EffectParam::ReverbDecay),
                    &[(0, 0.5), (50_000, 4.0)],
                ),
                (
                    Param::Effect(EffectParam::EchoFeedback),
                    &[(0, 0.8), (50_000, 0.2)],
                ),
                (
                    Param::Effect(EffectParam::Threshold),
                    &[(0, 0.0), (50_000, -40.0)],
                ),
                (
                    Param::Effect(EffectParam::GateThreshold),
                    &[(0, -60.0), (90_000, -10.0)],
                ),
                (
                    Param::Effect(EffectParam::Drive),
                    &[(0, 0.0), (50_000, 20.0)],
                ),
            ],
        ),
        curves(
            Strip::Bus(1),
            &[(Param::Gain, &[(0, 0.0), (95_000, -20.0)])],
        ),
        Command::SetEffects {
            strip: Strip::Master,
            effects: driven,
        },
        curves(
            Strip::Master,
            &[(
                Param::Effect(EffectParam::Ratio),
                &[(0, 1.0), (60_000, 10.0)],
            )],
        ),
    ]
}

#[test]
fn playback_and_export_agree_whatever_the_block_size() {
    let [left, right] = export(full_mix());
    assert!(left.len() > FRAMES, "la réverbération est entière");
    for sizes in [&[512][..], &[1, 77, 300, 64, 1_000], &[441]] {
        let (mut handle, mut processor) = create_engine(RATE);
        send(&mut handle, full_mix());
        send(&mut handle, vec![Command::Play]);
        let played = play(&mut processor, FRAMES, sizes);
        // La lecture est en retard de l'anticipation.
        let late = RATE as usize / 200 + 71;
        for (exported, played) in [&left, &right].into_iter().zip(&played) {
            let gap = largest_gap(exported, &played[late..]);
            assert!(gap < 1.0e-6, "{sizes:?} : {gap}");
        }
    }
}

#[test]
fn volume_and_pan_follow_their_curves_without_steps() {
    let setup = vec![
        content(0, vec![0.5; FRAMES]),
        curves(
            TRACK,
            &[
                // Une marche, puis une longue descente.
                (
                    Param::Gain,
                    &[(20_000, 0.0), (20_000, -12.0), (90_000, -30.0)],
                ),
                (Param::Pan, &[(0, 0.0), (90_000, 1.0)]),
            ],
        ),
    ];
    let [left, right] = export(setup);
    assert!(largest_step(&left).max(largest_step(&right)) < 0.001);
    assert_eq!(left[0], 0.5, "l'attaque est intacte");
    for frame in [10_000, 40_000, 70_000] {
        // Le lissage de 10 ms retarde d'autant.
        let heard = (frame - 480) as f32;
        let db = if frame < 20_000 {
            0.0
        } else {
            -12.0 - 18.0 * (heard - 20_000.0) / 70_000.0
        };
        let (pan_left, pan_right) = pan_gains(heard / 90_000.0);
        let gain = 0.5 * db_to_gain(db);
        assert!((left[frame] - gain * pan_left).abs() < 0.001, "{frame}");
        assert!((right[frame] - gain * pan_right).abs() < 0.001, "{frame}");
    }
}

#[test]
fn a_loop_repeats_its_curve_without_clicks() {
    let setup = || {
        vec![
            content(0, vec![0.5; FRAMES]),
            curves(TRACK, &[(Param::Gain, &[(0, -40.0), (40_000, 0.0)])]),
        ]
    };
    let (mut handle, mut processor) = create_engine(RATE);
    send(&mut handle, setup());
    // Une boucle qui ne tombe sur aucune limite de bloc ni de lecture.
    send(
        &mut handle,
        vec![Command::SetLoop(Some(10_001..30_047)), Command::Play],
    );
    let [left, _] = play(&mut processor, 90_000, &[333]);
    assert!(largest_step(&left) < 0.002);
    let length = 30_047 - 10_001;
    let turn = &left[30_047 + 5_000..30_047 + length];
    let next = &left[30_047 + length + 5_000..30_047 + 2 * length];
    assert!(largest_gap(turn, next) < 1.0e-4);
    let [exported, _] = export(setup());
    assert!(largest_gap(turn, &exported[15_001..30_047]) < 1.0e-4);
}

#[test]
fn a_start_elsewhere_begins_at_the_right_value_and_the_fader_comes_back() {
    let (mut handle, mut processor) = create_engine(RATE);
    send(
        &mut handle,
        vec![
            content(0, vec![0.5; FRAMES]),
            curves(
                TRACK,
                &[(Param::Gain, &[(0, 0.0), (10_000, -60.0), (50_000, -60.0)])],
            ),
        ],
    );
    play(&mut processor, 512, &[128]);
    send(&mut handle, vec![Command::Seek(20_000), Command::Play]);
    let [left, _] = play(&mut processor, 4_800, &[128]);
    assert!(left.iter().all(|sample| *sample == 0.0), "déjà coupé");

    // Le curseur bougé sous une courbe attend qu'elle parte.
    send(
        &mut handle,
        vec![Command::SetTrackGain {
            track: 0,
            gain: 0.5,
        }],
    );
    let [left, _] = play(&mut processor, 4_800, &[128]);
    assert!(left.iter().all(|sample| *sample == 0.0));
    send(
        &mut handle,
        vec![Command::SetAutomation {
            strip: TRACK,
            automation: None,
        }],
    );
    let [left, _] = play(&mut processor, 9_600, &[128]);
    assert!(largest_step(&left) < 0.002);
    assert!((left[9_599] - 0.25).abs() < 1.0e-4);
    handle.collect_garbage();
}

/// Retarde le son et note chaque réglage reçu, à l'instant de la timeline.
struct Spy {
    latency: usize,
    history: Vec<[f32; 2]>,
    log: Arc<Mutex<Vec<(u64, u32, f64)>>>,
}

impl Plugin for Spy {
    fn latency(&self) -> usize {
        self.latency
    }

    fn process(&mut self, state: &PlayState, events: Events, left: &mut [f32], right: &mut [f32]) {
        if state.playing {
            let mut log = self.log.try_lock().unwrap();
            for event in events.params {
                assert!(log.len() < log.capacity());
                log.push((state.position, event.id, event.value));
            }
        }
        for (left, right) in left.iter_mut().zip(right) {
            self.history.rotate_left(1);
            let last = self.history.len() - 1;
            self.history[last] = [*left, *right];
            [*left, *right] = self.history[last - self.latency];
        }
    }
}

#[test]
fn plugins_receive_their_curves_on_the_same_samples_in_playback_and_export() {
    let log = || {
        let log = Arc::new(Mutex::new(Vec::with_capacity(10_000)));
        // Sous macOS, un `Mutex` alloue à son premier verrouillage.
        drop(log.lock().unwrap());
        log
    };
    let setup = |log: &Arc<Mutex<Vec<_>>>| {
        let plugin = |latency| {
            let spy = Spy {
                latency,
                history: vec![[0.0; 2]; latency + 1],
                log: Arc::clone(log),
            };
            Some(Box::new(spy) as Box<dyn Plugin>)
        };
        vec![
            content(0, vec![0.5; 20_000]),
            Command::SetPlugin {
                strip: TRACK,
                slot: 0,
                plugin: plugin(100),
            },
            Command::SetPlugin {
                strip: TRACK,
                slot: 1,
                plugin: plugin(0),
            },
            curves(
                TRACK,
                &[
                    (
                        Param::Plugin { slot: 0, id: 7 },
                        &[(1_000, 0.0), (11_000, 100.0)],
                    ),
                    (
                        Param::Plugin { slot: 1, id: 8 },
                        &[(1_000, 0.0), (11_000, 100.0)],
                    ),
                    (Param::Plugin { slot: 2, id: 9 }, &[(0, 1.0)]),
                ],
            ),
        ]
    };
    let exported = log();
    export(setup(&exported));
    let played = log();
    let (mut handle, mut processor) = create_engine(RATE);
    send(&mut handle, setup(&played));
    play(&mut processor, 1_024, &[128]);
    send(&mut handle, vec![Command::Play]);
    play(&mut processor, 20_000, &[37, 512, 200]);

    let exported = exported.lock().unwrap();
    let moving = |log: &[(u64, u32, f64)]| {
        let moves = log.iter().filter(|(time, ..)| *time > 0);
        moves.copied().collect::<Vec<_>>()
    };
    assert_eq!(moving(&exported), moving(&played.lock().unwrap()));
    assert!(exported.len() > 300);
    for (time, id, value) in exported.iter() {
        // Le second plugin entend le son 100 échantillons plus tard.
        let heard = time.saturating_sub(if *id == 8 { 100 } else { 0 }) as f64;
        let expected = ((heard - 1_000.0) / 100.0).clamp(0.0, 100.0);
        assert!((value - expected).abs() < 1.0e-9, "{time} {id} {value}");
    }
}

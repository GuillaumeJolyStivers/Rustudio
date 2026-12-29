//! Effets, bus et compensation de latence, vus de l'extérieur du moteur.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::effects::{EffectSettings, Reduction};
use daw_core::synth::{Note, SynthSettings, Wave};
use daw_core::{
    AudioClip, AudioProcessor, Command, MeterFrame, Playlist, Space, Strip, create_engine,
    render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const LOOKAHEAD: usize = 240;

fn render(processor: &mut AudioProcessor, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    assert_no_alloc(|| processor.process(&mut left, &mut right));
    assert_eq!(left, right);
    left
}

fn playlist(track: usize, samples: Vec<f32>) -> Command {
    let clip = Arc::new(AudioClip::mono(samples));
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }
}

/// Compresseur en mode anticipation qui ne réduit rien : seul son retard compte.
fn lookahead_only() -> EffectSettings {
    let mut effects = EffectSettings::default();
    effects.compressor.enabled = true;
    effects.compressor.lookahead = true;
    effects.compressor.ratio = 1.0;
    effects
}

fn lookahead(strip: Strip) -> Command {
    Command::SetEffects {
        strip,
        effects: lookahead_only(),
    }
}

fn export(setup: Vec<Command>) -> Vec<f32> {
    let mut output = Vec::new();
    render_offline::<std::io::Error>(RATE, setup, 1.0, |left, _| {
        output.extend_from_slice(left);
        Ok(())
    })
    .unwrap();
    output
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// Une impulsion à l'échantillon 1 000.
fn impulse() -> Vec<f32> {
    let mut samples = vec![0.0; 4_000];
    samples[1_000] = 0.25;
    samples
}

#[test]
fn outputs_sends_and_buses_add_up() {
    let level = |setup: Vec<Command>| {
        let mut all = vec![playlist(0, vec![0.1; 9_600])];
        all.extend(setup);
        *export(all).last().unwrap()
    };
    let output = |bus| Command::SetTrackOutput { track: 0, bus };
    let send = |bus, gain| Command::SetTrackSend {
        track: 0,
        bus,
        gain,
    };
    let bus = |gain, muted| Command::SetBus {
        bus: 1,
        gain,
        pan: 0.0,
        muted,
    };
    for (setup, expected) in [
        (vec![], 0.1),
        (vec![output(Some(1))], 0.1),
        (vec![output(Some(1)), bus(0.5, false)], 0.05),
        (vec![output(Some(1)), bus(1.0, true)], 0.0),
        (vec![send(1, 0.5)], 0.15),
        (vec![send(1, 0.5), send(2, 1.0)], 0.25),
        (vec![send(1, 1.0), bus(1.0, true)], 0.1),
        // Un départ suit le volume de la piste.
        (
            vec![
                send(1, 1.0),
                Command::SetTrackGain {
                    track: 0,
                    gain: 0.5,
                },
            ],
            0.1,
        ),
        // Indices inconnus : sans effet.
        (vec![output(Some(99)), send(99, 1.0)], 0.1),
    ] {
        let description = format!("{setup:?}");
        let found = level(setup);
        assert!((found - expected).abs() < 1.0e-6, "{found} : {description}");
    }
}

#[test]
fn every_path_stays_aligned_whatever_the_lookahead() {
    let routes = || {
        vec![
            playlist(0, impulse()),
            playlist(1, impulse()),
            playlist(2, impulse()),
            Command::SetTrackOutput {
                track: 1,
                bus: Some(0),
            },
            Command::SetTrackSend {
                track: 2,
                bus: 1,
                gain: 1.0,
            },
        ]
    };
    let mut expected = vec![0.0; 4_000];
    expected[1_000] = 1.0;
    assert_eq!(export(routes()), expected);
    for strips in [
        vec![Strip::Track(0)],
        vec![Strip::Bus(1)],
        vec![Strip::Track(2), Strip::Bus(0)],
    ] {
        let mut setup = routes();
        setup.extend(strips.iter().copied().map(lookahead));
        let output = export(setup);
        assert_eq!(output.len(), 4_000);
        assert!(output == expected, "décalage avec {strips:?}");
    }
}

/// La piste 0 passe par le bus 0, qui va dans le 1, qui va dans le 2.
fn chain() -> Vec<Command> {
    vec![
        Command::SetTrackOutput {
            track: 0,
            bus: Some(0),
        },
        Command::SetBusOutput {
            bus: 0,
            output: Some(1),
        },
        Command::SetBusOutput {
            bus: 1,
            output: Some(2),
        },
    ]
}

fn bus(bus: usize, gain: f32) -> Command {
    Command::SetBus {
        bus,
        gain,
        pan: 0.0,
        muted: false,
    }
}

#[test]
fn a_bus_goes_through_the_others() {
    let level = |setup: Vec<Command>| {
        let mut all = vec![playlist(0, vec![0.1; 9_600])];
        all.extend(chain());
        all.extend(setup);
        *export(all).last().unwrap()
    };
    let send = |bus, to, gain| Command::SetBusSend { bus, to, gain };
    let output = |bus, output| Command::SetBusOutput { bus, output };
    for (setup, expected) in [
        (vec![], 0.1),
        // Chaque bus de la chaîne compte.
        (vec![bus(0, 0.5), bus(1, 0.5), bus(2, 0.5)], 0.0125),
        // Un départ suit le volume du bus, et s'ajoute à sa sortie.
        (vec![bus(0, 0.5), send(0, 3, 1.0)], 0.1),
        (vec![send(0, 2, 1.0), bus(2, 0.5)], 0.1),
        // Un cercle est refusé, et le bus s'entend quand même.
        (vec![output(2, Some(0))], 0.1),
        (vec![send(2, 0, 1.0), send(1, 1, 1.0)], 0.1),
        (vec![output(99, Some(0)), output(0, Some(99))], 0.1),
        (vec![output(0, Some(99)), bus(1, 0.0)], 0.1),
    ] {
        let description = format!("{setup:?}");
        let found = level(setup);
        assert!((found - expected).abs() < 1.0e-6, "{found} : {description}");
    }
}

#[test]
fn chained_buses_stay_aligned_whatever_the_lookahead() {
    let routes = || {
        let mut setup: Vec<_> = (0..5).map(|track| playlist(track, impulse())).collect();
        setup.extend(chain());
        let output = |track, bus| Command::SetTrackOutput {
            track,
            bus: Some(bus),
        };
        // Des entrées à chaque étage, un départ qui en saute un, et une piste directe.
        setup.extend([output(1, 1), output(2, 2), output(3, 3)]);
        setup.push(Command::SetBusSend {
            bus: 0,
            to: 2,
            gain: 1.0,
        });
        setup
    };
    let mut expected = vec![0.0; 4_000];
    expected[1_000] = 1.5;
    for late in 0_u32..32 {
        let mut setup = routes();
        let strips = [
            Strip::Track(0),
            Strip::Bus(0),
            Strip::Bus(1),
            Strip::Bus(2),
            Strip::Master,
        ];
        let chosen = strips.iter().enumerate();
        let chosen = chosen.filter(|(rank, _)| late & (1 << rank) != 0);
        setup.extend(chosen.map(|(_, strip)| lookahead(*strip)));
        let found = export(setup);
        for (index, (found, expected)) in found.iter().zip(&expected).enumerate() {
            assert!(
                (found - expected).abs() < 1.0e-6,
                "{index} : {found} au lieu de {expected}, retards {late:b}"
            );
        }
    }
}

#[test]
fn rerouting_a_bus_while_playing_does_not_click() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(playlist(0, vec![0.1; 200_000])).unwrap();
    handle
        .send(Command::SetTrackOutput {
            track: 0,
            bus: Some(0),
        })
        .unwrap();
    handle.send(lookahead(Strip::Bus(1))).unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 9_600);
    let changes = [
        Command::SetBusOutput {
            bus: 0,
            output: Some(1),
        },
        Command::SetBusOutput {
            bus: 1,
            output: Some(2),
        },
        Command::SetBusSend {
            bus: 0,
            to: 3,
            gain: 0.5,
        },
        Command::SetBusOutput {
            bus: 0,
            output: None,
        },
    ];
    for (command, expected) in changes.into_iter().zip([0.1, 0.1, 0.15, 0.15]) {
        let description = format!("{command:?}");
        handle.send(command).unwrap();
        let heard = render(&mut processor, 19_200);
        assert!(largest_step(&heard) < 0.002, "{description}");
        let last = heard[19_199];
        assert!((last - expected).abs() < 1.0e-4, "{last} : {description}");
    }
}

#[test]
fn the_reference_is_heard_and_the_measures_stay_those_of_the_mix() {
    let (mut handle, mut processor) = create_engine(RATE);
    for command in [
        playlist(0, vec![0.1; 200_000]),
        Command::SetOutputScope(true),
        Command::SetReference(Some(Arc::new(AudioClip::mono(vec![0.8; 100_000])))),
        Command::SetReferenceGain(0.5),
        Command::ListenReference(true),
        Command::Play,
    ] {
        handle.send(command).unwrap();
    }
    handle.drain_output().for_each(drop);
    assert_eq!(render(&mut processor, 9_600)[9_599], 0.4);
    assert_eq!(handle.reference_position(), 9_600);
    assert_eq!(handle.drain_output().last(), Some([0.4; 2]));
    assert_eq!(handle.drain_meters().master, [0.1; 2]);
    // Changer de morceau passe par le mixage, et l'ancien revient à l'interface.
    let next = Arc::new(AudioClip::mono(vec![0.2; 100_000]));
    handle.send(Command::SetReference(Some(next))).unwrap();
    let heard = render(&mut processor, 9_600);
    assert_eq!(heard[9_599], 0.1);
    assert!(largest_step(&heard) < 0.002);
    handle.send(Command::ListenReference(false)).unwrap();
    assert_eq!(render(&mut processor, 9_600)[9_599], 0.1);
}

#[test]
fn live_playback_reports_the_heard_position_and_delays_the_metronome() {
    let onset = |latency: bool| {
        let (mut handle, mut processor) = create_engine(RATE);
        handle.send(playlist(0, vec![0.0; 96_000])).unwrap();
        if latency {
            handle.send(lookahead(Strip::Track(0))).unwrap();
            handle.send(lookahead(Strip::Bus(0))).unwrap();
        }
        handle.set_metronome(true);
        handle.send(Command::Play).unwrap();
        let output = render(&mut processor, 48_000);
        let position = processor.playing_position().unwrap();
        assert_eq!(position, 48_000 - if latency { 480 } else { 0 });
        // Deuxième temps, à 120 BPM : loin du fondu de départ.
        24_000 - 10 + output[23_990..].iter().position(|s| *s != 0.0).unwrap()
    };
    assert_eq!(onset(true), onset(false) + 2 * LOOKAHEAD);
}

#[test]
fn changing_the_latency_while_playing_does_not_click() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(playlist(0, vec![0.5; 96_000])).unwrap();
    handle.send(Command::Play).unwrap();
    let mut output = render(&mut processor, 9_600);
    for effects in [lookahead_only(), EffectSettings::default()] {
        for strip in [Strip::Track(0), Strip::Bus(3)] {
            handle.send(Command::SetEffects { strip, effects }).unwrap();
            output.extend(render(&mut processor, 9_600));
            assert!((output.last().unwrap() - 0.5).abs() < 1.0e-4);
        }
    }
    let step = largest_step(&output);
    assert!(step < 0.01, "saut de {step}");
    assert!(handle.transport().playing);
}

#[test]
fn rerouting_while_playing_does_not_click() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(playlist(0, vec![0.5; 96_000])).unwrap();
    handle.send(Command::Play).unwrap();
    let mut output = render(&mut processor, 9_600);
    for bus in [Some(2), Some(0), None] {
        handle
            .send(Command::SetTrackOutput { track: 0, bus })
            .unwrap();
        output.extend(render(&mut processor, 9_600));
        assert!((output.last().unwrap() - 0.5).abs() < 1.0e-4);
    }
    assert!(largest_step(&output) < 0.01);
}

#[test]
fn effects_ring_out_after_a_pause_then_fall_silent() {
    let (mut handle, mut processor) = create_engine(RATE);
    let sine: Vec<f32> = (0..96_000)
        .map(|i| (std::f32::consts::TAU * 100.0 * i as f32 / RATE as f32).sin() * 0.2)
        .collect();
    handle.send(playlist(0, sine)).unwrap();
    let mut effects = EffectSettings::default();
    effects.eq.enabled = true;
    effects.eq.bands[3].hz = 100.0;
    effects.eq.bands[3].db = 12.0;
    effects.eq.bands[3].q = 10.0;
    handle
        .send(Command::SetEffects {
            strip: Strip::Track(0),
            effects,
        })
        .unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 24_000);
    handle.send(Command::Pause).unwrap();
    let after = render(&mut processor, 96_000);
    let peak = |s: &[f32]| s.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    assert!(peak(&after[480..960]) > 0.05, "la résonance s'entend");
    assert_eq!(peak(&after[60_000..]), 0.0);
    assert!(largest_step(&after) < 0.02);
}

#[test]
fn meters_show_buses_and_gain_reduction() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(playlist(0, vec![0.5; 96_000])).unwrap();
    handle
        .send(Command::SetTrackOutput {
            track: 0,
            bus: Some(1),
        })
        .unwrap();
    let mut effects = EffectSettings::default();
    effects.compressor.enabled = true;
    handle
        .send(Command::SetEffects {
            strip: Strip::Bus(1),
            effects,
        })
        .unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 24_000);
    let frame: MeterFrame = handle.drain_meters();
    assert!((frame.tracks[0][0] - 0.5).abs() < 1.0e-3);
    assert!(frame.buses[1][0] > 0.1 && frame.buses[0] == [0.0; 2]);
    // -6 dB, seuil -18, rapport 3 : 8 dB de réduction.
    assert!((frame.bus_reductions[1].compressor - 8.0).abs() < 0.1);
    assert_eq!(
        frame.track_reductions,
        [Reduction::default(); daw_core::MAX_TRACKS]
    );
}

/// Le pire cas doit tenir largement dans le temps réel.
#[test]
fn a_full_mixer_runs_much_faster_than_real_time() {
    let mut effects = lookahead_only();
    effects.eq.enabled = true;
    effects.eq.bands[3].db = 3.0;
    effects.compressor.ratio = 4.0;
    effects.echo.enabled = true;
    effects.reverb.enabled = true;
    // Une fin courte : elle ne coûte rien à calculer de plus, mais dure.
    effects.echo.feedback = 0.0;
    effects.reverb.decay_s = 0.3;
    let space = |strip| Command::SetSpace {
        strip,
        space: Some(Box::new(Space::new(RATE))),
    };
    let mut setup = Vec::new();
    for track in 0..16 {
        let clip = Arc::new(AudioClip::mono(vec![0.1; RATE as usize * 4]));
        let chord = (0..16).map(|voice| Note {
            start: 0,
            length: u64::from(RATE) * 4,
            pitch: 40 + voice,
            velocity: 0.1,
        });
        setup.push(Command::SetPlaylist {
            track,
            playlist: Some(Arc::new(
                Playlist::single(clip, 0).with_notes(chord.collect()),
            )),
        });
        setup.push(space(Strip::Track(track)));
        setup.push(Command::SetEffects {
            strip: Strip::Track(track),
            effects,
        });
        for bus in 0..4 {
            setup.push(Command::SetTrackSend {
                track,
                bus,
                gain: 0.2,
            });
        }
    }
    for bus in 0..4 {
        setup.push(space(Strip::Bus(bus)));
        setup.push(Command::SetEffects {
            strip: Strip::Bus(bus),
            effects,
        });
    }
    let load = measure(setup);
    assert!(load < 0.5, "{load}");
}

/// Part du temps réel prise par le rendu.
fn measure(setup: Vec<Command>) -> f64 {
    let start = std::time::Instant::now();
    let frames = export(setup).len();
    let elapsed = start.elapsed().as_secs_f64();
    let load = elapsed / (frames as f64 / f64::from(RATE));
    println!("charge : {:.1} %", load * 100.0);
    load
}

/// 64 pistes ordinaires : moitié audio, moitié synthétiseurs, égalisées et
/// compressées, réparties sur huit bus et envoyées vers une réverbération.
#[test]
fn sixty_four_tracks_leave_room() {
    let mut effects = EffectSettings::default();
    effects.eq.enabled = true;
    effects.eq.bands[3].db = 3.0;
    effects.compressor.enabled = true;
    let mut setup = Vec::new();
    for track in 0..64 {
        let length = RATE as usize * 4;
        let playlist = if track % 2 == 0 {
            let clip = AudioClip::stereo(vec![0.05; length], vec![0.05; length]);
            Playlist::single(Arc::new(clip), 0)
        } else {
            let chord = (0..4).map(|voice| Note {
                start: 0,
                length: length as u64,
                pitch: 40 + voice * 4,
                velocity: 0.1,
            });
            Playlist::new(Vec::new()).with_notes(chord.collect())
        };
        setup.push(Command::SetPlaylist {
            track,
            playlist: Some(Arc::new(playlist)),
        });
        setup.push(Command::SetEffects {
            strip: Strip::Track(track),
            effects,
        });
        setup.push(Command::SetTrackOutput {
            track,
            bus: Some(track % 8),
        });
        setup.push(Command::SetTrackSend {
            track,
            bus: 8,
            gain: 0.2,
        });
    }
    setup.push(Command::SetSpace {
        strip: Strip::Bus(8),
        space: Some(Box::new(Space::new(RATE))),
    });
    effects.reverb.enabled = true;
    effects.reverb.decay_s = 0.3;
    setup.push(Command::SetEffects {
        strip: Strip::Bus(8),
        effects,
    });
    let load = measure(setup);
    assert!(load < 0.5, "{load}");
}

#[test]
fn an_empty_project_exports_nothing() {
    let setup = vec![lookahead(Strip::Track(0))];
    let result = render_offline::<std::io::Error>(RATE, setup, 1.0, |_, _| panic!("vide"));
    assert!(result.is_ok());
}

fn notes(track: usize, notes: &[(u64, u64)]) -> Command {
    let notes = notes.iter().map(|(start, length)| Note {
        start: *start,
        length: *length,
        pitch: 69,
        velocity: 1.0,
    });
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(
            Playlist::new(Vec::new()).with_notes(notes.collect()),
        )),
    }
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
}

fn soft_sine() -> Command {
    Command::SetInstrument {
        track: 0,
        settings: Some(SynthSettings {
            wave: Wave::Sine,
            sustain: 1.0,
            release_ms: 100.0,
            ..Default::default()
        }),
    }
}

#[test]
fn notes_are_exported_with_their_release() {
    let output = export(vec![notes(0, &[(2_000, 9_600)]), soft_sine()]);
    assert_eq!(output.len(), 11_600 + 4_802);
    assert_eq!(peak(&output[..2_000]), 0.0);
    assert!(peak(&output[2_000..2_100]) > 0.0);
    assert!(
        peak(&output[12_000..12_500]) > 0.05,
        "la fin n'est pas coupée"
    );
    assert!(output.last().unwrap().abs() < 1.0e-4);
    // Le retard des effets ne décale pas les notes non plus.
    let delayed = export(vec![
        notes(0, &[(2_000, 9_600)]),
        soft_sine(),
        lookahead(Strip::Track(0)),
    ]);
    assert!(output == delayed);
}

#[test]
fn notes_loop_pause_and_seek_without_clicks() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(soft_sine()).unwrap();
    handle
        .send(notes(0, &[(0, 12_000), (12_000, 24_000)]))
        .unwrap();
    // La deuxième note dépasse la fin de la boucle.
    handle.send(Command::SetLoop(Some(0..24_000))).unwrap();
    handle.send(Command::Play).unwrap();
    let mut output = render(&mut processor, 60_000);
    for command in [
        Command::Pause,
        Command::Play,
        Command::Seek(18_000),
        Command::SetLoop(None),
    ] {
        handle.send(command).unwrap();
        output.extend(render(&mut processor, 2_400));
    }
    // Pente d'un la à 440 Hz : 0,0144 ; deux notes se croisent.
    let step = largest_step(&output);
    assert!(step < 0.035, "saut de {step}");
    assert!(peak(&output[50_000..60_000]) > 0.2, "la boucle rejoue");
    output = render(&mut processor, 48_000);
    assert!(!handle.transport().playing);
    assert_eq!(peak(&output[40_000..]), 0.0);
}

#[test]
fn a_note_can_be_auditioned_while_stopped() {
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(soft_sine()).unwrap();
    assert_eq!(peak(&render(&mut processor, 2_400)), 0.0);
    let (track, pitch) = (0, 69);
    handle
        .send(Command::PlayNote {
            track,
            pitch,
            velocity: 1.0,
        })
        .unwrap();
    assert!(peak(&render(&mut processor, 9_600)) > 0.2);
    assert!(!handle.transport().playing);
    handle.send(Command::StopNote { track, pitch }).unwrap();
    let after = render(&mut processor, 9_600);
    assert!(largest_step(&after) < 0.02);
    assert_eq!(peak(&after[4_900..]), 0.0);
}

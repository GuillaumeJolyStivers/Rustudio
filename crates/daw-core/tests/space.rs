//! Écho, réverbération et limiteur, vus de l'extérieur.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::dsp::db_to_gain;
use daw_core::effects::{EchoSettings, EchoTime, EffectSettings};
use daw_core::{
    AudioClip, AudioProcessor, Command, LimiterSettings, Playlist, Space, Strip, TempoMap,
    create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;

fn content(samples: Vec<f32>) -> Command {
    let playlist = Playlist::single(Arc::new(AudioClip::mono(samples)), 0);
    Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(playlist)),
    }
}

fn space(strip: Strip) -> Command {
    Command::SetSpace {
        strip,
        space: Some(Box::new(Space::new(RATE))),
    }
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

fn render(processor: &mut AudioProcessor, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    assert_no_alloc(|| {
        for (left, right) in left.chunks_mut(441).zip(right.chunks_mut(441)) {
            processor.process(left, right);
        }
    });
    left
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
}

fn slow_echo() -> EffectSettings {
    EffectSettings {
        echo: EchoSettings {
            enabled: true,
            time: EchoTime::Half,
            feedback: 0.5,
            tone_hz: 20_000.0,
            mix: 0.5,
            ping_pong: false,
        },
        ..Default::default()
    }
}

fn click() -> Vec<f32> {
    let mut samples = vec![0.0; 2_000];
    samples[1_000] = 1.0;
    samples
}

#[test]
fn an_export_holds_every_echo_down_to_silence() {
    // 30 BPM : une blanche dure quatre secondes, de silence entre deux répétitions.
    let step = 4 * RATE as usize;
    let output = export(vec![
        Command::SetTempo(Arc::new(TempoMap::constant(30.0))),
        content(click()),
        space(Strip::Track(0)),
        Command::SetEffects {
            strip: Strip::Track(0),
            effects: slow_echo(),
        },
    ]);
    assert_eq!(output[1_000], 0.5);
    // Jusqu'à -80 dB, soit treize répétitions.
    for echo in 1..=12 {
        let expected = 0.5_f32.powi(echo);
        assert!((output[1_000 + echo as usize * step] - expected).abs() < 1.0e-6);
    }
    assert!(output.len() < 1_000 + 15 * step);
}

#[test]
fn echoes_go_on_after_a_pause_then_the_strip_falls_asleep() {
    let (mut handle, mut processor) = create_engine(RATE);
    let bus = Strip::Bus(2);
    for command in [
        content(vec![0.5; 24_000]),
        space(bus),
        Command::SetEffects {
            strip: bus,
            effects: slow_echo(),
        },
        Command::SetTrackOutput {
            track: 0,
            bus: Some(2),
        },
        Command::Play,
    ] {
        handle.send(command).unwrap();
    }
    // Deux temps à 120 BPM : une seconde.
    render(&mut processor, 24_000);
    handle.send(Command::Pause).unwrap();
    let gap = render(&mut processor, 23_000);
    assert_eq!(peak(&gap[2_000..]), 0.0);
    assert!((peak(&render(&mut processor, 24_000)) - 0.25).abs() < 0.01);
    render(&mut processor, 48_000 * 25);
    assert_eq!(peak(&render(&mut processor, 48_000 * 2)), 0.0);
    // Coupé en plein son, l'effet s'éteint sans clic.
    for command in [Command::Seek(0), Command::Play] {
        handle.send(command).unwrap();
    }
    render(&mut processor, 12_000);
    handle
        .send(Command::SetEffects {
            strip: bus,
            effects: EffectSettings::default(),
        })
        .unwrap();
    let output = render(&mut processor, 9_600);
    let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    assert!(steps.fold(0.0, f32::max) < 0.01);
    assert!((output[9_599] - 0.5).abs() < 1.0e-4);
    handle
        .send(Command::SetSpace {
            strip: bus,
            space: None,
        })
        .unwrap();
    render(&mut processor, 512);
    handle.collect_garbage();
}

#[test]
fn a_loud_mix_never_goes_over_the_ceiling_and_stays_in_place() {
    let loud: Vec<f32> = (0..48_000).map(|i| 3.0 * (i as f32 * 0.05).sin()).collect();
    let limiter = |enabled| {
        Command::SetLimiter(LimiterSettings {
            enabled,
            ceiling_db: -1.0,
            true_peak: false,
        })
    };
    assert!(peak(&export(vec![content(loud.clone())])) > 2.9);
    let limited = export(vec![content(loud.clone()), limiter(true)]);
    assert_eq!(limited.len(), 48_000);
    assert!(peak(&limited) <= db_to_gain(-1.0));
    assert!(peak(&limited[24_000..]) > 0.8);

    // Un son faible sort intact, au même instant.
    let quiet: Vec<f32> = loud.iter().map(|sample| sample / 6.0).collect();
    assert_eq!(export(vec![content(quiet.clone()), limiter(true)]), quiet);

    // En lecture aussi, métronome compris ; l'activer ne claque pas.
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(content(quiet)).unwrap();
    handle.set_metronome(true);
    handle.send(Command::Play).unwrap();
    let mut output = render(&mut processor, 9_600);
    handle.send(limiter(true)).unwrap();
    output.extend(render(&mut processor, 9_600));
    handle.set_master_gain(6.0);
    assert!(peak(&render(&mut processor, 20_000)) <= db_to_gain(-1.0));
    assert!(handle.drain_meters().limiter > 3.0);
    let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    assert!(steps.fold(0.0, f32::max) < 0.2);
}

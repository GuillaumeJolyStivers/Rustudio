//! Ordre libre des effets et des plugins d'une tranche, vu de l'extérieur.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::effects::{EffectKind, EffectSettings, Step};
use daw_core::{
    AudioClip, AudioProcessor, Command, EngineHandle, Events, PlayState, Playlist, Plugin, Space,
    Strip, create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const TRACK: Strip = Strip::Track(0);

/// Multiplie, avec un retard.
struct Gain {
    gain: f32,
    past: Vec<[f32; 2]>,
    at: usize,
}

impl Plugin for Gain {
    fn latency(&self) -> usize {
        self.past.len()
    }

    fn process(&mut self, _: &PlayState, _: Events, left: &mut [f32], right: &mut [f32]) {
        for (left, right) in left.iter_mut().zip(right) {
            *left *= self.gain;
            *right *= self.gain;
            if !self.past.is_empty() {
                let slot = &mut self.past[self.at];
                [*left, *right] = std::mem::replace(slot, [*left, *right]);
                self.at = (self.at + 1) % self.past.len();
            }
        }
    }
}

fn gain(slot: usize, gain: f32, latency: usize) -> Command {
    Command::SetPlugin {
        strip: TRACK,
        slot,
        plugin: Some(Box::new(Gain {
            gain,
            past: vec![[0.0; 2]; latency],
            at: 0,
        })),
    }
}

fn content(track: usize, samples: Vec<f32>) -> Command {
    let playlist = Playlist::single(Arc::new(AudioClip::mono(samples)), 0);
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(playlist)),
    }
}

fn sine(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()
}

fn effects(effects: EffectSettings) -> Command {
    Command::SetEffects {
        strip: TRACK,
        effects,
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

fn start(setup: Vec<Command>) -> (EngineHandle, AudioProcessor) {
    let (mut handle, processor) = create_engine(RATE);
    for command in setup {
        handle.send(command).unwrap();
    }
    handle.send(Command::Play).unwrap();
    (handle, processor)
}

fn play(processor: &mut AudioProcessor, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    assert_no_alloc(|| {
        for (left, right) in left.chunks_mut(200).zip(right.chunks_mut(200)) {
            processor.process(left, right);
        }
    });
    left
}

fn largest_step(samples: &[f32]) -> f32 {
    let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
}

fn saturated() -> EffectSettings {
    let mut settings = EffectSettings::default();
    settings.saturation.enabled = true;
    settings.saturation.drive_db = 30.0;
    settings
}

#[test]
fn an_effect_can_go_before_a_plugin() {
    let after = saturated();
    let mut before = after;
    let saturation = Step::Effect(EffectKind::Saturation);
    before.order.move_before(saturation, Some(Step::Plugin(0)));
    let render = |settings| {
        export(vec![
            content(0, sine(20_000)),
            gain(0, 0.1, 0),
            effects(settings),
        ])
    };
    // Saturer un son faible le relève ; affaiblir un son saturé le laisse faible.
    assert!(peak(&render(after)) > 0.8);
    assert!((peak(&render(before)) - 0.1).abs() < 0.01);
}

#[test]
fn tracks_stay_aligned_whatever_the_order() {
    let impulse = || {
        let mut samples = vec![0.0; 10_000];
        samples[2_000] = 0.5;
        samples
    };
    let mut settings = EffectSettings::default();
    settings.compressor.enabled = true;
    settings.compressor.threshold_db = 0.0;
    settings.compressor.lookahead = true;
    for next in [None, Some(Step::Plugin(0)), Some(Step::Plugin(1))] {
        settings
            .order
            .move_before(Step::Effect(EffectKind::Compressor), next);
        let output = export(vec![
            content(0, impulse()),
            content(1, impulse()),
            gain(0, 1.0, 100),
            gain(1, 1.0, 50),
            effects(settings),
        ]);
        let heard: Vec<_> = (0..output.len())
            .filter(|i| output[*i].abs() > 0.01)
            .collect();
        assert_eq!(heard, [2_000], "{next:?}");
        assert!((output[2_000] - 1.0).abs() < 0.01);
    }
}

#[test]
fn moving_an_effect_while_playing_does_not_click() {
    let mut settings = saturated();
    settings.eq.enabled = true;
    settings.eq.bands[3].db = 9.0;
    settings.reverb.enabled = true;
    settings.compressor.enabled = true;
    settings.compressor.lookahead = true;
    let (mut handle, mut processor) = start(vec![
        content(0, sine(200_000)),
        Command::SetSpace {
            strip: TRACK,
            space: Some(Box::new(Space::new(RATE))),
        },
        gain(0, 0.3, 300),
        effects(settings),
    ]);
    play(&mut processor, 20_000);
    let usual = play(&mut processor, 10_000);
    let mut output = Vec::new();
    for (kind, next) in [
        (EffectKind::Saturation, Some(Step::Plugin(0))),
        (EffectKind::Reverb, Some(Step::Plugin(0))),
        (EffectKind::Equalizer, None),
        // Deux changements de suite, sans attendre.
        (EffectKind::Compressor, None),
    ] {
        settings.order.move_before(Step::Effect(kind), next);
        handle.send(effects(settings)).unwrap();
        output.extend(play(&mut processor, 10_000));
    }
    settings
        .order
        .move_before(Step::Plugin(0), Some(Step::Effect(EffectKind::Gate)));
    handle.send(effects(settings)).unwrap();
    output.extend(play(&mut processor, 300));
    settings.order = Default::default();
    handle.send(effects(settings)).unwrap();
    output.extend(play(&mut processor, 30_000));
    let limit = largest_step(&usual).max(0.05) * 1.6;
    assert!(
        largest_step(&output) < limit,
        "{} > {limit}",
        largest_step(&output)
    );
    // Le son est revenu, au même niveau.
    let back = peak(&output[output.len() - 5_000..]);
    assert!((back / peak(&usual[5_000..]) - 1.0).abs() < 0.05, "{back}");
}

#[test]
fn turning_a_knob_keeps_the_delayed_sound() {
    let mut settings = EffectSettings::default();
    settings.compressor.enabled = true;
    settings.compressor.lookahead = true;
    settings.compressor.threshold_db = 0.0;
    let (mut handle, mut processor) = start(vec![content(0, sine(100_000)), effects(settings)]);
    play(&mut processor, 10_000);
    let mut output = Vec::new();
    for turn in 0..20 {
        settings.compressor.ratio = 2.0 + turn as f32 * 0.1;
        handle.send(effects(settings)).unwrap();
        output.extend(play(&mut processor, 1_000));
    }
    assert!(largest_step(&output) < 0.026, "{}", largest_step(&output));
}

#[test]
fn the_scope_hears_the_chosen_strip_after_its_equalizer() {
    let mut settings = EffectSettings::default();
    settings.eq.enabled = true;
    settings.eq.bands[3].hz = 382.0;
    settings.eq.bands[3].db = 6.0;
    let (mut handle, mut processor) = start(vec![content(0, sine(100_000)), effects(settings)]);
    play(&mut processor, 5_000);
    assert_eq!(handle.drain_scope().count(), 0);
    handle.send(Command::SetScope(Some(TRACK))).unwrap();
    play(&mut processor, 10_000);
    let heard: Vec<f32> = handle.drain_scope().collect();
    assert!(heard.len() > 9_000);
    assert!((peak(&heard[5_000..]) - 1.0).abs() < 0.02);
    // Personne ne lit : la file se remplit sans gêner le son.
    play(&mut processor, 40_000);
    assert!(handle.drain_scope().count() <= 16_384);
    handle.send(Command::SetScope(None)).unwrap();
    play(&mut processor, 1_000);
    assert_eq!(handle.drain_scope().count(), 0);
}

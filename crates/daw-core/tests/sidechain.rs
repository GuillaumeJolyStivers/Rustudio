//! Compresseurs pilotés par une autre piste, et effets du mixage général.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::effects::EffectSettings;
use daw_core::{
    AudioClip, AudioProcessor, Command, EngineHandle, Events, LoudnessHistory, PlayState, Playlist,
    Plugin, Strip, create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const KICK: usize = 5;
const BASS: usize = 0;

fn play(processor: &mut AudioProcessor, frames: usize, sizes: &[usize]) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    let mut sizes = sizes.iter().copied().cycle();
    let mut rest = (&mut left[..], &mut right[..]);
    while !rest.0.is_empty() {
        let count = sizes.next().unwrap().min(rest.0.len());
        let (left, next_left) = rest.0.split_at_mut(count);
        let (right, next_right) = rest.1.split_at_mut(count);
        assert_no_alloc(|| processor.process(left, right));
        rest = (next_left, next_right);
    }
    assert_eq!(left, right);
    left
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

fn send(handle: &mut EngineHandle, commands: Vec<Command>) {
    for command in commands {
        handle.send(command).unwrap();
    }
}

fn content(track: usize, samples: Vec<f32>) -> Command {
    let clip = Arc::new(AudioClip::mono(samples));
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }
}

fn effects(strip: Strip, change: impl FnOnce(&mut EffectSettings)) -> Command {
    let mut effects = EffectSettings::default();
    change(&mut effects);
    Command::SetEffects { strip, effects }
}

fn driven_by(strip: Strip, key: usize) -> Command {
    effects(strip, |effects| {
        let compressor = &mut effects.compressor;
        compressor.enabled = true;
        compressor.threshold_db = -30.0;
        compressor.ratio = 20.0;
        compressor.attack_ms = 1.0;
        compressor.release_ms = 50.0;
        compressor.key = Some(key);
    })
}

/// Deux coups d'un dixième de seconde, à 0,5 s et 1 s.
fn kick() -> Command {
    let mut samples = vec![0.0; 72_000];
    for start in [24_000, 48_000] {
        samples[start..start + 4_800].fill(0.9);
    }
    content(KICK, samples)
}

fn mute(track: usize) -> Command {
    Command::SetTrackMute { track, muted: true }
}

/// La basse seule s'entend.
fn ducked() -> Vec<Command> {
    vec![
        content(BASS, vec![0.25; 72_000]),
        kick(),
        mute(KICK),
        driven_by(Strip::Track(BASS), KICK),
    ]
}

/// La basse recule de 27 dB pendant un coup, puis revient.
fn assert_ducks(output: &[f32]) {
    let at = |frame: usize| output[frame];
    assert_eq!(at(23_999), 0.25, "intacte juste avant le coup");
    assert!(at(24_020) < 0.25, "réduite dès les premiers échantillons");
    for hit in [24_000, 48_000] {
        assert!(at(hit + 4_700) < 0.02, "{}", at(hit + 4_700));
        assert!(at(hit + 22_000) > 0.249, "{}", at(hit + 22_000));
    }
}

#[test]
fn a_bass_steps_back_under_a_kick_in_playback_and_export() {
    let exported = export(ducked());
    assert_ducks(&exported);
    for sizes in [&[512][..], &[64, 441, 1, 128]] {
        let (mut handle, mut processor) = create_engine(RATE);
        send(&mut handle, ducked());
        send(&mut handle, vec![Command::Play]);
        let played = play(&mut processor, 72_000, sizes);
        // Le fondu du départ mis à part.
        for (played, exported) in played.iter().zip(&exported).skip(480) {
            assert!((played - exported).abs() < 1.0e-6);
        }
        let reductions = handle.drain_meters().track_reductions;
        assert!(reductions[BASS].compressor > 20.0);
        assert_eq!(reductions[KICK].compressor, 0.0);
    }
}

fn ahead(strip: Strip) -> Command {
    effects(strip, |effects| {
        effects.compressor.enabled = true;
        effects.compressor.lookahead = true;
        effects.compressor.ratio = 1.0;
    })
}

#[test]
fn the_driver_stays_aligned_whatever_the_delays() {
    let delays: [fn() -> Vec<Command>; 6] = [
        Vec::new,
        || vec![ahead(Strip::Track(9))],
        || vec![ahead(Strip::Bus(3))],
        || vec![ahead(Strip::Track(9)), ahead(Strip::Bus(3))],
        || vec![late(Strip::Track(8), 700), late(Strip::Bus(3), 5_000)],
        || vec![late(Strip::Bus(2), 300)],
    ];
    let to_bus = || Command::SetTrackOutput {
        track: BASS,
        bus: Some(2),
    };
    let driven: [&dyn Fn() -> Vec<Command>; 3] = [
        &|| vec![driven_by(Strip::Track(BASS), KICK)],
        &|| vec![to_bus(), driven_by(Strip::Bus(2), KICK)],
        &|| vec![driven_by(Strip::Master, KICK)],
    ];
    for delays in delays {
        for driven in driven {
            let mut setup = vec![content(BASS, vec![0.25; 72_000]), kick(), mute(KICK)];
            setup.extend(delays());
            setup.extend(driven());
            println!("{:?}", &setup[3..]);
            assert_ducks(&export(setup));
        }
    }
}

/// Plugin qui ne fait que retarder.
struct Late(Vec<[f32; 2]>, usize);

fn late(strip: Strip, latency: usize) -> Command {
    Command::SetPlugin {
        strip,
        slot: 0,
        plugin: Some(Box::new(Late(vec![[0.0; 2]; latency], 0))),
    }
}

impl Plugin for Late {
    fn latency(&self) -> usize {
        self.0.len()
    }

    fn process(&mut self, _: &PlayState, _: Events, left: &mut [f32], right: &mut [f32]) {
        for (left, right) in left.iter_mut().zip(right) {
            [*left, *right] = std::mem::replace(&mut self.0[self.1], [*left, *right]);
            self.1 = (self.1 + 1) % self.0.len();
        }
    }
}

#[test]
fn a_circle_of_tracks_still_plays() {
    let output = export(vec![
        content(0, vec![0.25; 9_600]),
        content(1, vec![0.25; 9_600]),
        driven_by(Strip::Track(0), 1),
        driven_by(Strip::Track(1), 0),
    ]);
    assert!(output.iter().all(|sample| sample.is_finite()));
    // La seconde suit son propre son, la première la suit.
    assert!((0.1..0.4).contains(&output[9_000]), "{}", output[9_000]);
}

#[test]
fn a_silent_bass_comes_back_already_reduced() {
    // La basse n'entre qu'au milieu d'un long coup, bien après s'être éteinte.
    let mut bass = vec![0.0; 144_000];
    bass[96_100..].fill(0.25);
    let setup = || {
        vec![
            content(BASS, bass.clone()),
            content(KICK, vec![0.9; 144_000]),
            mute(KICK),
            driven_by(Strip::Track(BASS), KICK),
        ]
    };
    let output = export(setup());
    assert!(output[96_100] < 0.02, "{}", output[96_100]);
}

#[test]
fn changing_the_driver_while_playing_does_not_click() {
    let (mut handle, mut processor) = create_engine(RATE);
    send(
        &mut handle,
        vec![
            content(BASS, vec![0.25; 96_000]),
            content(KICK, vec![0.9; 96_000]),
            mute(KICK),
            Command::Play,
        ],
    );
    let mut output = play(&mut processor, 12_000, &[256]);
    send(&mut handle, vec![driven_by(Strip::Track(BASS), KICK)]);
    output.extend(play(&mut processor, 12_000, &[256]));
    assert!(*output.last().unwrap() < 0.02);
    send(&mut handle, vec![driven_by(Strip::Track(BASS), 40)]);
    output.extend(play(&mut processor, 24_000, &[256]));
    assert!(*output.last().unwrap() > 0.249);
    let step = output
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max);
    // Une attaque d'une milliseconde, sans saut.
    assert!(step < 0.02, "{step}");
}

#[test]
fn the_master_strip_processes_everything_at_the_right_time() {
    let impulse = || {
        let mut samples = vec![0.0; 4_000];
        samples[1_000] = 0.5;
        samples
    };
    let setup = || {
        vec![
            content(0, impulse()),
            content(1, impulse()),
            Command::SetTrackOutput {
                track: 1,
                bus: Some(0),
            },
        ]
    };
    let mut delayed = setup();
    delayed.push(late(Strip::Master, 3_000));
    delayed.push(late(Strip::Bus(4), 900));
    assert_eq!(export(delayed), export(setup()));

    // Une saturation réagit à la somme des pistes, pas à chacune.
    let drive = |strip| {
        effects(strip, |effects| {
            effects.saturation.enabled = true;
            effects.saturation.drive_db = 24.0;
        })
    };
    let level = |change: Vec<Command>| {
        let mut all = vec![content(0, vec![0.05; 9_600]), content(1, vec![0.05; 9_600])];
        all.extend(change);
        export(all)[9_000]
    };
    let apart = level(vec![drive(Strip::Track(0)), drive(Strip::Track(1))]);
    let together = level(vec![drive(Strip::Master)]);
    assert!(
        (apart - 2.0 * (0.05_f32 * 15.849).tanh()).abs() < 0.01,
        "{apart}"
    );
    assert!(
        (together - (0.1_f32 * 15.849).tanh()).abs() < 0.01,
        "{together}"
    );
}

#[test]
fn loudness_reads_the_same_as_the_exported_file() {
    let tone: Vec<f32> = (0..96_000)
        .map(|i| (i as f32 * 997.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.1)
        .collect();
    let (mut handle, mut processor) = create_engine(RATE);
    send(&mut handle, vec![content(0, tone), Command::Play]);
    let mut history = LoudnessHistory::default();
    for _ in 0..9 {
        play(&mut processor, 9_600, &[480]);
        for energy in handle.drain_loudness() {
            history.push(energy);
        }
    }
    let found = history.momentary().unwrap();
    // Un sinus stéréo à -20 dB vaut -20 LUFS.
    assert!((found + 20.0).abs() < 0.1, "{found}");
    // Sans personne pour les lire, les mesures se perdent et rien ne bloque.
    play(&mut processor, 48_000, &[480]);
}

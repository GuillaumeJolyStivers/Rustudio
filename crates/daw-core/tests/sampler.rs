//! Échantillonneur dans le moteur, sans aucune allocation dans `process`.

use std::sync::{Arc, Weak};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::synth::{Note, SynthSettings};
use daw_core::{
    ArpRate, ArpSettings, AudioClip, AudioProcessor, Bank, Command, EngineHandle, Envelope,
    Playlist, SampleLoop, Zone, create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;

fn render(processor: &mut AudioProcessor, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    assert_no_alloc(|| processor.process(&mut left, &mut right));
    left
}

fn bank(clip: &Arc<AudioClip>, gain: f32) -> Arc<Bank> {
    let zone = Zone {
        clip: Arc::clone(clip),
        low: 36,
        high: 36,
        root: 36,
        gain,
        pan: 0.0,
        one_shot: true,
        choke: 0,
        velocities: [0.0, 1.0],
        dynamics: 1.0,
        looped: None,
        envelope: None,
    };
    Arc::new(Bank::new(vec![zone], 0.05))
}

fn notes() -> Command {
    let note = |start| Note {
        start,
        length: 100,
        pitch: 36,
        velocity: 1.0,
    };
    let playlist = Playlist::new(Vec::new()).with_notes(vec![note(1_000), note(30_000)]);
    Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(playlist)),
    }
}

fn set_bank(bank: Option<Arc<Bank>>) -> Command {
    Command::SetBank { track: 0, bank }
}

#[test]
fn a_drum_rings_past_the_end_live_and_exported() {
    let clip = Arc::new(AudioClip::mono(vec![0.5; 48_000]));
    let mut exported = Vec::new();
    render_offline(
        RATE,
        [notes(), set_bank(Some(bank(&clip, 1.0)))],
        1.0,
        |left, _| {
            exported.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        },
    )
    .unwrap();
    // La seconde frappe, à 30 000, dure 48 000 échantillons de plus.
    let last = exported.iter().rposition(|sample| *sample != 0.0).unwrap();
    assert_eq!(last, 77_999);
    assert!((exported[70_000] - 0.5).abs() < 1.0e-4);

    let (mut handle, mut processor): (EngineHandle, _) = create_engine(RATE);
    handle.send(notes()).unwrap();
    handle.send(set_bank(Some(bank(&clip, 1.0)))).unwrap();
    handle.send(Command::Play).unwrap();
    let live = render(&mut processor, 90_000);
    let late = |samples: &[f32]| samples.iter().rposition(|sample| *sample != 0.0);
    assert_eq!(late(&live), Some(77_999));
}

#[test]
fn banks_change_without_a_click_and_come_back_to_the_ui() {
    let clip = Arc::new(AudioClip::mono(vec![0.5; 48_000]));
    let other = Arc::new(AudioClip::mono(vec![0.25; 48_000]));
    let (mut handle, mut processor) = create_engine(RATE);
    let mut banks: Vec<Weak<Bank>> = Vec::new();
    handle
        .send(Command::PlayNote {
            track: 0,
            pitch: 36,
            velocity: 1.0,
        })
        .unwrap();
    render(&mut processor, 4_000);
    let mut output = Vec::new();
    for index in 0..60 {
        let clip = if index % 3 == 0 { &other } else { &clip };
        let bank = (index % 7 != 6).then(|| bank(clip, 1.0));
        banks.extend(bank.iter().map(Arc::downgrade));
        handle.send(set_bank(bank)).unwrap();
        if index % 2 == 0 {
            handle
                .send(Command::PlayNote {
                    track: 0,
                    pitch: 36,
                    velocity: 1.0,
                })
                .unwrap();
        }
        output.extend(render(&mut processor, 700));
        handle.collect_garbage();
    }
    assert!(output.iter().any(|sample| *sample > 0.4));
    handle.send(set_bank(None)).unwrap();
    render(&mut processor, 60_000);
    handle.collect_garbage();
    assert!(banks.iter().all(|bank| bank.upgrade().is_none()));
}

/// Piano de quatre couches, une toutes les trois touches, bouclées et enveloppées.
fn piano() -> Arc<Bank> {
    let mut zones = Vec::new();
    for root in (21..=108).step_by(3) {
        for layer in 0..4 {
            let pitch = 440.0 * ((f32::from(root) - 69.0) / 12.0).exp2();
            let phase = pitch / RATE as f32 * std::f32::consts::TAU;
            let level = 0.05 * (layer + 1) as f32;
            let sound = (0..24_000).map(|i| (i as f32 * phase).sin() * level);
            zones.push(Zone {
                clip: Arc::new(AudioClip::mono(sound.collect())),
                low: root - 1,
                high: root + 1,
                root,
                gain: 0.2,
                pan: 0.0,
                one_shot: false,
                choke: 0,
                velocities: [layer as f32 / 4.0, (layer + 1) as f32 / 4.0],
                dynamics: 0.5,
                looped: Some(SampleLoop {
                    start: 8_000,
                    end: 22_000,
                    fade: 4_000,
                }),
                envelope: Some(Envelope {
                    attack: 0.001,
                    decay: 3.0,
                    sustain: 0.2,
                    release: 0.4,
                }),
            });
        }
    }
    Arc::new(Bank::new(zones, 0.1))
}

#[test]
fn a_layered_piano_plays_dense_music_without_clicks() {
    // Cent notes par seconde, de toutes les forces, chacune tenue deux secondes.
    let note = |i: u64| Note {
        start: i * 480,
        length: 96_000,
        pitch: 21 + ((i * 37) % 88) as u8,
        velocity: ((i * 29) % 100) as f32 / 100.0,
    };
    let playlist = Playlist::new(Vec::new()).with_notes((0..500).map(note).collect());
    let (mut handle, mut processor) = create_engine(RATE);
    handle
        .send(Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        })
        .unwrap();
    handle.send(set_bank(Some(piano()))).unwrap();
    handle.send(Command::Play).unwrap();
    let output = render(&mut processor, 48_000 * 6);
    let peak = output.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    assert!((0.05..1.0).contains(&peak), "{peak}");
    let steps = output.windows(2).map(|pair| (pair[0] - pair[1]).abs());
    let step = steps.fold(0.0, f32::max);
    // Au plus aigu, un sinus de ce niveau avance déjà d'autant.
    assert!(step < 0.12, "{step}");
}

#[test]
fn live_keys_are_arpeggiated_for_every_built_in_instrument() {
    let clip = Arc::new(AudioClip::mono(vec![0.5; 2_000]));
    for sampled in [true, false] {
        let (mut handle, mut processor) = create_engine(RATE);
        let sound = if sampled {
            set_bank(Some(bank(&clip, 1.0)))
        } else {
            Command::SetInstrument {
                track: 0,
                settings: Some(SynthSettings::default()),
            }
        };
        handle.send(sound).unwrap();
        let arp = |enabled| Command::SetArp {
            track: 0,
            settings: ArpSettings {
                enabled,
                rate: ArpRate::Quarter,
                gate: 0.05,
                ..Default::default()
            },
        };
        handle.send(arp(true)).unwrap();
        let key = Command::PlayNote {
            track: 0,
            pitch: 36,
            velocity: 1.0,
        };
        handle.send(key).unwrap();
        // À l'arrêt et à 120 à la noire : un départ toutes les 24 000.
        let output = render(&mut processor, 72_000);
        let heard = |from: usize| output[from..from + 1_000].iter().any(|s| s.abs() > 0.01);
        for beat in 0..3 {
            assert!(heard(beat * 24_000), "{sampled} {beat}");
            assert!(!heard(beat * 24_000 + 20_000), "{sampled} {beat}");
        }
        handle
            .send(Command::StopNote {
                track: 0,
                pitch: 36,
            })
            .unwrap();
        render(&mut processor, 24_000);
        assert!(render(&mut processor, 48_000).iter().all(|s| *s == 0.0));
    }
}

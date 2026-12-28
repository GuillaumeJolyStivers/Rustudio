//! Échantillonneur dans le moteur, sans aucune allocation dans `process`.

use std::sync::{Arc, Weak};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::synth::Note;
use daw_core::{
    AudioClip, AudioProcessor, Bank, Command, EngineHandle, Playlist, Zone, create_engine,
    render_offline,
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

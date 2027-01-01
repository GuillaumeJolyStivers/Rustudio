//! Clips lus depuis le disque, avec un vrai thread disque et une source simulée.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::{
    AudioClip, AudioProcessor, Command, EngineHandle, Playlist, Region, SampleSource,
    create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 480;
/// Une minute : bien plus que l'avance de lecture.
const FRAMES: usize = RATE as usize * 60;

/// Signal continu, différent partout.
fn wave(frame: usize) -> f32 {
    let time = frame as f32 / RATE as f32;
    0.4 * (time * 300.0 + time * time).sin()
}

#[derive(Default)]
struct Disk {
    /// Tant qu'il est vrai, les lectures attendent.
    stuck: AtomicBool,
    broken: AtomicBool,
    reads: Mutex<Vec<u64>>,
}

impl SampleSource for Disk {
    fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()> {
        while self.stuck.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.broken.load(Ordering::Relaxed) {
            return Err(io::Error::other("disque débranché"));
        }
        self.reads.lock().unwrap().push(frame);
        for (index, sample) in samples.iter_mut().enumerate() {
            *sample = wave(frame as usize + index);
        }
        Ok(())
    }
}

fn disk_clip() -> (Arc<Disk>, Arc<AudioClip>) {
    let disk = Arc::new(Disk::default());
    let clip = AudioClip::from_disk(Arc::<Disk>::clone(&disk), FRAMES, 1);
    (disk, Arc::new(clip))
}

fn memory_clip() -> Arc<AudioClip> {
    Arc::new(AudioClip::mono((0..FRAMES).map(wave).collect()))
}

fn set(clip: &Arc<AudioClip>, start: u64) -> Command {
    Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(Playlist::single(Arc::clone(clip), start))),
    }
}

/// Un appel du callback, sous surveillance des allocations.
fn callback(processor: &mut AudioProcessor, output: &mut Vec<f32>) {
    let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
    assert_no_alloc(|| processor.process(&mut left, &mut right));
    output.extend_from_slice(&left);
}

/// Appelle le callback jusqu'à ce que la lecture ait atteint `position`.
fn run_to(handle: &EngineHandle, processor: &mut AudioProcessor, position: u64) -> Vec<f32> {
    let started = Instant::now();
    let mut output = Vec::new();
    while handle.transport().playhead < position {
        callback(processor, &mut output);
        // Environ 20 fois plus vite que le temps réel.
        std::thread::sleep(Duration::from_micros(300));
        assert!(started.elapsed() < Duration::from_secs(20), "bloqué");
    }
    output
}

fn largest_step(output: &[f32]) -> f32 {
    output
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_seek_waits_for_the_disk_then_plays_the_right_samples() {
    let (_, clip) = disk_clip();
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(set(&clip, 1_000)).unwrap();
    for target in [0_u64, 2_000_000, 700_001] {
        handle.send(Command::Seek(target)).unwrap();
        handle.send(Command::Play).unwrap();
        let mut output = Vec::new();
        while handle.transport().playhead <= target || handle.transport().playhead > target + 9_600
        {
            output.clear();
            callback(&mut processor, &mut output);
            std::thread::sleep(Duration::from_micros(300));
        }
        output.clear();
        let from = handle.transport().playhead as usize;
        output.extend(run_to(&handle, &mut processor, from as u64 + 96_000));
        for (index, sample) in output.iter().enumerate().skip(BLOCK) {
            let expected = (from + index).checked_sub(1_000).map_or(0.0, wave);
            assert!((sample - expected).abs() < 1.0e-6, "{target} + {index}");
        }
    }
    assert_eq!(handle.disk_waits(), 0);
}

#[test]
fn a_stuck_disk_pauses_without_click_and_resumes_in_place() {
    let (disk, clip) = disk_clip();
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(set(&clip, 0)).unwrap();
    handle.send(Command::Play).unwrap();
    let mut output = run_to(&handle, &mut processor, 48_000);

    disk.stuck.store(true, Ordering::Relaxed);
    let mut frozen = 0;
    for _ in 0..1_000 {
        callback(&mut processor, &mut output);
        frozen = handle.transport().playhead;
    }
    assert!((48_000..480_000).contains(&frozen), "{frozen}");
    assert!(handle.transport().playing);
    assert_eq!(processor.playing_position(), None);
    assert_eq!(handle.disk_waits(), 1);
    assert_eq!(output[output.len() - BLOCK..], [0.0; BLOCK]);

    disk.stuck.store(false, Ordering::Relaxed);
    // Ce test tourne bien plus vite que le temps réel : le disque a ici cinq fois
    // moins de temps que l'avance exigée avant un départ.
    std::thread::sleep(Duration::from_millis(50));
    output.extend(run_to(&handle, &mut processor, frozen + 48_000));
    assert_eq!(handle.disk_waits(), 1);
    // Le signal seul varie d'au plus 0,004 par échantillon ici.
    let step = largest_step(&output);
    assert!(step < 0.01, "saut de {step}");
    // Rien n'a été sauté : la fin correspond à la position annoncée.
    let end = handle.transport().playhead as usize;
    let last = output.len() - 1;
    assert!((output[last] - wave(end - 1)).abs() < 1.0e-6);
}

#[test]
fn a_recording_keeps_rolling_over_a_stuck_disk() {
    let (disk, clip) = disk_clip();
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(set(&clip, 0)).unwrap();
    handle.send(Command::SetRecording(true)).unwrap();
    handle.send(Command::Play).unwrap();
    run_to(&handle, &mut processor, 48_000);
    disk.stuck.store(true, Ordering::Relaxed);
    let before = handle.transport().playhead;
    let mut output = Vec::new();
    for _ in 0..1_000 {
        callback(&mut processor, &mut output);
    }
    assert_eq!(handle.transport().playhead, before + 1_000 * BLOCK as u64);
    assert!(processor.playing_position().is_some());
    assert_eq!(handle.disk_waits(), 1);
    disk.stuck.store(false, Ordering::Relaxed);
}

#[test]
fn a_broken_disk_is_reported_and_does_not_hang() {
    let (disk, clip) = disk_clip();
    disk.broken.store(true, Ordering::Relaxed);
    let (mut handle, mut processor) = create_engine(RATE);
    handle.send(set(&clip, 0)).unwrap();
    handle.send(Command::Play).unwrap();
    let output = run_to(&handle, &mut processor, 48_000);
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert_eq!(handle.take_disk_error().unwrap(), "disque débranché");
    // Un export, lui, doit échouer plutôt que d'écrire du silence.
    let export = render_offline(RATE, [set(&clip, 0)], 1.0, |_, _| Ok::<(), io::Error>(()));
    assert_eq!(export.unwrap_err().to_string(), "disque débranché");
}

#[test]
fn a_long_loop_sounds_the_same_from_disk_and_memory() {
    let (_, disk) = disk_clip();
    let play = |clip: &Arc<AudioClip>| {
        let (mut handle, mut processor) = create_engine(RATE);
        handle.send(set(clip, 0)).unwrap();
        // Le début est loin derrière la fin : il doit être chargé d'avance.
        let range = 1_000_000..1_400_000;
        handle.send(Command::SetLoop(Some(range))).unwrap();
        handle.send(Command::Seek(1_300_000)).unwrap();
        handle.send(Command::Play).unwrap();
        let mut output = Vec::new();
        while output.iter().filter(|sample| **sample != 0.0).count() < 300_000 {
            callback(&mut processor, &mut output);
            std::thread::sleep(Duration::from_micros(300));
        }
        assert_eq!(handle.disk_waits(), 0);
        let start = output.iter().position(|sample| *sample != 0.0).unwrap();
        output[start..start + 299_000].to_vec()
    };
    assert_eq!(play(&disk), play(&memory_clip()));
}

#[test]
fn offline_render_is_identical_and_leaves_the_player_alone() {
    let (disk, streamed) = disk_clip();
    let setup = |clip: &Arc<AudioClip>| {
        let region = |start, offset, length, fade_in| Region {
            clip: Arc::clone(clip),
            start,
            offset,
            length,
            fade_in,
            fade_out: 0,
            gain: 1.0,
            volume: None,
        };
        // Régions superposées, coupées et prises loin les unes des autres.
        let regions = vec![
            region(777, 0, 300_000, 0),
            region(300_777, 300_000, 200_000, 0),
            region(100_000, 2_000_003, 400_000, 9_000),
            region(120_000, 1_500_000, 90_000, 0),
        ];
        let second = Playlist::single(Arc::clone(clip), 50_000);
        vec![
            Command::SetPlaylist {
                track: 0,
                playlist: Some(Arc::new(Playlist::new(regions))),
            },
            Command::SetPlaylist {
                track: 3,
                playlist: Some(Arc::new(second)),
            },
        ]
    };
    let render = |clip| {
        let mut output = Vec::new();
        render_offline(RATE, setup(clip), 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), io::Error>(())
        })
        .unwrap();
        output
    };
    assert!(render(&streamed) == render(&memory_clip()));
    assert!(!disk.reads.lock().unwrap().is_empty());
}

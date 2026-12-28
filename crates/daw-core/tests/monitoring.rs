//! Écoute de l'entrée à travers une piste du moteur.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::{
    AudioClip, AudioProcessor, Command, EngineHandle, MonitorInput, Playlist, create_engine,
    monitor,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 480;

struct Bench {
    handle: EngineHandle,
    processor: AudioProcessor,
}

impl Bench {
    fn new() -> Self {
        let (handle, processor) = create_engine(RATE);
        Self { handle, processor }
    }

    fn plug(&mut self) -> MonitorInput {
        let (input, source) = monitor(RATE, RATE);
        self.handle.send(Command::SetMonitor(source)).unwrap();
        input
    }

    /// Fait entrer un son constant et renvoie ce qui sort à gauche.
    fn run(&mut self, input: &mut MonitorInput, value: f32, blocks: usize) -> Vec<f32> {
        let mut output = vec![0.0; BLOCK * blocks];
        let mut right = [0.0; BLOCK];
        for left in output.chunks_mut(BLOCK) {
            assert_no_alloc(|| {
                input.push((0..BLOCK).map(|_| [value; 2]));
                self.processor.process(left, &mut right);
            });
        }
        output
    }
}

fn largest_step(samples: &[f32]) -> f32 {
    let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

#[test]
fn the_input_is_heard_through_its_track_even_when_stopped() {
    let mut bench = Bench::new();
    let mut input = bench.plug();
    assert!(bench.run(&mut input, 0.5, 20).iter().all(|s| *s == 0.0));

    bench
        .handle
        .send(Command::SetMonitorTrack(Some(2)))
        .unwrap();
    let heard = bench.run(&mut input, 0.5, 100);
    assert!((heard[heard.len() - 1] - 0.5).abs() < 1.0e-3);
    assert!(largest_step(&heard) < 0.01);

    // Le fader et le mute de la piste agissent.
    let gain = Command::SetTrackGain {
        track: 2,
        gain: 0.5,
    };
    bench.handle.send(gain).unwrap();
    let heard = bench.run(&mut input, 0.5, 100);
    assert!((heard[heard.len() - 1] - 0.25).abs() < 1.0e-3);
    assert!(largest_step(&heard) < 0.01);

    bench.handle.send(Command::SetMonitorTrack(None)).unwrap();
    let heard = bench.run(&mut input, 0.5, 20);
    assert_eq!(heard[heard.len() - 1], 0.0);
    assert!(largest_step(&heard) < 0.01);
}

#[test]
fn changing_track_or_input_does_not_click() {
    let mut bench = Bench::new();
    let mut first = bench.plug();
    bench
        .handle
        .send(Command::SetMonitorTrack(Some(0)))
        .unwrap();
    bench.run(&mut first, 0.5, 100);
    let gain = Command::SetTrackGain {
        track: 1,
        gain: 0.5,
    };
    bench.handle.send(gain).unwrap();
    bench
        .handle
        .send(Command::SetMonitorTrack(Some(1)))
        .unwrap();
    let heard = bench.run(&mut first, 0.5, 100);
    assert!((heard[heard.len() - 1] - 0.25).abs() < 1.0e-3);
    assert!(largest_step(&heard) < 0.01);

    let mut second = bench.plug();
    let mut heard = bench.run(&mut first, 0.5, 5);
    heard.extend(bench.run(&mut second, 0.8, 100));
    assert!((heard[heard.len() - 1] - 0.4).abs() < 1.0e-3);
    assert!(largest_step(&heard) < 0.01);
}

#[test]
fn playback_and_loops_leave_the_input_whole() {
    let mut bench = Bench::new();
    let mut input = bench.plug();
    let silence = AudioClip::mono(vec![0.0; 48_000]);
    let playlist = Playlist::single(Arc::new(silence), 0);
    for command in [
        Command::SetPlaylist {
            track: 1,
            playlist: Some(Arc::new(playlist)),
        },
        // Des boucles qui coupent les sous-blocs n'importe où.
        Command::SetLoop(Some(1_000..5_321)),
        Command::SetMonitorTrack(Some(0)),
        Command::Play,
    ] {
        bench.handle.send(command).unwrap();
    }
    let heard = bench.run(&mut input, 0.5, 200);
    assert!(bench.handle.transport().playing);
    assert!(largest_step(&heard) < 0.01);
    assert!(heard[9_600..].iter().all(|s| (s - 0.5).abs() < 1.0e-3));
}

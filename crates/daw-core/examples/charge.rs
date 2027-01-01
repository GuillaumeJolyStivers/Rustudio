//! Part du temps réel que prennent des projets types, par blocs de 10 ms.
//!
//! `cargo run --release -p daw-core --example charge`

use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::Instant;

use daw_core::effects::EffectSettings;
use daw_core::sound::{
    FilterKind, Param, Sound, SoundPlayer, SoundSettings, SourceKind, SourceParam, TableKind, Warp,
};
use daw_core::synth::Note;
use daw_core::{AudioClip, Command, Helpers, Playlist, Space, Strip, create_engine_with};

const RATE: u32 = 48_000;
const BLOCK: usize = 480;
const SECONDS: usize = 5;

/// Trois sources de sept voix chacune, deux filtres : un son chargé, sans excès.
fn sound() -> SoundSettings {
    let mut sound = SoundSettings::default();
    let tables = [TableKind::Growl, TableKind::Formant, TableKind::Sync];
    for (rank, table) in tables.into_iter().enumerate() {
        let warp = Warp::Fold;
        sound.sources[rank] = SourceKind::Table { table, warp };
        sound.set(Param::Source(rank as u8, SourceParam::Voices), 7.0);
        sound.set(Param::Source(rank as u8, SourceParam::Warp), 0.4);
    }
    sound.filters = [FilterKind::Low24, FilterKind::High24];
    sound
}

/// `audio` pistes de son et `played` instruments, tous avec effets ; `spaces` d'entre eux
/// avec écho et réverbération.
fn project(audio: usize, played: usize, spaces: usize) -> Vec<Command> {
    let frames = (SECONDS + 1) * RATE as usize;
    let wave = (0..frames).map(|i| (TAU * 220.0 * i as f32 / RATE as f32).sin() * 0.05);
    let clip = Arc::new(AudioClip::mono(wave.collect()));
    let sound = Arc::new(Sound::new(sound(), Default::default()));
    let chord = (0..4).map(|rank| Note {
        start: 0,
        length: frames as u64,
        pitch: 48 + rank * 4,
        velocity: 0.5,
    });
    let notes: Vec<_> = chord.collect();
    let mut commands = Vec::new();
    for track in 0..audio + played {
        let mut effects = EffectSettings::default();
        (effects.eq.enabled, effects.compressor.enabled) = (true, true);
        effects.saturation.enabled = true;
        if track < spaces {
            (effects.echo.enabled, effects.reverb.enabled) = (true, true);
            commands.push(Command::SetSpace {
                strip: Strip::Track(track),
                space: Some(Box::new(Space::new(RATE))),
            });
        }
        let strip = Strip::Track(track);
        commands.push(Command::SetEffects { strip, effects });
        let playlist = if track < audio {
            Playlist::single(Arc::clone(&clip), 0)
        } else {
            commands.push(Command::SetSoundPlayer {
                track,
                player: Some(Box::new(SoundPlayer::new(RATE))),
            });
            commands.push(Command::SetSound {
                track,
                sound: Some(Arc::clone(&sound)),
            });
            Playlist::new(Vec::new()).with_notes(notes.clone())
        };
        commands.push(Command::SetPlaylist {
            track,
            playlist: Some(Arc::new(playlist)),
        });
    }
    commands
}

fn measure(name: &str, helpers: Helpers, commands: Vec<Command>) {
    let (mut handle, mut processor) = create_engine_with(RATE, helpers);
    let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
    // Bien moins que la file : elle ne déborde pas.
    let mut commands = commands.into_iter().peekable();
    while commands.peek().is_some() {
        for command in commands.by_ref().take(32) {
            handle.send(command).unwrap();
        }
        processor.process(&mut left, &mut right);
    }
    handle.send(Command::Play).unwrap();
    for _ in 0..50 {
        processor.process(&mut left, &mut right);
    }
    let budget = BLOCK as f64 / f64::from(RATE);
    let mut times: Vec<f64> = (0..SECONDS * RATE as usize / BLOCK - 50)
        .map(|_| {
            let start = Instant::now();
            processor.process(&mut left, &mut right);
            start.elapsed().as_secs_f64() / budget * 100.0
        })
        .collect();
    assert!(left.iter().any(|sample| *sample != 0.0));
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    times.sort_by(f64::total_cmp);
    let late = times[times.len() * 99 / 100];
    println!("{name:<22} moyenne {mean:6.1} %   99 % des blocs sous {late:6.1} %");
}

fn main() {
    let projects = [(16, 0, 4), (40, 8, 8), (80, 24, 24), (88, 40, 40)];
    let team = Helpers::available(|work| work());
    for (audio, played, spaces) in projects {
        println!("{audio} pistes de son, {played} instruments");
        measure("  un thread", Helpers::NONE, project(audio, played, spaces));
        let name = format!("  {} threads au plus", team.count + 1);
        measure(&name, team, project(audio, played, spaces));
    }
}

//! Vrai fichier CLAP, vraie bibliothèque, vrai moteur : seul le périphérique audio
//! manque. Le plugin d'essai compte lui-même les fautes de l'hôte.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use common::{key, library};
use daw_core::synth::Note;
use daw_core::{
    AudioClip, AudioProcessor, Automation, AutomationLane, Command, ControlPoint, Controller,
    EngineHandle, Param, Playlist, Region, SideOutputs, Strip, create_engine, render_offline,
};
use daw_plugins::{
    Catalog, Place, PluginKey, PluginState, Rack, Wanted, describe, note_crashes, take_note,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const SYNTH: &str = "rustudio.essai.synthe";
/// Le même, qui comprend aussi le MIDI.
const MIDI_SYNTH: &str = "rustudio.essai.midi";
/// Le même, dont chaque note va dans la sortie de sa hauteur, modulo 3.
const DRUMS: &str = "rustudio.essai.sorties";
const GAIN: &str = "rustudio.essai.gain";
const LEVEL: u32 = 1;
const DELAY: u32 = 2;
const FAULTS: usize = 2;
const TRACK: Strip = Strip::Track(0);

struct Studio {
    rack: Rack,
    handle: EngineHandle,
    processor: AudioProcessor,
}

impl Studio {
    fn new() -> Self {
        let (handle, processor) = create_engine(RATE);
        Self {
            rack: Rack::new(|| {}),
            handle,
            processor,
        }
    }

    /// Quelques images de l'interface, avec un peu de son entre elles.
    fn settle(&mut self, wanted: &[Wanted]) -> Vec<f32> {
        let mut output = Vec::new();
        for _ in 0..20 {
            let errors = self.rack.update(wanted, Some(RATE), true, |command| {
                self.handle.send(command)
            });
            assert_eq!(errors, Vec::<String>::new());
            output.extend(self.run(1_024));
            self.handle.collect_garbage();
        }
        assert!(!self.rack.is_busy());
        output
    }

    fn run(&mut self, frames: usize) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        assert_no_alloc(|| self.processor.process(&mut left, &mut right));
        left
    }

    fn send(&mut self, command: Command) {
        self.handle.send(command).unwrap();
    }

    fn assert_no_fault(&self, id: u64) {
        let faults = self.rack.parameter(id, FAULTS).unwrap();
        assert!(faults.read_only);
        assert_eq!(faults.value, 0.0, "règles de CLAP enfreintes");
    }
}

fn wanted<'a>(id: u64, key: &'a PluginKey, place: Place) -> Wanted<'a> {
    Wanted {
        id,
        key,
        name: "Essai",
        state: None,
        place,
        enabled: true,
    }
}

fn constant(track: usize, level: f32) -> Command {
    let clip = Arc::new(AudioClip::mono(vec![level; 10_000_000]));
    Command::SetPlaylist {
        track,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }
}

#[test]
fn a_file_lists_its_plugins() {
    let plugins = describe(library()).unwrap();
    let found: Vec<_> = plugins
        .iter()
        .map(|plugin| (plugin.key.id.as_str(), plugin.instrument))
        .collect();
    let expected = [
        (SYNTH, true),
        (GAIN, false),
        (MIDI_SYNTH, true),
        (DRUMS, true),
    ];
    assert_eq!(found, expected);
    assert_eq!(plugins[1].name, "Gain d'essai");
    assert!(describe(Path::new("absent.clap")).is_err());
    let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    assert!(describe(&text).is_err());
}

#[test]
fn an_effect_follows_its_parameters_and_its_latency() {
    let mut studio = Studio::new();
    let key = key(GAIN);
    let effect = [wanted(1, &key, Place::Effect(TRACK, 0))];
    studio.settle(&effect);
    studio.send(constant(0, 0.25));
    studio.send(Command::Play);
    assert!((studio.settle(&effect).last().unwrap() - 0.25).abs() < 1.0e-6);

    let level = studio.rack.parameter(1, 0).unwrap();
    assert_eq!(
        (level.name.as_str(), level.text.as_str()),
        ("Niveau", "100 %")
    );
    studio.rack.set_parameter(1, LEVEL, 0.5);
    assert_eq!(studio.rack.parameter(1, 0).unwrap().value, 0.5);
    assert!((studio.settle(&effect).last().unwrap() - 0.125).abs() < 1.0e-6);

    // Le plugin demande à être relancé, avec une nouvelle latence.
    studio.rack.set_parameter(1, DELAY, 1_000.0);
    let output = studio.settle(&effect);
    assert!((output.last().unwrap() - 0.125).abs() < 1.0e-6);
    let step = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    assert!(step.fold(0.0, f32::max) < 0.01, "clic");
    studio.assert_no_fault(1);
}

/// Le plugin d'essai lit ses réglages au début de chaque bloc reçu.
#[test]
fn an_automated_setting_sounds_the_same_in_playback_and_export() {
    let mut studio = Studio::new();
    let key = key(GAIN);
    let effect = [wanted(1, &key, Place::Effect(TRACK, 0))];
    let setup = || {
        let param = Param::Plugin { slot: 0, id: LEVEL };
        // Une descente, une marche, puis une remontée.
        let points = vec![(3_000, 1.0), (20_000, 0.25), (20_000, 0.75), (30_000, 0.0)];
        let lane = AutomationLane::new(param, false, points);
        vec![
            constant(0, 0.5),
            Command::SetAutomation {
                strip: TRACK,
                automation: Some(Box::new(Automation::new([lane]))),
            },
        ]
    };
    studio.settle(&effect);
    for command in setup() {
        studio.send(command);
    }
    studio.settle(&effect);
    studio.send(Command::Play);
    let played: Vec<f32> = [300, 4_096, 77, 10_000, 18_000]
        .into_iter()
        .flat_map(|frames| studio.run(frames))
        .collect();

    let mut commands = setup();
    commands.extend(studio.rack.offline(&effect, RATE).unwrap());
    let exported = std::thread::spawn(move || {
        let mut output = Vec::new();
        render_offline(RATE, commands, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    })
    .join()
    .unwrap();
    // Le fondu de départ de la lecture passé.
    for frame in 1_000..played.len() {
        let gap = (played[frame] - exported[frame]).abs();
        assert!(gap < 1.0e-6, "{frame} : {gap}");
    }
    assert_eq!(exported[2_000], 0.5);
    assert!((exported[11_500] - 0.3125).abs() < 0.002);
    assert_eq!(exported[31_000], 0.0);
    studio.assert_no_fault(1);
}

#[test]
fn plugins_move_and_leave_with_the_project() {
    let mut studio = Studio::new();
    let key = key(GAIN);
    let first = wanted(1, &key, Place::Effect(TRACK, 0));
    let second = wanted(2, &key, Place::Effect(TRACK, 1));
    studio.settle(&[first, second]);
    studio.rack.set_parameter(1, LEVEL, 0.5);
    studio.rack.set_parameter(2, LEVEL, 0.1);
    studio.send(constant(0, 1.0));
    studio.send(Command::Play);
    let last = |output: Vec<f32>| *output.last().unwrap();
    assert!((last(studio.settle(&[first, second])) - 0.05).abs() < 1.0e-6);
    // Échangés de place.
    let swapped = [
        wanted(1, &key, Place::Effect(TRACK, 1)),
        wanted(2, &key, Place::Effect(TRACK, 0)),
    ];
    assert!((last(studio.settle(&swapped)) - 0.05).abs() < 1.0e-6);
    studio.assert_no_fault(1);
    studio.assert_no_fault(2);
    // Le premier supprimé, le second désactivé.
    let mut disabled = wanted(2, &key, Place::Effect(TRACK, 0));
    disabled.enabled = false;
    assert!((last(studio.settle(&[disabled])) - 1.0).abs() < 1.0e-6);
    assert!(studio.rack.parameter(1, 0).is_none());
    assert!(!studio.rack.is_running(2));
    disabled.enabled = true;
    assert!((last(studio.settle(&[disabled])) - 0.1).abs() < 1.0e-6);
    studio.assert_no_fault(2);
}

#[test]
fn settings_are_saved_undone_and_restored() {
    let mut studio = Studio::new();
    let key = key(GAIN);
    let mut effect = wanted(1, &key, Place::Effect(TRACK, 0));
    studio.settle(&[effect]);
    assert!(
        studio.rack.take_changes(|_| true).is_empty(),
        "rien n'a changé"
    );
    studio.rack.set_parameter(1, LEVEL, 1.5);
    studio.run(1_024);
    // Le geste n'est pas encore fini.
    assert!(studio.rack.take_changes(|_| false).is_empty());
    let started = Instant::now();
    let changes = loop {
        let changes = studio.rack.take_changes(|_| false);
        if !changes.is_empty() {
            break changes;
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    };
    let [(1, state)] = &changes[..] else {
        panic!("{changes:?}");
    };
    // Annulé, puis rétabli.
    let level = |studio: &Studio| studio.rack.parameter(1, 0).unwrap().value;
    studio.settle(&[effect]);
    assert_eq!(level(&studio), 1.0);
    effect.state = Some(state);
    studio.settle(&[effect]);
    assert_eq!(level(&studio), 1.5);

    let json = serde_json::to_string(state).unwrap();
    let read: PluginState = serde_json::from_str(&json).unwrap();
    let mut reopened = Studio::new();
    effect.state = Some(&read);
    reopened.settle(&[effect]);
    assert_eq!(level(&reopened), 1.5);
    assert!(reopened.rack.take_changes(|_| true).is_empty());
    studio.assert_no_fault(1);
}

/// La même mélodie qu'attendu, sous le cosinus du plugin d'essai.
fn bent_tone(points: &[ControlPoint], frames: usize) -> Vec<f32> {
    let (mut phase, mut bend) = (0.0_f64, 0.0_f64);
    (0..frames as u64)
        .map(|time| {
            if let Some(point) = points.iter().find(|point| point.time == time) {
                bend = f64::from(point.value) * 2.0;
            }
            if !(1_000..21_000).contains(&time) {
                return 0.0;
            }
            let sample = (phase * std::f64::consts::TAU).cos() as f32 * 0.25;
            phase = (phase + 440.0 * (bend / 12.0).exp2() / f64::from(RATE)).fract();
            sample
        })
        .collect()
}

#[test]
fn a_wheel_gesture_reaches_both_kinds_of_instruments_identically() {
    // Commence avant la note, continue pendant.
    let points: Vec<_> = (0..200)
        .map(|step: u64| ControlPoint {
            time: 500 + 61 * step,
            controller: Controller::PITCH_BEND,
            // Valeurs exactes d'une molette à 14 bits.
            value: (step as f32 * 40.0 - 4_096.0) / 8_192.0,
        })
        .collect();
    let expected = bent_tone(&points, 24_000);
    let content = || {
        let playlist = Playlist::new(Vec::<Region>::new())
            .with_notes(vec![MELODY])
            .with_controls(points.clone());
        Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        }
    };
    let compare = |played: &[f32]| {
        for (index, (played, expected)) in played.iter().zip(&expected).enumerate() {
            assert!(
                (played - expected).abs() < 1.0e-4,
                "{index}: {played} {expected}"
            );
        }
    };
    for id in [SYNTH, MIDI_SYNTH] {
        let mut studio = Studio::new();
        let key = key(id);
        let instrument = [wanted(7, &key, Place::Instrument(0))];
        studio.settle(&instrument);
        studio.send(content());
        studio.send(Command::Play);
        compare(&studio.run(24_000));

        let mut setup = vec![content()];
        setup.extend(studio.rack.offline(&instrument, RATE).unwrap());
        let exported = std::thread::spawn(move || {
            let mut output = Vec::new();
            render_offline(RATE, setup, 1.0, |left, _| {
                output.extend_from_slice(left);
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
            output
        });
        compare(&exported.join().unwrap()[..21_000]);
        studio.settle(&instrument);
        studio.assert_no_fault(7);
    }
}

const MELODY: Note = Note {
    start: 1_000,
    length: 20_000,
    pitch: 69,
    velocity: 1.0,
};

fn melody() -> Command {
    let notes = vec![MELODY];
    Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(
            Playlist::new(Vec::<Region>::new()).with_notes(notes),
        )),
    }
}

#[test]
fn an_instrument_is_played_live_and_exported() {
    let mut studio = Studio::new();
    let key = key(SYNTH);
    let instrument = [wanted(7, &key, Place::Instrument(0))];
    studio.settle(&instrument);
    studio.send(Command::PlayNote {
        track: 0,
        pitch: 60,
        velocity: 1.0,
    });
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    assert!(peak(&studio.run(4_096)) > 0.2);
    studio.send(Command::StopNote {
        track: 0,
        pitch: 60,
    });
    studio.run(1_024);
    assert_eq!(peak(&studio.run(4_096)), 0.0);

    let mut setup = vec![melody()];
    setup.extend(studio.rack.offline(&instrument, RATE).unwrap());
    // Comme dans l'application, l'export a son propre thread.
    let output = std::thread::spawn(move || {
        let mut output = Vec::new();
        render_offline(RATE, setup, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    })
    .join()
    .unwrap();
    assert_eq!(peak(&output[..1_000]), 0.0);
    assert!(output[1_000] > 0.2);
    assert_eq!(peak(&output[21_000..]), 0.0);
    // L'instance en service n'a pas été touchée, et l'autre est détruite.
    studio.settle(&instrument);
    studio.assert_no_fault(7);
}

/// Une note par sortie, l'une après l'autre.
#[test]
fn each_output_of_an_instrument_goes_its_own_way() {
    let mut studio = Studio::new();
    let key = key(DRUMS);
    let instrument = [wanted(7, &key, Place::Instrument(0))];
    studio.settle(&instrument);
    assert_eq!(studio.rack.extra_outputs(7), ["Caisse claire", "Cymbales"]);
    let setup = || {
        let notes = (0..3).map(|index| Note {
            start: 4_800 * index,
            length: 4_800,
            pitch: 60 + index as u8,
            velocity: 1.0,
        });
        let playlist = Playlist::new(Vec::<Region>::new()).with_notes(notes.collect());
        vec![
            Command::SetPlaylist {
                track: 0,
                playlist: Some(Arc::new(playlist)),
            },
            // La première sortie se mêle à la piste, muette ; la seconde a son bus.
            Command::SetTrackGain {
                track: 0,
                gain: 0.0,
            },
            Command::SetBus {
                bus: 2,
                gain: 0.5,
                pan: 0.0,
                muted: false,
            },
            Command::SetSideOutputs {
                track: 0,
                outputs: Some(Box::new(SideOutputs::new([(1, 2)]))),
            },
        ]
    };
    for command in setup() {
        studio.send(command);
    }
    studio.settle(&instrument);
    studio.send(Command::Play);
    let played = studio.run(14_400);
    let mut commands = setup();
    commands.extend(studio.rack.offline(&instrument, RATE).unwrap());
    let exported = std::thread::spawn(move || {
        let mut output = Vec::new();
        render_offline(RATE, commands, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    });
    for output in [played, exported.join().unwrap()] {
        let peak = |range: std::ops::Range<usize>| {
            let samples = output[range].iter();
            samples.fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
        };
        assert_eq!(peak(0..9_600), 0.0);
        let heard = peak(9_600..14_400);
        assert!((heard - 0.125).abs() < 0.001, "{heard}");
    }
    studio.settle(&instrument);
    studio.assert_no_fault(7);
}

#[test]
fn a_new_audio_session_takes_the_plugins_back() {
    let mut studio = Studio::new();
    let key = key(GAIN);
    let effect = [wanted(1, &key, Place::Effect(TRACK, 0))];
    studio.settle(&effect);
    studio.rack.set_parameter(1, LEVEL, 0.5);
    studio.settle(&effect);
    let rate = 44_100;
    let (handle, processor) = create_engine(rate);
    studio.handle = handle;
    studio.processor = processor;
    studio.send(constant(0, 1.0));
    studio.send(Command::Play);
    for _ in 0..10 {
        let errors = studio.rack.update(&effect, Some(rate), true, |command| {
            studio.handle.send(command)
        });
        assert!(errors.is_empty());
        studio.run(1_024);
    }
    assert!((studio.run(1_024)[1_023] - 0.5).abs() < 1.0e-6);
    studio.assert_no_fault(1);
    // Fermeture : le moteur d'abord, comme dans l'application.
    let Studio {
        rack,
        handle,
        processor,
    } = studio;
    drop(processor);
    drop(handle);
    drop(rack);
}

#[test]
fn a_missing_plugin_is_reported_once_and_blocks_the_export() {
    let mut studio = Studio::new();
    let missing = PluginKey {
        path: "absent.clap".into(),
        id: "x".into(),
    };
    let wanted = [wanted(1, &missing, Place::Effect(TRACK, 0))];
    let mut update = || {
        studio
            .rack
            .update(&wanted, Some(RATE), true, |command| {
                studio.handle.send(command)
            })
            .len()
    };
    assert_eq!((update(), update()), (1, 0));
    assert!(studio.rack.error(1).is_some());
    assert!(studio.rack.offline(&wanted, RATE).is_err());
    studio.rack.retry();
    assert!(studio.rack.error(1).is_none());
}

#[test]
fn the_search_remembers_results_and_failures() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("recherche");
    let _ = std::fs::remove_dir_all(&folder);
    let plugins = folder.join("plugins/éditeur");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::copy(library(), plugins.join("Essai.clap")).unwrap();
    std::fs::write(plugins.join("Cassé.clap"), "rien").unwrap();
    std::fs::write(plugins.join("Lisez-moi.txt"), "rien").unwrap();
    let cache = folder.join("cache/plugins.json");

    let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let search = |retry: bool| {
        let mut catalog = Catalog::load(Some(&cache));
        let counter = Arc::clone(&probes);
        catalog.search(
            vec![folder.join("plugins"), folder.join("absent")],
            Some(cache.clone()),
            retry,
            Arc::new(move |path| {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                describe(path)
            }),
            || {},
        );
        while !catalog.poll() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let count = probes.swap(0, std::sync::atomic::Ordering::Relaxed);
        (catalog, count)
    };
    let (catalog, count) = search(false);
    assert_eq!(count, 2);
    let names: Vec<_> = catalog.plugins().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Gain d'essai",
            "Synthé d'essai",
            "Synthé MIDI d'essai",
            "Synthé à trois sorties d'essai"
        ]
    );
    assert_eq!(catalog.failures().count(), 1);
    assert_eq!(search(false).1, 0, "tout est connu");
    assert_eq!(search(true).1, 1, "l'échec est réessayé");
}

/// Second processus de [`a_crash_names_the_plugin`] : il n'en revient pas.
#[test]
#[ignore = "lancé par a_crash_names_the_plugin"]
fn crashing() {
    note_crashes(Path::new(&std::env::var_os("RUSTUDIO_NOTE").unwrap()));
    let mut studio = Studio::new();
    // Le plugin sain, chargé aussi, ne doit pas être accusé.
    let (healthy, key) = (key(SYNTH), key(GAIN));
    let wanted = [
        wanted(1, &healthy, Place::Instrument(1)),
        wanted(2, &key, Place::Effect(TRACK, 0)),
    ];
    for _ in 0..50 {
        studio.rack.update(&wanted, Some(RATE), true, |command| {
            studio.handle.send(command)
        });
        // Le son sur son propre thread, comme en vrai.
        std::thread::scope(|scope| {
            scope.spawn(|| studio.processor.process(&mut [0.0; 512], &mut [0.0; 512]));
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("toujours là");
}

#[test]
fn a_crash_names_the_plugin() {
    library();
    let note = |kind: &str| {
        let name = format!("rustudio-note-{}-{kind}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crashing", "--ignored", "--nocapture"])
            .env("RUSTUDIO_NOTE", &path)
            .env("RUSTUDIO_ESSAI_PLANTE", kind)
            .output()
            .unwrap();
        let found = take_note(&path);
        assert!(!path.exists() && take_note(&path).is_none());
        let survived = String::from_utf8_lossy(&output.stdout).contains("toujours là");
        (survived, found.map(|key| (key.path, key.id)))
    };
    let library = std::path::absolute(library()).unwrap();
    let blamed = |id: &str| (false, Some((library.clone(), id.to_owned())));
    // Le premier chargé plante ; il porte donc la faute.
    assert_eq!(note("ouverture"), blamed(SYNTH));
    assert_eq!(note("sortie"), blamed(SYNTH));
    // Sur un thread du plugin, seul le fichier est connu.
    assert_eq!(note("seul"), blamed(""));
    assert_eq!(note("jamais"), (true, None));
    let (survived, found) = note("son");
    assert!(!survived);
    assert!([SYNTH, GAIN].contains(&found.unwrap().1.as_str()));
}

#[test]
fn a_plugin_set_aside_leaves_the_sound_alone() {
    let mut studio = Studio::new();
    let (gain, synth) = (key(GAIN), key(SYNTH));
    let state = PluginState::new(vec![1, 2, 3]);
    let mut wanted = [
        wanted(1, &gain, Place::Effect(TRACK, 0)),
        wanted(2, &synth, Place::Instrument(1)),
    ];
    studio.settle(&wanted);
    studio.rack.set_parameter(1, LEVEL, 0.5);
    studio.send(constant(0, 0.25));
    studio.send(Command::Play);
    assert!((studio.settle(&wanted).last().unwrap() - 0.125).abs() < 1.0e-6);

    // Le son passe sans lui, et l'autre plugin du même fichier tourne toujours.
    studio.rack.hold(std::slice::from_ref(&gain));
    assert!((studio.settle(&wanted).last().unwrap() - 0.25).abs() < 1.0e-6);
    assert!(studio.rack.error(1).is_some() && !studio.rack.is_running(1));
    assert!(studio.rack.is_running(2));
    // Ses réglages ne sont ni lus ni changés, et un export le réclame.
    wanted[0].state = Some(&state);
    studio.settle(&wanted);
    assert!(studio.rack.take_changes(|id| id == 1).is_empty());
    assert!(studio.rack.offline(&wanted, RATE).is_err());

    wanted[0].state = None;
    studio.rack.release(&gain);
    studio.settle(&wanted);
    assert!(studio.rack.is_running(1));

    // Une note sans identifiant vise tout le fichier ; « tous » vise tout.
    let file = PluginKey {
        id: String::new(),
        ..synth.clone()
    };
    studio.rack.hold(&[file]);
    studio.settle(&wanted);
    assert!(studio.rack.is_running(1) && !studio.rack.is_running(2));
    studio.rack.hold_all(true);
    studio.settle(&wanted);
    assert!(!studio.rack.is_running(1) && !studio.rack.is_running(2));
}

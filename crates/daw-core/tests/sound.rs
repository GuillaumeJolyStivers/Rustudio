//! Moteur de sons vu de l'extérieur, sans aucune allocation dans `process`.

use std::f32::consts::TAU;
use std::sync::{Arc, Weak};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::effects::EffectSettings;
use daw_core::sound::{
    EnvelopeParam, FilterKind, FilterParam, GlobalParam, LfoShape, Link, Motion, Param, Play,
    Shape, Sound, SoundPlayer, SoundSettings, SourceKind, SourceParam, TableKind, Warp,
};
use daw_core::synth::Note;
use daw_core::{
    AudioClip, AudioProcessor, Automation, AutomationLane, Command, ControlPoint, Controller,
    EngineHandle, Playlist, Strip, create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;

fn source(param: SourceParam) -> Param {
    Param::Source(0, param)
}

fn envelope(rank: u8, param: EnvelopeParam) -> Param {
    Param::Envelope(rank, param)
}

/// Une source seule, tenue à plein niveau, sans hasard.
fn plain(kind: SourceKind) -> SoundSettings {
    let mut sound = SoundSettings::default();
    sound.sources[0] = kind;
    sound.set(source(SourceParam::Random), 0.0);
    sound.set(envelope(0, EnvelopeParam::Sustain), 1.0);
    sound.set(envelope(0, EnvelopeParam::Release), 20.0);
    sound.set(Param::Global(GlobalParam::Level), 1.0);
    sound.set(Param::Global(GlobalParam::Velocity), 1.0);
    sound
}

fn sine() -> SoundSettings {
    plain(SourceKind::Wave(Shape::Sine))
}

fn note(start: u64, length: u64, pitch: u8) -> Note {
    Note {
        start,
        length,
        pitch,
        velocity: 1.0,
    }
}

fn prepared(sound: SoundSettings) -> Arc<Sound> {
    Arc::new(Sound::new(sound, Default::default()))
}

fn setup(sound: Arc<Sound>, notes: Vec<Note>, controls: Vec<ControlPoint>) -> Vec<Command> {
    let playlist = Playlist::new(Vec::new());
    let playlist = playlist.with_notes(notes).with_controls(controls);
    vec![
        Command::SetSoundPlayer {
            track: 0,
            player: Some(Box::new(SoundPlayer::new(RATE))),
        },
        Command::SetSound {
            track: 0,
            sound: Some(sound),
        },
        Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        },
    ]
}

fn export(setup: Vec<Command>) -> [Vec<f32>; 2] {
    let mut output = [Vec::new(), Vec::new()];
    render_offline::<std::io::Error>(RATE, setup, 1.0, |left, right| {
        output[0].extend_from_slice(left);
        output[1].extend_from_slice(right);
        Ok(())
    })
    .unwrap();
    output
}

/// Rendu d'une seule note.
fn play(sound: SoundSettings, length: u64, pitch: u8) -> Vec<f32> {
    let [left, _] = export(setup(
        prepared(sound),
        vec![note(0, length, pitch)],
        Vec::new(),
    ));
    left
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |peak, s| peak.max(s.abs()))
}

fn largest_step(samples: &[f32]) -> f32 {
    let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

/// Amplitude d'une fréquence, fenêtre de Hann.
fn tone(samples: &[f32], hertz: f32) -> f32 {
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    let length = samples.len() as f64;
    for (index, sample) in samples.iter().enumerate() {
        let window = 1.0 - (std::f64::consts::TAU * index as f64 / length).cos();
        let angle = std::f64::consts::TAU * f64::from(hertz) * index as f64 / f64::from(RATE);
        re += f64::from(*sample) * window * angle.cos();
        im += f64::from(*sample) * window * angle.sin();
    }
    (re.hypot(im) * 2.0 / length) as f32
}

fn hertz(pitch: f32) -> f32 {
    440.0 * ((pitch - 69.0) / 12.0).exp2()
}

fn largest_tone(samples: &[f32], near: f32) -> f32 {
    let candidates = (-60..=60).map(|cents| near * (cents as f32 / 1_200.0).exp2());
    let best = candidates.max_by(|a, b| tone(samples, *a).total_cmp(&tone(samples, *b)));
    1_200.0 * (best.unwrap() / near).log2()
}

#[test]
fn every_source_plays_in_tune() {
    let clip = (0..96_000).map(|i| (TAU * 440.0 * i as f32 / RATE as f32).sin());
    let clip = Arc::new(AudioClip::mono(clip.collect()));
    let table = |table| SourceKind::Table {
        table,
        warp: Warp::None,
    };
    let sample = |grains| SourceKind::Sample {
        grains,
        looped: false,
        root: 69,
    };
    for kind in [
        SourceKind::Wave(Shape::Sine),
        SourceKind::Wave(Shape::Pulse),
        table(TableKind::Harmonics),
        SourceKind::Fm { algorithm: 7 },
        SourceKind::String,
        sample(false),
        sample(true),
    ] {
        for pitch in [45, 69, 88] {
            let sound = Arc::new(Sound::new(
                plain(kind),
                [Some(Arc::clone(&clip)), None, None],
            ));
            let [output, _] = export(setup(sound, vec![note(0, 30_000, pitch)], Vec::new()));
            let part = &output[4_000..20_000];
            assert!(peak(part) > 0.02, "{kind:?} {pitch}");
            if kind == sample(true) && pitch < 88 {
                // Le rythme des grains étale les notes graves.
                continue;
            }
            let cents = largest_tone(part, hertz(f32::from(pitch)));
            let allowed = if kind == sample(true) { 20.0 } else { 3.0 };
            assert!(cents.abs() <= allowed, "{kind:?} {pitch} : {cents} cents");
        }
    }
}

#[test]
fn a_high_note_does_not_fold_back() {
    for shape in [Shape::Saw, Shape::Pulse] {
        // 3 520 Hz : ses harmoniques au-delà de 24 kHz se replieraient ailleurs.
        let output = play(plain(SourceKind::Wave(shape)), 40_000, 105);
        let part = &output[8_000..24_000];
        let main = tone(part, 3_520.0);
        for folded in [48_000.0 - 14.0 * 3_520.0, 48_000.0 - 7.0 * 3_520.0 + 0.0] {
            let folded: f32 = folded;
            let level = tone(part, folded.abs()) / main;
            assert!(level < 1.0e-3, "{shape:?} {folded} : {level}");
        }
    }
}

#[test]
fn a_note_starts_and_ends_where_it_should() {
    let mut sound = sine();
    sound.set(envelope(0, EnvelopeParam::Release), 100.0);
    let notes = vec![note(1_000, 4_800, 69)];
    let [output, _] = export(setup(prepared(sound), notes, Vec::new()));
    assert_eq!(peak(&output[..1_000]), 0.0);
    assert!((peak(&output[2_000..5_000]) - 0.25).abs() < 1.0e-3);
    // Fini 100 ms après le relâchement, à un pas près.
    assert!(peak(&output[8_000..9_000]) > 1.0e-3);
    assert_eq!(peak(&output[5_800 + 4_800 + 32..]), 0.0);
    assert!(output.len() < 12_000, "{}", output.len());
}

#[test]
fn every_motion_reaches_its_target() {
    let level = |from, via, controls| {
        let mut sound = sine();
        sound.set(Param::Global(GlobalParam::Velocity), 0.0);
        sound.set(source(SourceParam::Level), 0.0);
        sound.links.push(Link {
            from,
            via,
            to: source(SourceParam::Level),
            amount: 1.0,
        });
        let mut high = note(0, 24_000, 92);
        high.velocity = 0.5;
        let [output, _] = export(setup(prepared(sound), vec![high], controls));
        // Une oscillation passe par son sommet une fois par cycle de 500 ms.
        let from = if matches!(from, Motion::Lfo(_)) {
            0
        } else {
            20_000
        };
        peak(&output[from..24_000]) / 0.25
    };
    let turned = |controller, value| {
        vec![ControlPoint {
            time: 0,
            controller,
            value,
        }]
    };
    let close = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} au lieu de {b}");
    close(level(Motion::Velocity, None, Vec::new()), 0.5);
    close(level(Motion::Key, None, Vec::new()), 0.5);
    close(level(Motion::Lfo(1), None, Vec::new()), 1.0);
    close(level(Motion::Envelope(3), None, Vec::new()), 0.7);
    close(level(Motion::Wheel, None, Vec::new()), 0.0);
    close(
        level(Motion::Wheel, None, turned(Controller::MODULATION, 0.4)),
        0.4,
    );
    close(
        level(Motion::Touch, None, turned(Controller::PRESSURE, 0.8)),
        0.8,
    );
    close(
        level(Motion::Bend, None, turned(Controller::PITCH_BEND, 0.3)),
        0.3,
    );
    let via = level(
        Motion::Velocity,
        Some(Motion::Touch),
        turned(Controller::PRESSURE, 0.8),
    );
    close(via, 0.4);
}

#[test]
fn an_unused_wheel_still_bends_and_shakes_the_pitch() {
    let bent = ControlPoint {
        time: 0,
        controller: Controller::PITCH_BEND,
        value: 1.0,
    };
    let [output, _] = export(setup(
        prepared(sine()),
        vec![note(0, 40_000, 69)],
        vec![bent],
    ));
    let part = &output[8_000..24_000];
    assert!(tone(part, hertz(71.0)) > 0.2);
    assert!(tone(part, hertz(69.0)) < 0.01);
}

#[test]
fn a_synced_oscillation_follows_the_tempo() {
    // À 120 à la noire, une noire dure 24 000 échantillons.
    let mut sound = sine();
    sound.lfos[0].shape = LfoShape::Square;
    sound.lfos[0].beats = Some(1.0);
    sound.set(source(SourceParam::Level), 0.5);
    sound.link(Motion::Lfo(0), source(SourceParam::Level), 0.5);
    let output = play(sound.clone(), 72_000, 81);
    let loud = |from: usize| peak(&output[from + 1_000..from + 11_000]) > 0.2;
    assert_eq!(
        [0, 12_000, 24_000, 36_000].map(loud),
        [true, false, true, false]
    );
    // Libre, elle suit le morceau et non la note.
    sound.lfos[0].free = true;
    let notes = vec![note(12_000, 48_000, 81)];
    let [output, _] = export(setup(prepared(sound), notes, Vec::new()));
    let loud = |from: usize| peak(&output[from + 1_000..from + 11_000]) > 0.2;
    assert_eq!([12_000, 24_000, 36_000].map(loud), [false, true, false]);
}

/// Un son qui se sert de tout.
fn heavy() -> SoundSettings {
    let mut sound = SoundSettings::default();
    for (rank, table) in [TableKind::Growl, TableKind::Formant, TableKind::Sync]
        .into_iter()
        .enumerate()
    {
        let warp = Warp::Fold;
        sound.sources[rank] = SourceKind::Table { table, warp };
        let rank = rank as u8;
        sound.set(Param::Source(rank, SourceParam::Voices), 7.0);
        sound.set(Param::Source(rank, SourceParam::Warp), 0.4);
        sound.set(Param::Source(rank, SourceParam::FmDepth), 1.0);
        sound.link(
            Motion::Lfo(rank),
            Param::Source(rank, SourceParam::Position),
            0.4,
        );
        sound.link(
            Motion::Envelope(1),
            Param::Source(rank, SourceParam::Warp),
            0.3,
        );
        sound.link(Motion::Lfo(3), Param::Source(rank, SourceParam::Pitch), 0.2);
    }
    sound.filters = [FilterKind::Low24, FilterKind::High24];
    for rank in 0..2 {
        sound.set(Param::Filter(rank, FilterParam::Drive), 0.3);
        sound.set(Param::Filter(rank, FilterParam::Cutoff), 800.0);
        sound.link(
            Motion::Envelope(2),
            Param::Filter(rank, FilterParam::Cutoff),
            2_000.0,
        );
    }
    sound.parallel = true;
    sound.set(Param::Global(GlobalParam::Sub), 0.4);
    sound.set(Param::Global(GlobalParam::Breath), 0.1);
    sound
}

#[test]
fn the_block_size_changes_nothing() {
    let notes = || {
        vec![
            note(100, 9_000, 50),
            note(1_333, 5_000, 57),
            note(7_777, 6_000, 62),
        ]
    };
    for play in [Play::Chords, Play::Mono, Play::Legato] {
        let render = |block: usize| {
            let (mut handle, mut processor) = create_engine(RATE);
            let mut sound = heavy();
            sound.play = play;
            sound.set(Param::Global(GlobalParam::Glide), 60.0);
            send(&mut handle, setup(prepared(sound), notes(), Vec::new()));
            handle.send(Command::Play).unwrap();
            let mut output = Vec::new();
            while output.len() < 20_000 {
                output.extend(run(&mut processor, block)[0].iter());
            }
            output
        };
        let (whole, small) = (render(512), render(37));
        assert!(peak(&whole) > 0.05);
        for (index, (a, b)) in whole.iter().zip(&small).enumerate() {
            assert!((a - b).abs() < 1.0e-4, "{play:?} {index} : {a} et {b}");
        }
    }
}

fn curves(lanes: &[(Param, &[(u64, f64)])]) -> Command {
    let lanes = lanes.iter().map(|(param, points)| {
        AutomationLane::new(daw_core::Param::Sound(*param), false, points.to_vec())
    });
    Command::SetAutomation {
        strip: Strip::Track(0),
        automation: Some(Box::new(Automation::new(lanes))),
    }
}

#[test]
fn a_curve_drives_the_sound_whatever_the_blocks() {
    let mut sound = plain(SourceKind::Wave(Shape::Saw));
    sound.filters[0] = FilterKind::Low24;
    let cutoff = Param::Filter(0, FilterParam::Cutoff);
    let pitch = Param::Global(GlobalParam::Pitch);
    let lanes = || curves(&[(cutoff, &[(10_000, 200.0), (20_000, 18_000.0)])]);
    let render = |block: usize| {
        let (mut handle, mut processor) = create_engine(RATE);
        let content = setup(prepared(sound.clone()), vec![note(0, 60_000, 57)], vec![]);
        send(&mut handle, content);
        send(&mut handle, vec![lanes(), Command::Play]);
        let mut output: Vec<f32> = Vec::new();
        while output.len() < 48_000 {
            output.extend(run(&mut processor, block)[0].iter());
        }
        output
    };
    let (whole, small) = (render(512), render(37));
    for (index, (a, b)) in whole.iter().zip(&small).enumerate() {
        assert!((a - b).abs() < 1.0e-4, "{index} : {a} et {b}");
    }
    let high = |samples: &[f32]| tone(samples, hertz(57.0) * 12.0);
    let (before, after) = (high(&whole[4_000..9_600]), high(&whole[30_000..40_000]));
    assert!(before < 1.0e-4 && after > 0.01, "{before} puis {after}");

    // L'export, où la mémoire des voix arrive après les courbes, donne la même hauteur.
    let mut commands = vec![curves(&[(pitch, &[(0, 12.0)])])];
    commands.extend(setup(prepared(sine()), vec![note(0, 24_000, 57)], vec![]));
    let [left, _] = export(commands);
    let found = tone(&left[4_000..20_000], hertz(69.0));
    let usual = tone(&play(sine(), 24_000, 69)[4_000..20_000], hertz(69.0));
    assert!((found - usual).abs() < 1.0e-3, "{found} au lieu de {usual}");
}

#[test]
fn a_curve_can_lengthen_the_last_note_and_gives_the_knob_back() {
    let release = envelope(0, EnvelopeParam::Release);
    let render = |lanes: Option<Command>| {
        let mut commands = setup(prepared(sine()), vec![note(0, 4_800, 69)], vec![]);
        commands.extend(lanes);
        export(commands)[0].len()
    };
    let long = curves(&[(release, &[(0, 1_000.0)])]);
    assert!(render(None) < 9_600);
    assert!(render(Some(long)) > 48_000);

    let level = Param::Global(GlobalParam::Level);
    let (mut handle, mut processor) = create_engine(RATE);
    let content = setup(prepared(sine()), vec![note(0, 480_000, 69)], vec![]);
    send(&mut handle, content);
    send(&mut handle, vec![curves(&[(level, &[(0, 0.0)])])]);
    handle.send(Command::Play).unwrap();
    run(&mut processor, 9_600);
    assert_eq!(peak(&run(&mut processor, 4_800)[0]), 0.0);
    let none = Command::SetAutomation {
        strip: Strip::Track(0),
        automation: None,
    };
    handle.send(none).unwrap();
    let back = run(&mut processor, 14_400);
    assert!(largest_step(&back[0]) < 0.1);
    let level = peak(&run(&mut processor, 4_800)[0]);
    let usual = peak(&play(sine(), 24_000, 69)[9_600..14_400]);
    assert!((level - usual).abs() < 1.0e-4, "{level} au lieu de {usual}");
}

fn send(handle: &mut EngineHandle, commands: Vec<Command>) {
    for command in commands {
        handle.send(command).unwrap();
    }
}

fn run(processor: &mut AudioProcessor, frames: usize) -> [Vec<f32>; 2] {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    assert_no_alloc(|| processor.process(&mut left, &mut right));
    [left, right]
}

fn change(sound: SoundSettings) -> (Command, Weak<Sound>) {
    let sound = prepared(sound);
    let watch = Arc::downgrade(&sound);
    let command = Command::SetSound {
        track: 0,
        sound: Some(sound),
    };
    (command, watch)
}

#[test]
fn changing_a_sound_never_clicks_and_gives_it_back() {
    let (mut handle, mut processor) = create_engine(RATE);
    let first = prepared(sine());
    let watch = Arc::downgrade(&first);
    let notes = vec![note(0, 400_000, 45)];
    send(&mut handle, setup(first, notes, Vec::new()));
    handle.send(Command::Play).unwrap();
    let mut output = run(&mut processor, 9_600)[0].clone();
    // Un réglage, une source, un filtre, puis un autre son encore, sans attendre.
    let mut watches = vec![watch];
    for step in 0..6 {
        let mut sound = sine();
        match step {
            0 => sound.set(source(SourceParam::Level), 0.3),
            1 => sound.sources[0] = SourceKind::Wave(Shape::Triangle),
            2 => sound.filters[0] = FilterKind::Low24,
            3 => sound.set(Param::Global(GlobalParam::Pan), -0.5),
            4 => sound.play = Play::Mono,
            _ => {}
        }
        let (command, watch) = change(sound);
        handle.send(command).unwrap();
        watches.push(watch);
        output.extend(run(&mut processor, if step == 1 { 64 } else { 9_600 })[0].iter());
        handle.collect_garbage();
    }
    // 110 Hz à 0,25 : pente d'au plus 0,0036 ; un fondu de 4 ms y ajoute 0,0013.
    let step = largest_step(&output[1_000..]);
    assert!(step < 0.006, "{step}");
    assert!(peak(&output[output.len() - 4_800..]) > 0.2);
    let kept = watches.iter().filter(|watch| watch.upgrade().is_some());
    assert_eq!(kept.count(), 1);
    // Sans son, le synthétiseur revient ; la mémoire des voix se rend aussi.
    handle
        .send(Command::SetSound {
            track: 0,
            sound: None,
        })
        .unwrap();
    run(&mut processor, 9_600);
    handle
        .send(Command::SetSoundPlayer {
            track: 0,
            player: None,
        })
        .unwrap();
    run(&mut processor, 9_600);
    handle.collect_garbage();
    assert!(watches.iter().all(|watch| watch.upgrade().is_none()));
}

#[test]
fn more_notes_than_voices_do_not_click() {
    let mut sound = sine();
    sound.set(envelope(0, EnvelopeParam::Attack), 5.0);
    let notes = (0..60).map(|index| note(index * 700, 90_000, 24 + (index % 12) as u8));
    let [output, _] = export(setup(prepared(sound), notes.collect(), Vec::new()));
    // 24 voix à 62 Hz au plus, dont 8 en train de se couper en 4 ms.
    let step = largest_step(&output);
    assert!(step < 24.0 * 0.25 * 0.0081 + 8.0 * 0.25 / 192.0, "{step}");
}

#[test]
fn one_voice_glides_and_comes_back() {
    let mut sound = sine();
    sound.play = Play::Legato;
    sound.set(Param::Global(GlobalParam::Glide), 50.0);
    // La seconde note, tenue dans la première, rend la main en finissant.
    let notes = vec![note(0, 72_000, 57), note(24_000, 24_000, 69)];
    let [output, _] = export(setup(prepared(sound.clone()), notes.clone(), Vec::new()));
    let hears = |from: usize, pitch: f32| tone(&output[from..from + 16_000], hertz(pitch)) > 0.24;
    assert!(hears(6_000, 57.0) && hears(30_000, 69.0) && hears(54_000, 57.0));
    // Au milieu du glissé, ni l'une ni l'autre : une octave en 50 ms.
    assert!(tone(&output[25_000..25_400], hertz(63.0)) > 0.2);
    assert!((peak(&output[1_000..70_000]) - 0.25).abs() < 0.01);
    assert!(largest_step(&output) < 0.016);
    // Jeu à une voix : chaque note relance le volume, sans claquer.
    sound.play = Play::Mono;
    sound.set(envelope(0, EnvelopeParam::Decay), 100.0);
    sound.set(envelope(0, EnvelopeParam::Sustain), 0.2);
    let [output, _] = export(setup(prepared(sound), notes, Vec::new()));
    assert!(peak(&output[20_000..23_000]) < 0.06);
    assert!(peak(&output[24_300..26_000]) > 0.2);
    assert!(largest_step(&output) < 0.03);
}

#[test]
fn live_notes_stop_when_released() {
    for play in [Play::Chords, Play::Mono] {
        let (mut handle, mut processor) = create_engine(RATE);
        let mut sound = sine();
        sound.play = play;
        send(&mut handle, setup(prepared(sound), Vec::new(), Vec::new()));
        run(&mut processor, 512);
        let live = |pitch, velocity: Option<f32>| match velocity {
            Some(velocity) => Command::PlayNote {
                track: 0,
                pitch,
                velocity,
            },
            None => Command::StopNote { track: 0, pitch },
        };
        handle.send(live(69, Some(1.0))).unwrap();
        handle.send(live(76, Some(1.0))).unwrap();
        run(&mut processor, 4_800);
        assert!(peak(&run(&mut processor, 4_800)[0]) > 0.2);
        handle.send(live(76, None)).unwrap();
        run(&mut processor, 4_800);
        let left = &run(&mut processor, 9_600)[0];
        assert!(tone(left, 440.0) > 0.2, "{play:?}");
        handle.send(live(69, None)).unwrap();
        run(&mut processor, 4_800);
        assert_eq!(peak(&run(&mut processor, 4_800)[0]), 0.0, "{play:?}");
    }
}

/// Hasard simple et reproductible.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 40) as f32 / (1_u64 << 24) as f32
    }

    fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[(self.roll() * choices.len() as f32) as usize]
    }
}

#[test]
fn no_setting_can_break_the_sound() {
    let mut dice = Dice(2_026);
    let clip = Arc::new(AudioClip::mono((0..9_000).map(|_| 0.5).collect()));
    let motions: Vec<_> = Motion::all().collect();
    let params: Vec<_> = Param::all().collect();
    let warps = [Warp::None, Warp::Sync, Warp::Fold, Warp::Bend];
    let filters = [
        FilterKind::Off,
        FilterKind::Low12,
        FilterKind::Low24,
        FilterKind::High12,
        FilterKind::High24,
        FilterKind::Band,
        FilterKind::Notch,
    ];
    for round in 0..150 {
        let mut sound = SoundSettings::default();
        for source in &mut sound.sources {
            *source = match (dice.roll() * 7.0) as u8 {
                0 => SourceKind::Wave(dice.pick(&[Shape::Saw, Shape::Pulse, Shape::HalfSine])),
                1 => SourceKind::Table {
                    table: dice.pick(&TableKind::ALL),
                    warp: dice.pick(&warps),
                },
                2 => SourceKind::Fm {
                    algorithm: (dice.roll() * 8.0) as u8,
                },
                3 => SourceKind::String,
                4 => SourceKind::Sample {
                    grains: dice.roll() < 0.5,
                    looped: dice.roll() < 0.5,
                    root: 60,
                },
                5 => SourceKind::Noise,
                _ => SourceKind::Off,
            };
        }
        sound.filters = [dice.pick(&filters), dice.pick(&filters)];
        sound.parallel = dice.roll() < 0.5;
        sound.play = dice.pick(&[Play::Chords, Play::Mono, Play::Legato]);
        for param in &params {
            let spec = param.spec();
            sound.set(*param, spec.value(dice.roll()));
        }
        sound.set(envelope(0, EnvelopeParam::Attack), 5.0);
        sound.set(envelope(0, EnvelopeParam::Delay), 0.0);
        sound.set(envelope(0, EnvelopeParam::Release), 50.0);
        for _ in 0..20 {
            sound.links.push(Link {
                from: dice.pick(&motions),
                via: (dice.roll() < 0.3).then(|| dice.pick(&motions)),
                to: dice.pick(&params),
                amount: dice.roll() * 2.0 - 1.0,
            });
        }
        let clips = std::array::from_fn(|_| Some(Arc::clone(&clip)));
        let ready = Arc::new(Sound::new(sound.clone(), clips));
        let (mut handle, mut processor) = create_engine(RATE);
        let notes = (0..8).map(|index| note(index * 700, 3_000, (index * 18) as u8));
        send(&mut handle, setup(ready, notes.collect(), Vec::new()));
        handle.send(Command::Play).unwrap();
        for _ in 0..16 {
            for side in run(&mut processor, 512) {
                let peak = peak(&side);
                assert!(
                    peak.is_finite() && peak < 200.0,
                    "{round} : {peak} {sound:?}"
                );
            }
        }
    }
}

/// Part du temps réel prise par le rendu. Le plus rapide de trois : un autre programme ne
/// peut que le ralentir.
fn measure(setup: impl Fn() -> Vec<Command>) -> f64 {
    let once = || {
        let setup = setup();
        let start = std::time::Instant::now();
        let [left, _] = export(setup);
        assert!(peak(&left) > 0.01);
        start.elapsed().as_secs_f64() / (left.len() as f64 / f64::from(RATE))
    };
    (0..3).map(|_| once()).fold(f64::INFINITY, f64::min)
}

#[test]
fn sixteen_notes_of_a_heavy_sound_leave_room_for_the_rest() {
    let notes = (0..16).map(|index| note(0, 96_000, 40 + index));
    let notes: Vec<_> = notes.collect();
    let sound = || setup(prepared(heavy()), notes.clone(), Vec::new());
    let alone = measure(sound);
    println!("seul : {:.1} %", alone * 100.0);
    // Un vrai projet à côté : 40 pistes de son, chacune égalisée et compressée.
    let clip = (0..96_000).map(|i| (TAU * 220.0 * i as f32 / RATE as f32).sin() * 0.05);
    let clip = Arc::new(AudioClip::mono(clip.collect()));
    let mut effects = EffectSettings::default();
    (effects.eq.enabled, effects.compressor.enabled) = (true, true);
    let whole = || {
        let mut commands = sound();
        for track in 1..=40 {
            commands.extend([
                Command::SetEffects {
                    strip: Strip::Track(track),
                    effects,
                },
                Command::SetPlaylist {
                    track,
                    playlist: Some(Arc::new(Playlist::single(Arc::clone(&clip), 0))),
                },
            ]);
        }
        commands
    };
    let load = measure(whole);
    println!("avec 40 pistes : {:.1} %", load * 100.0);
    assert!(load < 0.8, "{load}");
}

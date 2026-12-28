//! Comportement du moteur vu de l'extérieur. Chaque appel à `process` est exécuté
//! sous `assert_no_alloc` : la moindre allocation ou libération avorte le test.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::{
    AudioClip, AudioProcessor, Command, EngineHandle, Playlist, Preview, Signature, TempoMap,
    TempoMark, create_engine, render_offline,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
/// Plus long que le fondu de 5 ms (240 échantillons) et que les lissages de 10 ms.
const SETTLE: usize = 9_600;

fn engine() -> (EngineHandle, AudioProcessor) {
    create_engine(SAMPLE_RATE)
}

fn render(processor: &mut AudioProcessor, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    assert_no_alloc(|| processor.process(&mut left, &mut right));
    (left, right)
}

fn constant(value: f32, frames: usize) -> Arc<AudioClip> {
    Arc::new(AudioClip::mono(vec![value; frames]))
}

fn set_clip(handle: &mut EngineHandle, track: usize, clip: Arc<AudioClip>) {
    handle
        .send(Command::SetPlaylist {
            track,
            playlist: Some(Arc::new(Playlist::single(clip, 0))),
        })
        .unwrap();
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn silent_until_play_then_reproduces_the_clip() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 100_000));
    assert!(render(&mut processor, 512).0.iter().all(|s| *s == 0.0));

    handle.send(Command::Play).unwrap();
    let (left, right) = render(&mut processor, SETTLE);
    assert!(largest_step(&left) < 0.01, "fondu d'entrée sans clic");
    assert!((left[SETTLE - 1] - 0.5).abs() < 1.0e-4);
    assert!((right[SETTLE - 1] - 0.5).abs() < 1.0e-4);
    assert_eq!(handle.transport().playhead, SETTLE as u64);
}

#[test]
fn pause_fades_out_and_holds_the_playhead() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 100_000));
    handle.send(Command::Play).unwrap();
    render(&mut processor, SETTLE);

    handle.send(Command::Pause).unwrap();
    let (left, _) = render(&mut processor, 1_024);
    assert!(largest_step(&left) < 0.01);
    assert_eq!(left[1_023], 0.0);
    let paused_at = handle.transport().playhead;
    render(&mut processor, 1_024);
    assert_eq!(handle.transport().playhead, paused_at);
    assert!(!handle.transport().playing);
}

#[test]
fn seek_while_playing_does_not_click() {
    let (mut handle, mut processor) = engine();
    let mut samples = vec![0.5; 50_000];
    samples.resize(100_000, -0.5);
    set_clip(&mut handle, 0, Arc::new(AudioClip::mono(samples)));
    handle.send(Command::Play).unwrap();
    render(&mut processor, SETTLE);

    handle.send(Command::Seek(60_000)).unwrap();
    let (left, _) = render(&mut processor, 2_048);
    assert!(largest_step(&left) < 0.01);
    assert!((left[2_047] + 0.5).abs() < 1.0e-4);
    let transport = handle.transport();
    assert!(transport.playing && transport.playhead > 60_000);
}

#[test]
fn stops_at_the_end_and_restarts_from_zero() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 1_000));
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 2_000);
    assert!(left[1_000..].iter().all(|s| *s == 0.0));
    let transport = handle.transport();
    assert!(!transport.playing);
    assert_eq!(transport.playhead, 1_000);

    handle.send(Command::Play).unwrap();
    render(&mut processor, 256);
    assert_eq!(handle.transport().playhead, 256);
}

#[test]
fn play_without_content_does_nothing() {
    let (mut handle, mut processor) = engine();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 256);
    assert!(!handle.transport().playing);
}

#[test]
fn tracks_are_summed_with_gain_pan_and_mute() {
    let (mut handle, mut processor) = engine();
    for (track, value) in [(0, 0.4), (1, 0.2), (2, 0.9)] {
        set_clip(&mut handle, track, constant(value, 100_000));
    }
    for command in [
        Command::SetTrackGain {
            track: 0,
            gain: 0.5,
        },
        Command::SetTrackPan {
            track: 1,
            pan: -1.0,
        },
        Command::SetTrackMute {
            track: 2,
            muted: true,
        },
        Command::Play,
    ] {
        handle.send(command).unwrap();
    }
    let (left, right) = render(&mut processor, SETTLE);
    assert!((left[SETTLE - 1] - 0.4).abs() < 1.0e-3);
    assert!((right[SETTLE - 1] - 0.2).abs() < 1.0e-3);
}

#[test]
fn solo_silences_other_tracks_but_not_mute() {
    let (mut handle, mut processor) = engine();
    for (track, value) in [(0, 0.1), (1, 0.2), (2, 0.4)] {
        set_clip(&mut handle, track, constant(value, 1_000_000));
    }
    handle.send(Command::Play).unwrap();
    let mut level_after = |command: Command| {
        handle.send(command).unwrap();
        render(&mut processor, SETTLE).0[SETTLE - 1]
    };
    let solo = |track, soloed| Command::SetTrackSolo { track, soloed };
    let mute = |track, muted| Command::SetTrackMute { track, muted };
    let close = |level: f32, expected: f32| assert!((level - expected).abs() < 1.0e-3, "{level}");
    close(level_after(solo(0, true)), 0.1);
    close(level_after(solo(1, true)), 0.3);
    close(level_after(mute(1, true)), 0.1);
    close(level_after(solo(0, false)), 0.0);
    close(level_after(solo(1, false)), 0.5);
}

#[test]
fn each_track_has_its_own_meter() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 100_000));
    set_clip(&mut handle, 15, constant(0.25, 100_000));
    handle
        .send(Command::SetTrackPan {
            track: 15,
            pan: 1.0,
        })
        .unwrap();
    handle.set_master_gain(0.5);
    handle.send(Command::Play).unwrap();
    render(&mut processor, SETTLE);
    handle.drain_meters();
    render(&mut processor, SETTLE);
    let meters = handle.drain_meters();
    let close = |peak: [f32; 2], expected: [f32; 2]| {
        assert!(
            (peak[0] - expected[0]).abs() < 1.0e-3 && (peak[1] - expected[1]).abs() < 1.0e-3,
            "{peak:?}"
        );
    };
    close(meters.tracks[0], [0.5, 0.5]);
    close(meters.tracks[15], [0.0, 0.25]);
    close(meters.tracks[1], [0.0, 0.0]);
    close(meters.master, [0.25, 0.375]);
}

#[test]
fn clips_start_at_their_timeline_position() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.0, 10_000));
    handle
        .send(Command::SetPlaylist {
            track: 1,
            playlist: Some(Arc::new(Playlist::single(constant(0.5, 1_000), 5_000))),
        })
        .unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 8_000);
    assert_eq!(left[4_999], 0.0);
    assert!((left[5_000] - 0.5).abs() < 1.0e-4);
    assert!((left[5_999] - 0.5).abs() < 1.0e-4);
    assert_eq!(left[6_000], 0.0);
}

#[test]
fn master_gain_is_smoothed() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(1.0, 100_000));
    handle.send(Command::Play).unwrap();
    render(&mut processor, SETTLE);
    handle.set_master_gain(0.0);
    let (left, _) = render(&mut processor, SETTLE);
    assert!(largest_step(&left) < 0.01);
    assert_eq!(left[SETTLE - 1], 0.0);
}

#[test]
fn meters_report_peaks_even_when_the_queue_overflowed() {
    let (mut handle, mut processor) = engine();
    // Une seule crête, tardive, après des secondes sans lecture côté UI.
    let mut samples = vec![0.1; 480_000];
    samples[400_000] = -1.5;
    set_clip(&mut handle, 0, Arc::new(AudioClip::mono(samples)));
    handle.send(Command::Play).unwrap();
    render(&mut processor, 410_000);
    assert!(handle.drain_meters().master[0] < 0.2, "file pleine");
    render(&mut processor, 1_024);
    assert!((handle.drain_meters().master[0] - 1.5).abs() < 1.0e-3);
}

#[test]
fn invalid_samples_never_reach_the_output() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(f32::NAN, 10_000));
    handle.send(Command::Play).unwrap();
    assert!(render(&mut processor, 1_024).0.iter().all(|s| *s == 0.0));
}

#[test]
fn replaced_clips_are_freed_by_the_control_thread() {
    let (mut handle, mut processor) = engine();
    let first = constant(0.5, 100_000);
    let weak = Arc::downgrade(&first);
    set_clip(&mut handle, 0, first);
    handle.send(Command::Play).unwrap();
    render(&mut processor, SETTLE);

    set_clip(&mut handle, 0, constant(0.1, 100_000));
    render(&mut processor, 1_024);
    assert!(weak.upgrade().is_some(), "rendu, mais pas encore détruit");
    handle.collect_garbage();
    assert!(weak.upgrade().is_none());
}

#[test]
fn unknown_track_returns_its_clip_and_full_garbage_blocks_nothing() {
    let (mut handle, mut processor) = engine();
    let clip = constant(0.5, 10);
    for _ in 0..600 {
        set_clip(&mut handle, daw_core::MAX_TRACKS, Arc::clone(&clip));
    }
    render(&mut processor, 2_048);
    assert_eq!(
        Arc::strong_count(&clip),
        601,
        "rien n'est libéré par l'audio"
    );
    // La file de retour en contient 256 : le reste attend que l'UI la vide.
    for remaining in [345, 89, 1] {
        handle.collect_garbage();
        assert_eq!(Arc::strong_count(&clip), remaining);
        render(&mut processor, 256);
    }
}

#[test]
fn control_and_audio_threads_run_concurrently() {
    let (mut handle, mut processor) = engine();
    let audio = std::thread::spawn(move || {
        let (mut left, mut right) = (vec![0.0; 480], vec![0.0; 480]);
        for _ in 0..5_000 {
            assert_no_alloc(|| processor.process(&mut left, &mut right));
            assert!(left.iter().chain(&right).all(|s| s.abs() <= 1.0));
        }
    });
    let mut step = 0_u64;
    while !audio.is_finished() {
        step += 1;
        handle.set_master_gain((step % 10) as f32 / 10.0);
        // Une file momentanément pleine est normale ici : on martèle le moteur.
        let _ = handle.send(match step % 5 {
            0 => Command::Play,
            1 => Command::Seek(step % 5_000),
            2 => Command::Pause,
            3 => Command::SetLoop(Some(step % 4_000..4_500)),
            _ => Command::SetPlaylist {
                track: 0,
                playlist: Some(Arc::new(Playlist::single(constant(0.5, 5_000), 0))),
            },
        });
        handle.drain_meters();
    }
    audio.join().unwrap();
}

#[test]
fn offline_render_is_exact_and_complete() {
    let ramp: Vec<f32> = (0..5_000).map(|i| i as f32 / 10_000.0 + 0.1).collect();
    let clip = Arc::new(AudioClip::mono(ramp.clone()));
    let setup = [
        Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(Playlist::single(clip, 0))),
        },
        Command::SetTrackGain {
            track: 0,
            gain: 0.5,
        },
    ];
    let mut output = Vec::new();
    render_offline(SAMPLE_RATE, setup, 2.0, |left, right| {
        assert_eq!(left, right);
        output.extend_from_slice(left);
        Ok::<(), std::io::Error>(())
    })
    .unwrap();
    // Ni fondu de départ, ni lissage : les gains 0,5 et 2 se compensent.
    assert_eq!(output, ramp);
}

#[test]
fn a_loop_repeats_exactly_and_without_clicks() {
    let (mut handle, mut processor) = engine();
    // Sinus dont la phase ne retombe pas juste : une coupe nette s'entendrait.
    let wave = |frame: usize| (frame as f32 * 0.02).sin() * 0.5;
    let clip = Arc::new(AudioClip::mono((0..100_000).map(wave).collect()));
    set_clip(&mut handle, 0, clip);
    let (start, end) = (10_000, 17_777);
    handle
        .send(Command::SetLoop(Some(start as u64..end as u64)))
        .unwrap();
    handle.send(Command::Seek(start as u64)).unwrap();
    handle.send(Command::Play).unwrap();

    let length = end - start;
    // Tailles de tampon quelconques : le raccord tombe partout dans les blocs.
    let mut output = Vec::new();
    while output.len() < length * 50 {
        output.extend(render(&mut processor, 333).0);
    }
    let settled = &output[SETTLE..];
    // Pente du sinus : 0,01 ; le raccord en ajoute au plus 1/240.
    assert!(largest_step(settled) < 0.016, "{}", largest_step(settled));
    for turn in 2..50 {
        let begin = turn * length;
        // Le début est intact, sans fondu, au dernier tour comme au premier.
        for frame in 0..length - 240 {
            assert!((output[begin + frame] - wave(start + frame)).abs() < 1.0e-4);
        }
    }
    let expected = start + output.len() % length;
    assert_eq!(handle.transport().playhead, expected as u64);
}

#[test]
fn a_loop_can_start_at_zero_and_outlast_the_content() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 1_000));
    handle.send(Command::SetLoop(Some(0..3_000))).unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 30_000);
    assert_eq!((left[2_999], left[3_999], left[4_000]), (0.0, 0.5, 0.0));
    assert_eq!(left[27_000], 0.5, "attaque intacte au dixième tour");
    assert!(handle.transport().playing);

    // Boucle retirée au-delà du contenu : la lecture s'arrête.
    render(&mut processor, 2_000);
    handle.send(Command::SetLoop(None)).unwrap();
    render(&mut processor, 256);
    let transport = handle.transport();
    assert_eq!((transport.playing, transport.playhead), (false, 1_000));
}

#[test]
fn playing_after_the_loop_goes_on_and_tiny_loops_are_ignored() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 50_000));
    handle.send(Command::SetLoop(Some(100..1_000))).unwrap();
    handle.send(Command::Seek(1_000)).unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 5_000);
    assert_eq!(handle.transport().playhead, 6_000);

    #[allow(clippy::reversed_empty_ranges)]
    for range in [20_000..20_010, 30_000..20_000] {
        handle.send(Command::SetLoop(Some(range))).unwrap();
    }
    render(&mut processor, 20_000);
    assert_eq!(handle.transport().playhead, 26_000);
}

/// Positions où un son commence après au moins 1000 échantillons de silence.
fn onsets(samples: &[f32]) -> Vec<usize> {
    let mut silent = 1_000;
    let mut found = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        if sample.abs() > 1.0e-6 {
            if silent >= 1_000 {
                found.push(index);
            }
            silent = 0;
        } else {
            silent += 1;
        }
    }
    found
}

#[test]
fn the_metronome_never_drifts() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.0, 10_000_000));
    let tempo = Arc::new(TempoMap::constant(133.7));
    handle.send(Command::SetTempo(tempo)).unwrap();
    handle.set_metronome(true);
    // Le volume général ne touche pas le clic.
    handle.set_master_gain(0.0);
    handle.send(Command::Play).unwrap();
    let (left, right) = render(&mut processor, SAMPLE_RATE as usize * 60);
    assert_eq!(left, right);
    let beats = onsets(&left);
    assert_eq!(beats.len(), 134);
    for (beat, onset) in beats.iter().enumerate() {
        let expected = (beat as f64 * 60.0 * 48_000.0 / f64::from(133.7_f32)).round() as usize;
        // Le sinus part de zéro : premier échantillon non nul juste après.
        assert_eq!(*onset, expected + 1, "temps {beat}");
    }

    handle.set_metronome(false);
    render(&mut processor, SETTLE);
    assert!(render(&mut processor, 48_000).0.iter().all(|s| *s == 0.0));
}

#[test]
fn the_metronome_follows_tempo_and_signature_changes() {
    let (mut handle, mut processor) = engine();
    let mark = |position, tempo, signature| TempoMark {
        position,
        tempo,
        signature,
    };
    let signature = Signature { beats: 3, unit: 8 };
    let marks = [
        // Au milieu d'un temps, puis en début de mesure.
        mark(2.5, Some(60.0), None),
        mark(4.0, None, Some(signature)),
    ];
    let map = Arc::new(TempoMap::new(120.0, Signature::default(), &marks));
    handle.send(Command::SetTempo(map)).unwrap();
    handle.set_metronome(true);
    handle.send(Command::SetLoop(Some(0..48_000 * 60))).unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 48_000 * 5);
    let expected = [0.0, 0.5, 1.0, 1.75, 2.75, 3.25, 3.75, 4.25, 4.75];
    let expected = expected.map(|seconds| (seconds * 48_000.0) as usize + 1);
    assert_eq!(onsets(&left), expected);
    // Le premier est pris dans le fondu du départ.
    for (index, onset) in expected.iter().enumerate().skip(1) {
        let is_bar = [0, 4, 7].contains(&index);
        assert_eq!(left[*onset] > left[expected[1]] * 1.4, is_bar, "{index}");
    }
    assert_eq!(handle.transport().tempo, 60.0);

    // Le décompte bat au tempo et à la mesure du départ.
    handle.send(Command::Pause).unwrap();
    render(&mut processor, SETTLE);
    handle.send(Command::Seek(48_000 * 11 / 4)).unwrap();
    handle.send(Command::CountIn(3)).unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 48_000 * 2);
    let expected = [0, 24_000, 48_000, 72_000].map(|frame| frame + 1);
    assert_eq!(onsets(&left), expected);
}

#[test]
fn the_metronome_follows_a_loop_even_without_tracks() {
    let (mut handle, mut processor) = engine();
    handle.set_metronome(true);
    // Une mesure à 120 BPM : 4 temps de 24000 échantillons.
    handle
        .send(Command::SetLoop(Some(96_000..192_000)))
        .unwrap();
    handle.send(Command::Seek(96_000)).unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 96_000 * 3);
    let expected: Vec<usize> = (0..12).map(|beat| beat * 24_000 + 1).collect();
    assert_eq!(onsets(&left), expected);
    // Premier temps plus aigu : il monte plus vite.
    assert!(left[96_001] > left[120_001] * 1.4);
}

#[test]
fn a_count_in_beats_four_times_then_starts_in_place() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.5, 200_000));
    render(&mut processor, 64);
    // Au deuxième temps d'une mesure, métronome coupé.
    handle.send(Command::Seek(24_000)).unwrap();
    handle.send(Command::SetRecording(true)).unwrap();
    handle.send(Command::CountIn(4)).unwrap();
    handle.send(Command::Play).unwrap();
    let (left, _) = render(&mut processor, 95_000);
    let expected: Vec<usize> = (0..4).map(|beat| beat * 24_000 + 1).collect();
    assert_eq!(onsets(&left), expected);
    // Le premier temps de la mesure est le quatrième battu, plus aigu.
    assert!(left[72_001] > left[1] * 1.4);
    assert_eq!(processor.playing_position(), None);
    let transport = handle.transport();
    assert_eq!((transport.playhead, transport.counting), (24_000, 1_000));
    assert!(transport.playing);

    let (left, _) = render(&mut processor, 25_000);
    assert!(left[..1_000].iter().all(|sample| *sample == 0.0));
    assert!((left[2_000] - 0.5).abs() < 1.0e-3);
    assert_eq!(processor.playing_position(), Some(48_000));
    assert_eq!(handle.transport().counting, 0);

    // Arrêter en plein décompte l'annule.
    handle.send(Command::Pause).unwrap();
    render(&mut processor, SETTLE);
    handle.send(Command::CountIn(4)).unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 1_000);
    handle.send(Command::Pause).unwrap();
    assert_eq!(render(&mut processor, 1_000).0, [0.0; 1_000]);
    handle.send(Command::Play).unwrap();
    render(&mut processor, 1_000);
    assert!(processor.playing_position().is_some());
}

#[test]
fn recording_rolls_past_the_content_and_around_the_loop() {
    let (mut handle, mut processor) = engine();
    // Même sans aucun contenu.
    handle.send(Command::SetRecording(true)).unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 1_000);
    assert_eq!(processor.playing_position(), Some(1_000));

    set_clip(&mut handle, 0, constant(0.5, 2_000));
    render(&mut processor, 50_000);
    let playhead = handle.transport().playhead;
    assert!(playhead > 50_000, "{playhead}");
    // Une boucle déjà dépassée ne ramène pas en arrière.
    handle.send(Command::SetLoop(Some(0..5_000))).unwrap();
    render(&mut processor, 1_000);
    assert_eq!(handle.transport().playhead, playhead + 1_000);
    let range = playhead..playhead + 10_000;
    handle.send(Command::SetLoop(Some(range))).unwrap();
    render(&mut processor, 32_000);
    assert_eq!(processor.playing_position(), Some(playhead + 3_000));
    let playhead = handle.transport().playhead;
    handle.send(Command::SetLoop(None)).unwrap();

    handle.send(Command::Pause).unwrap();
    handle.send(Command::SetRecording(false)).unwrap();
    render(&mut processor, 1_000);
    assert_eq!(processor.playing_position(), None);
    assert!(handle.transport().playhead >= playhead);
    handle.send(Command::Play).unwrap();
    render(&mut processor, 256);
    assert_eq!(handle.transport().playhead, 256, "repart du début");
}

/// L'ouverture de la sortie le déplace plusieurs fois sur la pile du thread principal.
#[test]
fn the_processor_stays_small_on_the_stack() {
    let size = size_of::<AudioProcessor>();
    assert!(size < 16_384, "{size} octets");
}

fn listen(handle: &mut EngineHandle, clip: &Arc<AudioClip>, quarters: Option<f64>) {
    let clip = Arc::clone(clip);
    let preview = Some(Preview { clip, quarters });
    handle.send(Command::SetPreview(preview)).unwrap();
}

#[test]
fn a_sound_is_heard_without_playing_or_moving_the_project() {
    let (mut handle, mut processor) = engine();
    let sound = constant(0.5, 20_000);
    listen(&mut handle, &sound, None);
    let (left, _) = render(&mut processor, 10_000);
    assert!(left.iter().all(|sample| (sample - 0.5).abs() < 1.0e-6));
    let transport = handle.transport();
    assert_eq!((transport.playhead, transport.end), (0, 0));

    // Le remplacer passe par un fondu, et rend l'ancien.
    let next = constant(-0.5, 20_000);
    listen(&mut handle, &next, None);
    let (left, _) = render(&mut processor, 1_000);
    assert!(
        left[..240]
            .windows(2)
            .all(|pair| (pair[1] - pair[0]).abs() < 0.01)
    );
    assert_eq!(left[999], -0.5);
    handle.collect_garbage();
    assert_eq!(Arc::strong_count(&sound), 1);

    handle.send(Command::SetPreview(None)).unwrap();
    let (left, _) = render(&mut processor, 1_000);
    assert!(largest_step(&left) < 0.01 && left[999] == 0.0);
    handle.collect_garbage();
    assert_eq!(Arc::strong_count(&next), 1);

    // Fini de lui-même, il est rendu au suivant.
    listen(&mut handle, &sound, None);
    render(&mut processor, 30_000);
    handle.send(Command::SetPreview(None)).unwrap();
    render(&mut processor, 128);
    handle.collect_garbage();
    assert_eq!(Arc::strong_count(&sound), 1);
}

/// Choisie n'importe quand, une boucle tombe en mesure, y compris quand la région répétée
/// du projet ramène la lecture en arrière.
#[test]
fn a_loop_is_heard_in_time_with_the_project() {
    let (mut handle, mut processor) = engine();
    set_clip(&mut handle, 0, constant(0.0, 1_000_000));
    // À 120, une mesure dure 96 000 échantillons.
    handle
        .send(Command::SetLoop(Some(96_000..240_000)))
        .unwrap();
    handle.send(Command::Play).unwrap();
    render(&mut processor, 31_234);
    let bar: Vec<f32> = (0..96_000).map(|frame| frame as f32 / 192_000.0).collect();
    let bar = Arc::new(AudioClip::mono(bar));
    listen(&mut handle, &bar, Some(4.0));
    let mut position = 31_234_u64;
    for _ in 0..500 {
        let (left, _) = render(&mut processor, 1_000);
        position += 1_000;
        if position > 240_000 {
            position -= 144_000;
        }
        let inside = (position - 1) % 96_000;
        // Hors des raccords.
        if inside > 500 && position > 33_000 {
            let expected = inside as f32 / 192_000.0;
            let heard = left[999];
            assert!(
                (heard - expected).abs() < 1.0e-4,
                "{position} : {heard} {expected}"
            );
        }
    }
}

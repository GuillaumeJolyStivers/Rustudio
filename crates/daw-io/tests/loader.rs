use std::f32::consts::TAU;
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use daw_core::AudioClip;
use daw_io::{LoadError, Shape, TunedNote, Tuning, load_excerpt, load_shaped};

/// Charge, et vérifie que l'observateur a vu exactement tout l'audio.
fn load_clip(path: &Path, rate: u32) -> Result<AudioClip, LoadError> {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let clip = daw_io::load_clip(path, rate, &mut |new_left, new_right| {
        left.extend_from_slice(new_left);
        right.extend_from_slice(new_right);
        ControlFlow::Continue(())
    })?;
    let (clip_left, clip_right) = everything(&clip);
    assert!(left == clip_left && right == clip_right);
    Ok(clip)
}

fn everything(clip: &AudioClip) -> (Vec<f32>, Vec<f32>) {
    match clip.samples() {
        Some((left, right)) => (left.to_vec(), right.to_vec()),
        None => clip.read_disk(0..clip.frames()).unwrap().unwrap(),
    }
}

/// Fichier temporaire supprimé à la fin du test.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("rustudio-{}-{name}", std::process::id()));
        fs::write(&path, bytes).unwrap();
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// WAV PCM 16 bits.
fn wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_size = samples.len() as u32 * 2;
    let block = channels * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    bytes
}

fn sine(frame: usize, sample_rate: u32) -> f32 {
    0.5 * (TAU * 440.0 * frame as f32 / sample_rate as f32).sin()
}

#[test]
fn stereo_wav_is_decoded_exactly() {
    let samples: Vec<i16> = (0..2_000)
        .flat_map(|i| [i as i16, -(i as i16) * 2])
        .collect();
    let file = TempFile::new("stereo.wav", &wav(48_000, 2, &samples));
    let clip = load_clip(&file.0, 48_000).unwrap();
    assert_eq!(clip.frames(), 2_000);
    for i in 0..2_000 {
        assert_eq!(clip.samples().unwrap().0[i], i as f32 / 32_768.0);
        assert_eq!(clip.samples().unwrap().1[i], -(i as f32) * 2.0 / 32_768.0);
    }
}

#[test]
fn resampling_keeps_duration_level_and_alignment() {
    let samples: Vec<i16> = (0..44_100)
        .map(|i| (sine(i, 44_100) * 32_767.0) as i16)
        .collect();
    let file = TempFile::new("mono.wav", &wav(44_100, 1, &samples));
    let clip = load_clip(&file.0, 48_000).unwrap();
    assert!(clip.frames().abs_diff(48_000) <= 1, "{}", clip.frames());
    let error = (1_000..47_000)
        .map(|i| (clip.samples().unwrap().0[i] - sine(i, 48_000)).abs())
        .fold(0.0, f32::max);
    assert!(error < 1.0e-3, "écart maximal {error}");
    assert_eq!(clip.samples().unwrap().0, clip.samples().unwrap().1);
}

#[test]
fn bad_inputs_are_reported() {
    let missing = load_clip(&PathBuf::from("absent.wav"), 48_000);
    assert!(matches!(missing, Err(LoadError::Open(_))));

    let text = TempFile::new("text.mp3", "pas de l'audio ".repeat(500).as_bytes());
    assert!(load_clip(&text.0, 48_000).is_err());

    let empty = TempFile::new("empty.wav", &wav(48_000, 2, &[]));
    assert!(matches!(
        load_clip(&empty.0, 48_000),
        Err(LoadError::NoAudio)
    ));
}

#[test]
fn a_long_wav_stays_in_place() {
    // Trois canaux : le dernier est ignoré.
    let frames = 48_000 * 31;
    let samples: Vec<i16> = (0..frames)
        .flat_map(|i| [i as i16, (i / 7) as i16, 99])
        .collect();
    let file = TempFile::new("long.wav", &wav(48_000, 3, &samples));
    let clip = load_clip(&file.0, 48_000).unwrap();
    assert!(clip.samples().is_none());
    assert_eq!(clip.frames(), frames);
    let (left, right) = everything(&clip);
    for i in 0..frames {
        assert_eq!(left[i], f32::from(i as i16) / 32_768.0);
        assert_eq!(right[i], f32::from((i / 7) as i16) / 32_768.0);
    }
}

#[test]
fn a_long_file_at_another_rate_goes_through_the_cache() {
    let samples: Vec<i16> = (0..44_100 * 40)
        .map(|i| (sine(i % 44_100, 44_100) * 32_767.0) as i16)
        .collect();
    let file = TempFile::new("long44.wav", &wav(44_100, 1, &samples));
    let clip = load_clip(&file.0, 48_000).unwrap();
    assert!(clip.samples().is_none());
    assert_eq!(clip.frames(), 48_000 * 40);
    let (left, right) = everything(&clip);
    let error = (1_000..48_000 * 40 - 1_000)
        .map(|i| (left[i] - sine(i % 48_000, 48_000)).abs())
        .fold(0.0, f32::max);
    assert!(error < 1.0e-3, "écart maximal {error}");
    assert_eq!(left, right);
    // Rien ne reste sur le disque une fois le clip libéré.
    drop(clip);
    let prefix = format!("rustudio-{}-", std::process::id());
    let left_over = || {
        fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .find(|name| name.starts_with(&prefix) && name.ends_with(".cache"))
    };
    // Un essai voisin, dans ce même programme, peut avoir le sien pour un instant.
    for _ in 0..200 {
        if left_over().is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(left_over(), None);
}

#[test]
fn loading_can_be_abandoned() {
    for rate in [48_000, 44_100] {
        let name = format!("abandon{rate}.wav");
        let file = TempFile::new(&name, &wav(rate, 1, &vec![5; 48_000 * 40]));
        let mut calls = 0;
        let result = daw_io::load_clip(&file.0, 48_000, &mut |_, _| {
            calls += 1;
            ControlFlow::Break(())
        });
        assert!(matches!(result, Err(LoadError::Cancelled)));
        assert_eq!(calls, 1);
    }
}

#[test]
fn a_file_is_loaded_longer_and_higher() {
    let samples: Vec<i16> = (0..44_100)
        .flat_map(|frame| {
            let phase = f64::from(frame) * 300.0 * std::f64::consts::TAU / 44_100.0;
            let sample = (phase.sin() * 16_000.0) as i16;
            [sample, -sample]
        })
        .collect();
    let file = TempFile::new("etire.wav", &wav(44_100, 2, &samples));
    let reversed = load_shaped(
        &file.0,
        44_100,
        Shape::default().reversed(true),
        &mut |_, _| ControlFlow::Continue(()),
    )
    .unwrap();
    let (left, right) = reversed.samples().unwrap();
    assert_eq!(left.len(), 44_100);
    for (frame, pair) in samples.as_chunks::<2>().0.iter().rev().enumerate() {
        assert!((left[frame] - f32::from(pair[0]) / 32_768.0).abs() < 1.0e-4);
        assert!((right[frame] - f32::from(pair[1]) / 32_768.0).abs() < 1.0e-4);
    }
    for (stretch, semitones, pitch) in [(1.5, 0.0, 300.0), (1.0, 12.0, 600.0), (0.8, -5.0, 224.7)] {
        let shape = Shape::new(stretch, semitones);
        let clip = load_shaped(&file.0, 48_000, shape.clone(), &mut |_, _| {
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(clip.frames(), (48_000.0 * stretch).round() as usize);
        let (left, right) = clip.samples().unwrap();
        let middle = &left[8_000..left.len() - 8_000];
        let rises = middle.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
        let heard = rises.count() as f64 * 48_000.0 / middle.len() as f64;
        assert!((heard - pitch).abs() < 4.0, "{shape:?} : {heard} Hz");
        let peak = middle.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!((peak - 0.488).abs() < 0.04, "{shape:?} : crête de {peak}");
        let apart = left.iter().zip(right).map(|(a, b)| (a + b).abs());
        assert!(apart.fold(0.0, f32::max) < 1.0e-3);
    }
}

#[test]
fn a_corrected_note_leaves_the_rest_of_the_file_alone() {
    // 40 s en mono : le résultat va sur le disque.
    let samples: Vec<i16> = (0..40 * 48_000)
        .map(|frame| {
            let turn = f64::from(frame) * 220.0 / 48_000.0 % 1.0;
            let wave = (1..6).map(|rank| (std::f64::consts::TAU * turn * f64::from(rank)).sin());
            (wave.sum::<f64>() * 4_000.0) as i16
        })
        .collect();
    let file = TempFile::new("voix.wav", &wav(48_000, 1, &samples));
    let plain = everything(&load_clip(&file.0, 48_000).unwrap());
    let note = TunedNote {
        start: 20.0,
        end: 21.0,
        pitch: 57.0,
        shift: 0.5,
        steady: 0.0,
    };
    let shape = Shape::default().with_tuning(Tuning::new(&[note]));
    assert!(!shape.is_plain());
    let clip = load_shaped(
        &file.0,
        48_000,
        shape,
        &mut |_, _| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(clip.samples().is_none());
    let tuned = everything(&clip);
    let (from, to) = (20 * 48_000, 21 * 48_000);
    assert_eq!(tuned.0.len(), plain.0.len());
    assert_eq!(tuned.0[..from], plain.0[..from]);
    assert_eq!(tuned.0[to..], plain.0[to..]);
    assert_ne!(tuned.0[from..to], plain.0[from..to]);
}

#[test]
fn an_excerpt_stops_early_and_stays_in_memory() {
    let samples: Vec<i16> = (0..48_000).map(|i| (i / 2) as i16).collect();
    let file = TempFile::new("extrait.wav", &wav(48_000, 1, &samples));
    let load = |shape, seconds| {
        load_excerpt(&file.0, 48_000, shape, seconds, &mut |_, _| {
            ControlFlow::Continue(())
        })
    };
    let start = load(Shape::default(), 0.25).unwrap();
    assert!(!start.whole);
    let (left, _) = start.clip.samples().unwrap();
    assert_eq!(left.len(), 12_000);
    assert!((left[11_999] - f32::from(samples[11_999]) / 32_768.0).abs() < 1.0e-4);

    // Exactement la durée du fichier : rien ne manque.
    let all = load(Shape::default(), 1.0).unwrap();
    assert!(all.whole && all.clip.frames() == 48_000);
    let slow = load(Shape::new(1.5, 0.0), 60.0).unwrap();
    assert!(slow.whole && slow.clip.frames() == 72_000);
    assert!(
        load_excerpt(&file.0, 48_000, Shape::default(), 1.0, &mut |_, _| {
            ControlFlow::Break(())
        })
        .is_err()
    );
}

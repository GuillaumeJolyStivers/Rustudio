use std::f32::consts::TAU;
use std::fs;
use std::path::PathBuf;

use daw_io::{LoadError, load_clip};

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
        assert_eq!(clip.left()[i], i as f32 / 32_768.0);
        assert_eq!(clip.right()[i], -(i as f32) * 2.0 / 32_768.0);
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
        .map(|i| (clip.left()[i] - sine(i, 48_000)).abs())
        .fold(0.0, f32::max);
    assert!(error < 1.0e-3, "écart maximal {error}");
    assert_eq!(clip.left(), clip.right());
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

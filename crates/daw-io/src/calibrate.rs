//! Mesure de la latence que les pilotes ne déclarent pas : le métronome joué par
//! les haut-parleurs est repris par le micro, puis cherché dans la prise.

use daw_core::tr;
use std::f64::consts::TAU;
use std::sync::Arc;
use std::time::{Duration, Instant};

use daw_core::{Command, TempoMap};
use hound::WavReader;

use crate::devices::AudioChoice;
use crate::input::AudioInput;
use crate::output::AudioOutput;

const TEMPO: f32 = 120.0;
const BEAT_SECONDS: f64 = 0.5;
const BEATS: usize = 9;
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Plage cherchée autour de chaque temps, en secondes.
const SEARCH: std::ops::Range<f64> = -0.05..0.4;
/// Un clic doit dépasser nettement le bruit moyen.
const MIN_CONTRAST: f64 = 6.0;
/// Écart toléré entre deux temps, et nombre de temps concordants exigés.
const TOLERANCE: f64 = 0.003;
const MIN_AGREEING: usize = 5;

/// Joue quelques temps de métronome et renvoie le retard, en secondes, d'une
/// prise par rapport à ce qui était entendu. Bloquant, environ 6 secondes ; ouvre
/// ses propres flux sur les périphériques choisis.
pub fn measure_latency(choice: &AudioChoice) -> Result<f64, String> {
    let (output, mut engine) = AudioOutput::open(choice.output.as_ref(), choice.buffer)
        .map_err(|error| error.to_string())?;
    let (input, _) =
        AudioInput::open(choice, engine.sample_rate()).map_err(|error| error.to_string())?;
    let name = format!("rustudio-latence-{}.wav", std::process::id());
    let path = std::env::temp_dir().join(name);
    // Reste d'une mesure interrompue par un plantage.
    let _ = std::fs::remove_file(&path);

    let files = vec![(path.clone(), input.channels(choice.channels))];
    let take = input.start_take(&output, files, None, || {})?;
    let started = Instant::now();
    while !take.is_receiving() && started.elapsed() < START_TIMEOUT {
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.set_metronome(true);
    for command in [
        Command::SetTempo(Arc::new(TempoMap::constant(TEMPO))),
        Command::SetRecording(true),
        Command::Play,
    ] {
        engine.send(command).map_err(|error| error.to_string())?;
    }
    std::thread::sleep(Duration::from_secs_f64(BEAT_SECONDS * BEATS as f64 + 0.5));
    take.stop();
    let recorded = loop {
        if let Some(result) = take.poll() {
            break result;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let samples = read_mono(&path);
    // Le son de la pièce n'a pas à rester sur le disque.
    let _ = std::fs::remove_file(&path);
    let start = recorded?.start.ok_or(tr!(
        "les pilotes audio ne datent pas leurs tampons",
        "the audio drivers do not date their buffers"
    ))?;
    let (samples, sample_rate) = samples?;
    find_latency(&samples, sample_rate, start).ok_or_else(|| {
        tr!(
            "clics non reconnus ; montez le son ou rapprochez le micro",
            "clicks not recognised; turn the sound up or move the microphone closer"
        )
        .to_owned()
    })
}

fn read_mono(path: &std::path::Path) -> Result<(Vec<f32>, f64), String> {
    let mut reader = WavReader::open(path).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    let samples = reader
        .samples::<i32>()
        .step_by(usize::from(spec.channels))
        .map(|sample| sample.map(|sample| sample as f32))
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    Ok((samples, f64::from(spec.sample_rate)))
}

/// Retard médian des clics, si assez de temps concordent. `start` : position
/// annoncée du premier échantillon.
fn find_latency(samples: &[f32], sample_rate: f64, start: f64) -> Option<f64> {
    // Le premier clic est adouci par le départ de la lecture : on l'ignore.
    let mut delays: Vec<f64> = (1..BEATS)
        .filter_map(|beat| find_click(samples, sample_rate, start, beat))
        .collect();
    delays.sort_by(f64::total_cmp);
    let median = *delays.get(delays.len() / 2)?;
    let agreeing = delays
        .iter()
        .filter(|delay| (*delay - median).abs() < TOLERANCE)
        .count();
    (agreeing >= MIN_AGREEING).then_some(median)
}

/// Filtre adapté à la forme du clic : même fréquence, même extinction.
fn find_click(samples: &[f32], sample_rate: f64, start: f64, beat: usize) -> Option<f64> {
    let frequency = if beat.is_multiple_of(4) {
        1_500.0
    } else {
        1_000.0
    };
    let pattern: Vec<(f32, f32)> = (0..(0.03 * sample_rate) as usize)
        .map(|index| {
            let time = index as f64 / sample_rate;
            let (sin, cos) = (TAU * frequency * time).sin_cos();
            let envelope = (-time / 0.008).exp();
            ((sin * envelope) as f32, (cos * envelope) as f32)
        })
        .collect();
    let expected = beat as f64 * BEAT_SECONDS - start;
    let first = ((expected + SEARCH.start).max(0.0) * sample_rate) as usize;
    let last = ((expected + SEARCH.end).max(0.0) * sample_rate) as usize;
    let searched = samples.get(first..last + pattern.len())?;

    let (mut best, mut best_at, mut sum) = (0.0, 0, 0.0);
    for (index, window) in searched.windows(pattern.len()).enumerate() {
        let (mut re, mut im) = (0.0_f32, 0.0_f32);
        for (sample, (sin, cos)) in window.iter().zip(&pattern) {
            re += sample * sin;
            im += sample * cos;
        }
        let strength = f64::from(re.hypot(im));
        sum += strength;
        if strength > best {
            (best, best_at) = (strength, index);
        }
    }
    let mean = sum / (last - first).max(1) as f64;
    (best > mean * MIN_CONTRAST).then(|| (first + best_at) as f64 / sample_rate - expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Le vrai métronome, retardé, affaibli et noyé dans du bruit.
    fn room(delay: usize, level: f32, noise: f32) -> Vec<f32> {
        let mut samples = vec![0.0; delay];
        let (mut engine, mut processor) = daw_core::create_engine(RATE);
        engine.set_metronome(true);
        engine.send(Command::SetRecording(true)).unwrap();
        engine.send(Command::Play).unwrap();
        let (mut left, mut right) = (vec![0.0; 260_000], vec![0.0; 260_000]);
        processor.process(&mut left, &mut right);
        samples.extend(left);
        let mut seed = 1_u32;
        for sample in &mut samples {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let random = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
            *sample = *sample * level + random * noise;
        }
        samples
    }

    #[test]
    fn finds_the_delay_under_noise() {
        // Prise commencée 0,1 s avant le projet, retard réel de 80 ms.
        let samples = room(4_800 + 3_840, 0.05, 0.003);
        let delay = find_latency(&samples, 48_000.0, -0.1).unwrap();
        assert!((delay - 0.08).abs() < 0.0005, "{delay}");
    }

    #[test]
    fn refuses_to_guess_without_clicks() {
        assert_eq!(find_latency(&room(0, 0.0, 0.1), 48_000.0, 0.0), None);
        assert_eq!(find_latency(&[0.0; 300_000], 48_000.0, 0.0), None);
        assert_eq!(find_latency(&[], 48_000.0, 0.0), None);
    }
}

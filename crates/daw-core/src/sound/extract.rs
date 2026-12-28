//! Ondes d'une période tirées d'un son enregistré, pour en faire une table.

use realfft::RealFftPlanner;

/// Points de chaque onde tirée d'un enregistrement.
pub const WAVE_POINTS: usize = 512;
/// Ondes gardées, du début à la fin du son.
pub const MAX_WAVES: usize = 16;

/// Plus basse et plus haute hauteurs cherchées, en hertz.
const LOWEST: f32 = 20.0;
const HIGHEST: f32 = 2_000.0;
/// Un fichier aussi court peut être une seule période, comme on en trouve dans les
/// collections d'ondes.
const SINGLE: usize = 4_096;
/// Ressemblance de deux périodes voisines à partir de laquelle un son a une hauteur.
const PITCHED: f32 = 0.5;
/// Hauteur prêtée à un son qui n'en a pas.
const UNPITCHED: f32 = 110.0;

/// Ondes à la suite, chacune de [`WAVE_POINTS`] points, à ranger dans
/// [`super::SoundSettings::imported`]. `None` pour un son muet ou trop court.
pub fn extract_waves(samples: &[f32], sample_rate: u32) -> Option<Vec<i16>> {
    let peak = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    if !peak.is_finite() || peak < 1.0e-4 {
        return None;
    }
    let loud = |sample: &f32| sample.abs() > peak * 0.02;
    let start = samples.iter().position(loud)?;
    let end = samples.iter().rposition(loud)? + 1;
    let sound = &samples[start..end];
    let rate = sample_rate as f32;
    if samples.len() <= SINGLE && period(sound, 0, rate).is_none_or(|(_, alike)| alike < 0.9) {
        return (samples.len() >= 8).then(|| wave(&closed(samples)));
    }

    let places = |period: f32| {
        // Deux périodes sont lues à chaque endroit, après un décalage d'une troisième.
        let last = (sound.len() as f32 - 3.0 * period - 2.0).max(0.0);
        (0..MAX_WAVES).map(move |rank| last * rank as f32 / (MAX_WAVES - 1) as f32)
    };
    let mut found: Vec<_> = places(rate / LOWEST)
        .filter_map(|place| period(sound, place as usize, rate))
        .filter(|(_, alike)| *alike >= PITCHED)
        .map(|(period, _)| period)
        .collect();
    found.sort_by(f32::total_cmp);
    let usual = found.get(found.len() / 2).copied();
    let usual = usual.unwrap_or(rate / UNPITCHED);
    if (sound.len() as f32) < 3.0 * usual + 2.0 {
        return None;
    }
    let mut waves = Vec::with_capacity(MAX_WAVES * WAVE_POINTS);
    for place in places(usual) {
        // Un vibrato ou un glissé déplace un peu la hauteur ; un écart plus grand est une
        // erreur de lecture.
        let near = period(sound, place as usize, rate).map(|(period, _)| period);
        let near = near.filter(|near| (near / usual - 1.0).abs() < 0.06);
        let length = near.unwrap_or(usual);
        // Le même point de départ dans chaque onde, pour glisser de l'une à l'autre.
        let shift = start_of_cycle(&cycle(sound, place, length));
        waves.extend(wave(&cycle(sound, place + shift * length, length)));
    }
    Some(waves)
}

/// Période à cet endroit, en échantillons, et ressemblance d'une période à la suivante.
fn period(sound: &[f32], place: usize, rate: f32) -> Option<(f32, f32)> {
    let sound = &sound[place.min(sound.len())..];
    let shortest = (rate / HIGHEST) as usize;
    let longest = ((rate / LOWEST) as usize).min(sound.len() / 2);
    if longest <= shortest + 2 {
        return None;
    }
    let window = longest;
    let alike = |lag: usize| {
        let (mut product, mut first, mut second) = (0.0, 0.0, 0.0);
        for index in (0..window).step_by(2) {
            let (a, b) = (sound[index], sound[index + lag]);
            product += a * b;
            first += a * a;
            second += b * b;
        }
        product / (first * second).sqrt().max(1.0e-9)
    };
    let scores: Vec<f32> = (shortest..=longest.min(sound.len() - window))
        .map(alike)
        .collect();
    let is_peak = |index: usize| {
        index > 0
            && index + 1 < scores.len()
            && scores[index] >= scores[index - 1]
            && scores[index] >= scores[index + 1]
    };
    let peaks = || (0..scores.len()).filter(|index| is_peak(*index));
    let best = peaks().map(|index| scores[index]).fold(0.0, f32::max);
    // La première presque aussi bonne : les autres en sont des multiples.
    let index = peaks().find(|index| scores[*index] > 0.0 && scores[*index] >= best * 0.95)?;
    let (before, at, after) = (scores[index - 1], scores[index], scores[index + 1]);
    let bend = before - 2.0 * at + after;
    let part = if bend < 0.0 {
        0.5 * (before - after) / bend
    } else {
        0.0
    };
    Some(((shortest + index) as f32 + part, at))
}

fn read(sound: &[f32], place: f32) -> f32 {
    let index = place as usize;
    let at = |index: usize| sound.get(index).copied().unwrap_or(0.0);
    at(index) + (at(index + 1) - at(index)) * place.fract()
}

/// Une période, fondue dans la suivante pour se refermer sans marche.
fn cycle(sound: &[f32], place: f32, period: f32) -> [f32; WAVE_POINTS] {
    std::array::from_fn(|index| {
        let part = index as f32 / WAVE_POINTS as f32;
        let place = place + part * period;
        read(sound, place) * part + read(sound, place + period) * (1.0 - part)
    })
}

/// Fichier entier pris pour une période.
fn closed(samples: &[f32]) -> [f32; WAVE_POINTS] {
    let looped: Vec<_> = samples.iter().chain(&samples[..1]).copied().collect();
    std::array::from_fn(|index| {
        read(
            &looped,
            index as f32 / WAVE_POINTS as f32 * samples.len() as f32,
        )
    })
}

/// Endroit, de 0 à 1, où le fondamental monte en passant par zéro.
fn start_of_cycle(wave: &[f32; WAVE_POINTS]) -> f32 {
    let mut spectrum = RealFftPlanner::<f32>::new()
        .plan_fft_forward(WAVE_POINTS)
        .make_output_vec();
    let analysis = RealFftPlanner::<f32>::new().plan_fft_forward(WAVE_POINTS);
    // Les longueurs viennent du plan lui-même : aucun échec possible.
    let _ = analysis.process(&mut wave.to_vec(), &mut spectrum);
    // cos(x + phase) vaut sin(x + phase + un quart de tour).
    let turn = spectrum[1].arg() / std::f32::consts::TAU + 0.25;
    (-turn).rem_euclid(1.0)
}

fn wave(points: &[f32; WAVE_POINTS]) -> Vec<i16> {
    let mean = points.iter().sum::<f32>() / WAVE_POINTS as f32;
    let peak = points.iter().fold(0.0_f32, |p, v| p.max((v - mean).abs()));
    let gain = f32::from(i16::MAX) / peak.max(1.0e-6);
    points
        .iter()
        .map(|point| ((point - mean) * gain).round() as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    const RATE: u32 = 48_000;

    /// Une note qui s'éclaircit : un fondamental, puis de plus en plus de troisième
    /// harmonique.
    fn brightening(hertz: f32, seconds: f32) -> Vec<f32> {
        let frames = (seconds * RATE as f32) as usize;
        let sound = (0..frames).map(|index| {
            let turn = TAU * hertz * index as f32 / RATE as f32 + 1.3;
            let bright = index as f32 / frames as f32;
            0.4 * (turn.sin() + bright * (3.0 * turn).sin())
        });
        sound.collect()
    }

    fn harmonic(wave: &[i16], rank: usize) -> (f32, f32) {
        let mut points: Vec<_> = wave.iter().map(|p| f32::from(*p) / 32_767.0).collect();
        let analysis = RealFftPlanner::<f32>::new().plan_fft_forward(WAVE_POINTS);
        let mut spectrum = analysis.make_output_vec();
        analysis.process(&mut points, &mut spectrum).unwrap();
        (spectrum[rank].norm(), spectrum[rank].arg())
    }

    #[test]
    fn a_note_becomes_aligned_waves_that_follow_its_timbre() {
        for hertz in [41.2, 110.0, 233.1, 880.0, 1_500.0] {
            let waves = extract_waves(&brightening(hertz, 1.0), RATE).unwrap();
            assert_eq!(waves.len(), MAX_WAVES * WAVE_POINTS);
            let waves: Vec<_> = waves.as_chunks::<WAVE_POINTS>().0.iter().collect();
            let part = |wave: &[i16]| harmonic(wave, 3).0 / harmonic(wave, 1).0;
            let (first, last) = (part(waves[0]), part(waves[MAX_WAVES - 1]));
            assert!(first < 0.12 && last > 0.8, "{hertz} : {first}, {last}");
            for wave in waves {
                // Une période entière, et rien de l'octave du dessous ni du dessus.
                assert!(harmonic(wave, 2).0 < 0.05 * harmonic(wave, 1).0, "{hertz}");
                let phase = harmonic(wave, 1).1;
                assert!((phase + TAU / 4.0).abs() < 0.1, "{hertz} : {phase}");
            }
        }
    }

    #[test]
    fn a_short_file_is_one_period_and_silence_gives_nothing() {
        let saw: Vec<f32> = (0..600).map(|i| i as f32 / 300.0 - 1.0).collect();
        let wave = extract_waves(&saw, 44_100).unwrap();
        assert_eq!(wave.len(), WAVE_POINTS);
        let (first, second) = (harmonic(&wave, 1).0, harmonic(&wave, 2).0);
        assert!((first / second - 2.0).abs() < 0.05, "{}", first / second);
        assert_eq!(extract_waves(&[0.0; 9_000], RATE), None);
        assert_eq!(extract_waves(&[], RATE), None);
        assert_eq!(extract_waves(&[f32::NAN; 40], RATE), None);
    }

    #[test]
    fn noise_still_gives_waves() {
        let mut state = 1_u32;
        let noise: Vec<f32> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state as f32 / 2_147_483_648.0 - 1.0
        })
        .take(20_000)
        .collect();
        let waves = extract_waves(&noise, RATE).unwrap();
        assert_eq!(waves.len(), MAX_WAVES * WAVE_POINTS);
        assert!(waves.iter().any(|point| *point > 20_000));
    }
}
